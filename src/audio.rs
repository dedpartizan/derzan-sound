use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink, Source};

const PCM_MAX_FILE_BYTES: u64 = 28 * 1024 * 1024;
const PCM_MAX_SAMPLES: usize = 30_000_000;
const PCM_MAX_EST_SECS: f32 = 300.0;
const PCM_BLOCK_SAMPLES: usize = 16_384;
const PCM_CHUNK_CAP: usize = 4096;

pub const BANDS: usize = 24;
pub const WAVEFORM_HZ: f32 = 20.0;
const FFT_WIN: usize = 512;

#[derive(Clone, Default)]
pub struct WaveformData {
    pub generation: u64,
    pub peaks: Vec<u8>,
    pub finished: bool,
}

pub enum AudioCmd {
    Play(PathBuf, f32),
    CrossfadeTo(PathBuf, f32, f32),
    SetPaused(bool),
    Seek(f32),
    Stop,
}

#[derive(Clone)]
pub struct AudioShared {
    pub pos_ms: Arc<AtomicU64>,
    pub dur_ms: Arc<AtomicU64>,
    pub is_playing: Arc<AtomicBool>,
    pub track_ended: Arc<AtomicBool>,
    pub generation: Arc<AtomicU64>,
    pub spectrum: Arc<[AtomicU32; BANDS]>,
    pub volume_bits: Arc<AtomicU32>,
    pub scrubbing: Arc<AtomicBool>,
    pub spectrum_enabled: Arc<AtomicBool>,
    pub spectrum_consumed: Arc<AtomicBool>,
    pub waveform: Arc<Mutex<WaveformData>>,
    pub last_error: Arc<std::sync::Mutex<Option<String>>>,
}

#[inline]
fn sanitize_volume(raw: f32) -> f32 {
    if raw.is_finite() {
        raw.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

impl AudioShared {
    fn new(initial_volume: f32) -> Self {
        let arr: [AtomicU32; BANDS] = std::array::from_fn(|_| AtomicU32::new(0.0f32.to_bits()));
        let vol = sanitize_volume(initial_volume);
        Self {
            pos_ms: Arc::new(AtomicU64::new(0)),
            dur_ms: Arc::new(AtomicU64::new(0)),
            is_playing: Arc::new(AtomicBool::new(false)),
            track_ended: Arc::new(AtomicBool::new(false)),
            generation: Arc::new(AtomicU64::new(0)),
            spectrum: Arc::new(arr),
            volume_bits: Arc::new(AtomicU32::new(vol.to_bits())),
            scrubbing: Arc::new(AtomicBool::new(false)),
            spectrum_enabled: Arc::new(AtomicBool::new(true)),
            spectrum_consumed: Arc::new(AtomicBool::new(true)),
            waveform: Arc::new(Mutex::new(WaveformData::default())),
            last_error: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    pub fn position_secs(&self) -> f32 {
        self.pos_ms.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub fn duration_secs(&self) -> f32 {
        self.dur_ms.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub fn read_spectrum(&self, out: &mut [f32; BANDS]) {
        for (i, slot) in self.spectrum.iter().enumerate() {
            out[i] = f32::from_bits(slot.load(Ordering::Relaxed));
        }
        self.spectrum_consumed.store(true, Ordering::Release);
    }

    pub fn snapshot_waveform(&self) -> (u64, Vec<u8>, bool) {
        if let Ok(g) = self.waveform.lock() {
            (g.generation, g.peaks.clone(), g.finished)
        } else {
            (0, Vec::new(), true)
        }
    }
}

pub struct AudioEngine {
    tx: Sender<AudioCmd>,
    pub shared: AudioShared,
}

impl AudioEngine {
    pub fn spawn(initial_volume: f32) -> Self {
        let (tx, rx) = mpsc::channel::<AudioCmd>();
        let shared = AudioShared::new(initial_volume);
        let sh = shared.clone();

        thread::Builder::new()
            .name("derzan-audio".into())
            .spawn(move || audio_thread(rx, sh))
            .expect("Failed to start audio thread");

        Self { tx, shared }
    }

    pub fn play(&self, path: PathBuf, fallback_dur: f32) {
        let _ = self.tx.send(AudioCmd::Play(path, fallback_dur));
    }

    pub fn crossfade_to(&self, path: PathBuf, fallback_dur: f32, fade_secs: f32) {
        let _ = self.tx.send(AudioCmd::CrossfadeTo(path, fallback_dur, fade_secs));
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.tx.send(AudioCmd::SetPaused(paused));
    }

    pub fn seek(&self, secs: f32) {
        if !secs.is_finite() {
            return;
        }
        let _ = self.tx.send(AudioCmd::Seek(secs.max(0.0)));
    }

    pub fn set_scrubbing(&self, active: bool) {
        self.shared.scrubbing.store(active, Ordering::Relaxed);
    }

    pub fn set_volume(&self, vol: f32) {
        self.shared
            .volume_bits
            .store(sanitize_volume(vol).to_bits(), Ordering::Relaxed);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(AudioCmd::Stop);
    }
}

/// Чанковое хранилище PCM без переаллокации/копирования десятков МБ под мьютексом.
struct PcmBuffer {
    blocks: Vec<Box<[i16]>>,
    total_samples: usize,
    finished: bool,
}

impl PcmBuffer {
    fn new() -> Self {
        Self {
            blocks: Vec::with_capacity(256),
            total_samples: 0,
            finished: false,
        }
    }

    fn push_block(&mut self, block: Box<[i16]>) {
        self.total_samples = self.total_samples.saturating_add(block.len());
        self.blocks.push(block);
    }

    fn copy_aligned_range(&self, start: usize, max_count: usize, ch: usize, dst: &mut Vec<i16>) {
        if start >= self.total_samples || max_count == 0 {
            return;
        }
        let ch = ch.max(1);
        let avail = self.total_samples - start;
        let to_copy = (avail.min(max_count) / ch) * ch;
        if to_copy == 0 {
            return;
        }
        let mut remaining = to_copy;
        let mut cursor = start;
        let mut blk_idx = cursor / PCM_BLOCK_SAMPLES;
        let mut offset = cursor % PCM_BLOCK_SAMPLES;
        while remaining > 0 && blk_idx < self.blocks.len() {
            let blk = &self.blocks[blk_idx];
            if offset < blk.len() {
                let take = remaining.min(blk.len() - offset);
                dst.extend_from_slice(&blk[offset..offset + take]);
                remaining -= take;
                cursor += take;
            }
            blk_idx += 1;
            offset = 0;
        }
        let _ = cursor;
    }
}

struct ActivePcm {
    buf: Arc<Mutex<PcmBuffer>>,
    /// Пишет только audio_thread (или try_seek), читает только PcmTrackSource.
    seek_target: Arc<AtomicUsize>,
    /// Пишет только PcmTrackSource, читает audio_thread.
    playback_pos: Arc<AtomicUsize>,
    seek_seq: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    sr: u32,
    ch: usize,
    total_dur: Option<Duration>,
}

struct PcmTrackSource {
    buf: Arc<Mutex<PcmBuffer>>,
    seek_target: Arc<AtomicUsize>,
    playback_pos: Arc<AtomicUsize>,
    seek_seq: Arc<AtomicU64>,
    last_seek_seq: u64,
    sr: u32,
    ch: u16,
    total_dur: Option<Duration>,
    local: Vec<i16>,
    local_idx: usize,
    local_is_silence: bool,
    cur_pos: usize,
    ramp_rem: usize,
}

impl PcmTrackSource {
    fn new(pcm: &ActivePcm) -> Self {
        Self {
            buf: pcm.buf.clone(),
            seek_target: pcm.seek_target.clone(),
            playback_pos: pcm.playback_pos.clone(),
            seek_seq: pcm.seek_seq.clone(),
            last_seek_seq: pcm.seek_seq.load(Ordering::Acquire),
            sr: pcm.sr,
            ch: pcm.ch as u16,
            total_dur: pcm.total_dur,
            local: Vec::with_capacity(PCM_CHUNK_CAP),
            local_idx: 0,
            local_is_silence: false,
            cur_pos: 0,
            ramp_rem: 0,
        }
    }
}

impl Iterator for PcmTrackSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let ch = (self.ch as usize).max(1);
        let seq = self.seek_seq.load(Ordering::Acquire);
        if seq != self.last_seek_seq {
            self.last_seek_seq = seq;
            let raw_pos = self.seek_target.load(Ordering::Acquire);
            self.cur_pos = (raw_pos / ch) * ch;
            self.playback_pos.store(self.cur_pos, Ordering::Relaxed);
            self.local.clear();
            self.local_idx = 0;
            self.local_is_silence = false;
            self.ramp_rem = 96;
        }

        if self.local_idx >= self.local.len() {
            self.local.clear();
            self.local_idx = 0;
            self.local_is_silence = false;
            let Ok(guard) = self.buf.lock() else {
                return None;
            };
            let len = guard.total_samples;
            let aligned_avail = len.saturating_sub(self.cur_pos) / ch * ch;
            if aligned_avail > 0 {
                let cap_aligned = (PCM_CHUNK_CAP / ch).max(1) * ch;
                guard.copy_aligned_range(self.cur_pos, cap_aligned, ch, &mut self.local);
            } else if guard.finished {
                return None;
            } else {
                // Кратковременная тишина строго кратно числу каналов, чтобы не сдвигать фазу L/R
                self.local.resize(ch * 64, 0);
                self.local_is_silence = true;
            }
        }

        if self.local_idx < self.local.len() {
            let s = self.local[self.local_idx] as f32 / 32768.0;
            self.local_idx += 1;
            if !self.local_is_silence {
                self.cur_pos += 1;
                if self.local_idx == self.local.len() || (self.cur_pos & 511) == 0 {
                    self.playback_pos.store(self.cur_pos, Ordering::Relaxed);
                }
            }
            if self.ramp_rem > 0 {
                let g = 1.0 - (self.ramp_rem as f32 / 96.0);
                self.ramp_rem -= 1;
                return Some(s * g);
            }
            Some(s)
        } else {
            None
        }
    }
}

impl Source for PcmTrackSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.ch
    }

    fn sample_rate(&self) -> u32 {
        self.sr
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total_dur
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        let ch = (self.ch as usize).max(1);
        let secs = pos.as_secs_f64();
        if !secs.is_finite() || secs < 0.0 {
            return Ok(());
        }
        let frames = (secs * self.sr as f64).round().clamp(0.0, (usize::MAX / ch) as f64) as usize;
        let idx = frames.saturating_mul(ch);
        self.seek_target.store(idx, Ordering::Release);
        let next_seq = self.seek_seq.fetch_add(1, Ordering::Release) + 1;
        self.last_seek_seq = next_seq;
        self.cur_pos = idx;
        self.playback_pos.store(idx, Ordering::Relaxed);
        self.local.clear();
        self.local_idx = 0;
        self.local_is_silence = false;
        self.ramp_rem = 96;
        Ok(())
    }
}

#[inline]
fn waveform_peak_u8(max_abs: i32) -> u8 {
    let norm = (max_abs.clamp(0, 32768) as f32) / 32768.0;
    (norm.sqrt() * 255.0).round().clamp(0.0, 255.0) as u8
}

fn reset_waveform(shared: &AudioShared, gen: u64) {
    if let Ok(mut wf) = shared.waveform.lock() {
        wf.generation = gen;
        wf.peaks.clear();
        wf.finished = false;
    }
}

fn finish_waveform(waveform: &Arc<Mutex<WaveformData>>, wf_gen: u64) {
    if let Ok(mut wf) = waveform.lock() {
        if wf.generation == wf_gen {
            wf.finished = true;
        }
    }
}

/// Открывает декодер rodio с автоматическим обходом пустого 10-байтного ID3v2-заголовка
/// (такие отдаёт Deezer CDN — symphonia падает на них с "out of bounds").
pub(crate) fn open_audio_decoder(path: &Path) -> Result<Decoder<BufReader<File>>, String> {
    let mut file = File::open(path).map_err(|e| format!("{e}"))?;
    let mut hdr = [0u8; 10];
    let n = file.read(&mut hdr).unwrap_or(0);
    let empty_id3 = n == 10
        && &hdr[0..3] == b"ID3"
        && ((hdr[6] & 0x7F) == 0)
        && ((hdr[7] & 0x7F) == 0)
        && ((hdr[8] & 0x7F) == 0)
        && ((hdr[9] & 0x7F) == 0);
    let start_off = if empty_id3 { 10u64 } else { 0u64 };
    file.seek(SeekFrom::Start(start_off))
        .map_err(|e| format!("{e}"))?;

    match Decoder::new(BufReader::new(file)) {
        Ok(dec) => Ok(dec),
        Err(first_err) => {
            // Запасной проход: если файл начинается с битого ID3, ищем первый MPEG-фрейм sync
            if n >= 3 && &hdr[0..3] == b"ID3" {
                if let Ok(mut f2) = File::open(path) {
                    let mut probe = vec![0u8; 65536];
                    if let Ok(pn) = f2.read(&mut probe) {
                        let slice = &probe[..pn];
                        for i in 10..slice.len().saturating_sub(3) {
                            if slice[i] == 0xFF
                                && (slice[i + 1] & 0xE0) == 0xE0
                                && (slice[i + 1] & 0x06) != 0x00
                                && (slice[i + 2] & 0xF0) != 0xF0
                                && (slice[i + 2] & 0x0C) != 0x0C
                            {
                                if f2.seek(SeekFrom::Start(i as u64)).is_ok() {
                                    if let Ok(dec) = Decoder::new(BufReader::new(f2)) {
                                        return Ok(dec);
                                    }
                                }
                                break;
                            }
                        }
                    }
                }
            }
            Err(format!("{first_err}"))
        }
    }
}

fn spawn_waveform_fallback(
    path: PathBuf,
    waveform: Arc<Mutex<WaveformData>>,
    wf_gen: u64,
    shared_gen: Arc<AtomicU64>,
) {
    let _ = thread::Builder::new()
        .name("derzan-wf".into())
        .spawn(move || {
            let Ok(dec) = open_audio_decoder(&path) else {
                finish_waveform(&waveform, wf_gen);
                return;
            };
            let sr = dec.sample_rate().max(1);
            let ch = dec.channels().max(1) as usize;
            let bucket = ((sr as f32 / WAVEFORM_HZ).round() as usize * ch).max(1);
            let mut count = 0usize;
            let mut max_abs = 0i32;
            let mut local_peaks = Vec::with_capacity(64);
            for smp in dec.convert_samples::<i16>() {
                if shared_gen.load(Ordering::Relaxed) != wf_gen {
                    return;
                }
                let a = (smp as i32).abs();
                if a > max_abs {
                    max_abs = a;
                }
                count += 1;
                if count >= bucket {
                    local_peaks.push(waveform_peak_u8(max_abs));
                    count = 0;
                    max_abs = 0;
                    if local_peaks.len() >= 64 {
                        if let Ok(mut wf) = waveform.lock() {
                            if wf.generation != wf_gen {
                                return;
                            }
                            wf.peaks.extend_from_slice(&local_peaks);
                        }
                        local_peaks.clear();
                    }
                }
            }
            if count > 0 {
                local_peaks.push(waveform_peak_u8(max_abs));
            }
            if let Ok(mut wf) = waveform.lock() {
                if wf.generation == wf_gen {
                    wf.peaks.extend_from_slice(&local_peaks);
                    wf.finished = true;
                }
            }
        });
}

fn spawn_pcm_decode(
    path: PathBuf,
    shared: AudioShared,
    wf_gen: u64,
) -> Result<ActivePcm, String> {
    let buf = Arc::new(Mutex::new(PcmBuffer::new()));
    let cancel = Arc::new(AtomicBool::new(false));
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(u32, u16, Option<Duration>), String>>(1);

    let buf_bg = buf.clone();
    let cancel_bg = cancel.clone();
    let waveform = shared.waveform.clone();
    thread::Builder::new()
        .name("derzan-pcm-dec".into())
        .spawn(move || {
            let dec = match open_audio_decoder(&path) {
                Ok(d) => d,
                Err(e) => {
                    let _ = init_tx.send(Err(e));
                    if let Ok(mut g) = buf_bg.lock() {
                        g.finished = true;
                    }
                    return;
                }
            };
            let sr = dec.sample_rate().max(1);
            let ch = dec.channels().max(1);
            let dur = dec.total_duration();

            // Если длительность заведомо превышает PCM_MAX_SAMPLES — откатываемся на потоковый Decoder,
            // чтобы длинные треки/миксы не обрезались на 5-й минуте.
            if let Some(d) = dur {
                let est_samples = d.as_secs_f64() * (sr as f64) * (ch as f64);
                if est_samples > PCM_MAX_SAMPLES as f64 {
                    let _ = init_tx.send(Err("Track exceeds PCM cache length".to_string()));
                    if let Ok(mut g) = buf_bg.lock() {
                        g.finished = true;
                    }
                    return;
                }
            }

            let _ = init_tx.send(Ok((sr, ch, dur)));

            let wf_bucket = ((sr as f32 / WAVEFORM_HZ).round() as usize * ch as usize).max(1);
            let mut wf_count = 0usize;
            let mut wf_max_abs = 0i32;
            let mut wf_peaks = Vec::with_capacity(32);

            let mut iter = dec.convert_samples::<i16>();
            let mut hit_cap = false;
            loop {
                if cancel_bg.load(Ordering::Relaxed) {
                    break;
                }
                let mut batch = Vec::with_capacity(PCM_BLOCK_SAMPLES);
                for _ in 0..PCM_BLOCK_SAMPLES {
                    if let Some(smp) = iter.next() {
                        batch.push(smp);
                    } else {
                        break;
                    }
                }
                if batch.is_empty() {
                    break;
                }
                wf_peaks.clear();
                for &smp in &batch {
                    let a = (smp as i32).abs();
                    if a > wf_max_abs {
                        wf_max_abs = a;
                    }
                    wf_count += 1;
                    if wf_count >= wf_bucket {
                        wf_peaks.push(waveform_peak_u8(wf_max_abs));
                        wf_count = 0;
                        wf_max_abs = 0;
                    }
                }
                if !wf_peaks.is_empty() {
                    if let Ok(mut wf) = waveform.lock() {
                        if wf.generation == wf_gen {
                            wf.peaks.extend_from_slice(&wf_peaks);
                        }
                    }
                }
                let batch_len = batch.len();
                let total_after = if let Ok(mut g) = buf_bg.lock() {
                    let rem = PCM_MAX_SAMPLES.saturating_sub(g.total_samples);
                    let take = rem.min(batch.len());
                    if take > 0 {
                        batch.truncate(take);
                        g.push_block(batch.into_boxed_slice());
                    }
                    g.total_samples
                } else {
                    hit_cap = true;
                    PCM_MAX_SAMPLES
                };
                if total_after >= PCM_MAX_SAMPLES {
                    hit_cap = true;
                    break;
                }
                if batch_len < PCM_BLOCK_SAMPLES {
                    break;
                }
            }
            let total_decoded = if let Ok(mut g) = buf_bg.lock() {
                g.finished = true;
                g.total_samples
            } else {
                0
            };
            if !cancel_bg.load(Ordering::Relaxed) {
                if !hit_cap
                    && total_decoded > 0
                    && shared.generation.load(Ordering::Relaxed) == wf_gen
                {
                    let denom = (sr as u128) * (ch as u128);
                    let ms = ((total_decoded as u128) * 1000) / denom.max(1);
                    if ms > 100 {
                        shared.dur_ms.store(ms as u64, Ordering::Relaxed);
                    }
                }
                if let Ok(mut wf) = waveform.lock() {
                    if wf.generation == wf_gen {
                        if wf_count > 0 {
                            wf.peaks.push(waveform_peak_u8(wf_max_abs));
                        }
                        wf.finished = true;
                    }
                }
            }
        })
        .map_err(|e| format!("{e}"))?;

    let (sr, ch, total_dur) = init_rx
        .recv()
        .map_err(|e| format!("{e}"))??;

    Ok(ActivePcm {
        buf,
        seek_target: Arc::new(AtomicUsize::new(0)),
        playback_pos: Arc::new(AtomicUsize::new(0)),
        seek_seq: Arc::new(AtomicU64::new(0)),
        cancel,
        sr,
        ch: ch as usize,
        total_dur,
    })
}

struct FadeOutEntry {
    sink: Sink,
    pcm: Option<ActivePcm>,
    start_vol: f32,
    elapsed: f32,
    dur: f32,
}

struct FadeInState {
    elapsed: f32,
    dur: f32,
}

fn ensure_output<'a>(
    output: &'a mut Option<(OutputStream, OutputStreamHandle)>,
    shared: &AudioShared,
) -> Option<&'a OutputStreamHandle> {
    if output.is_none() {
        match OutputStream::try_default() {
            Ok(pair) => {
                *output = Some(pair);
            }
            Err(_) => {
                shared.is_playing.store(false, Ordering::Relaxed);
                if let Ok(mut g) = shared.last_error.lock() {
                    let msg = if crate::ui::is_en_global() {
                        "No audio output device found"
                    } else {
                        "Аудиоустройство вывода не найдено"
                    };
                    *g = Some(msg.to_string());
                }
                return None;
            }
        }
    }
    output.as_ref().map(|(_, h)| h)
}

fn set_sink_error(shared: &AudioShared, err: impl std::fmt::Display) {
    shared.is_playing.store(false, Ordering::Relaxed);
    if let Ok(mut g) = shared.last_error.lock() {
        let msg = if crate::ui::is_en_global() {
            format!("Audio output error: {err}")
        } else {
            format!("Ошибка аудиовывода: {err}")
        };
        *g = Some(msg);
    }
}

fn audio_thread(rx: mpsc::Receiver<AudioCmd>, shared: AudioShared) {
    let mut output: Option<(OutputStream, OutputStreamHandle)> = OutputStream::try_default().ok();
    if output.is_none() {
        if let Ok(mut g) = shared.last_error.lock() {
            let msg = if crate::ui::is_en_global() {
                "No audio output device found"
            } else {
                "Аудиоустройство вывода не найдено"
            };
            *g = Some(msg.to_string());
        }
    }

    let mut sink: Option<Sink> = None;
    let mut active_pcm: Option<ActivePcm> = None;
    let mut fading_out: Vec<FadeOutEntry> = Vec::new();
    let mut fade_in: Option<FadeInState> = None;
    let mut last_fade_tick = Instant::now();

    loop {
        let playing = shared.is_playing.load(Ordering::Relaxed);
        let has_fade = playing && (fade_in.is_some() || !fading_out.is_empty());
        let is_active = sink.is_some() && playing;
        let cmd_res = if !has_fade && !is_active {
            rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        } else {
            let wait_ms = if has_fade { 16 } else { 33 };
            rx.recv_timeout(Duration::from_millis(wait_ms))
        };
        let fade_dt = last_fade_tick.elapsed().as_secs_f32().clamp(0.0, 0.1);
        last_fade_tick = Instant::now();

        match cmd_res {
            Ok(cmd) => match cmd {
                AudioCmd::Play(path, fallback_dur) => {
                    for old in fading_out.drain(..) {
                        if let Some(p) = old.pcm {
                            p.cancel.store(true, Ordering::Relaxed);
                        }
                        old.sink.stop();
                    }
                    fade_in = None;
                    if let Some(old_pcm) = active_pcm.take() {
                        old_pcm.cancel.store(true, Ordering::Relaxed);
                    }
                    if let Some(old) = sink.take() {
                        old.stop();
                    }
                    shared.track_ended.store(false, Ordering::Relaxed);
                    shared.pos_ms.store(0, Ordering::Relaxed);
                    let cur_gen = shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
                    reset_waveform(&shared, cur_gen);
                    clear_spectrum(&shared);

                    let Some(handle) = ensure_output(&mut output, &shared) else {
                        finish_waveform(&shared.waveform, cur_gen);
                        continue;
                    };

                    let fsize = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    let use_pcm = fsize > 0
                        && fsize <= PCM_MAX_FILE_BYTES
                        && (fallback_dur <= 0.1 || fallback_dur <= PCM_MAX_EST_SECS);
                    if use_pcm {
                        if let Ok(pcm) = spawn_pcm_decode(path.clone(), shared.clone(), cur_gen) {
                            let dur = pcm
                                .total_dur
                                .map(|d| d.as_secs_f32())
                                .filter(|&d| d.is_finite() && d > 0.1)
                                .unwrap_or_else(|| if fallback_dur.is_finite() { fallback_dur } else { 0.0 });
                            shared
                                .dur_ms
                                .store((dur.max(0.0) * 1000.0) as u64, Ordering::Relaxed);

                            match Sink::try_new(handle) {
                                Ok(new_sink) => {
                                    new_sink.set_volume(1.0);
                                    let src = PcmTrackSource::new(&pcm);
                                    let meter = MeterSource::new(src, shared.clone(), cur_gen);
                                    new_sink.append(meter);
                                    new_sink.play();
                                    shared.is_playing.store(true, Ordering::Relaxed);
                                    sink = Some(new_sink);
                                    active_pcm = Some(pcm);
                                    if let Ok(mut g) = shared.last_error.lock() {
                                        *g = None;
                                    }
                                    continue;
                                }
                                Err(e) => {
                                    pcm.cancel.store(true, Ordering::Relaxed);
                                    reset_waveform(&shared, cur_gen);
                                    set_sink_error(&shared, e);
                                    finish_waveform(&shared.waveform, cur_gen);
                                    continue;
                                }
                            }
                        } else {
                            reset_waveform(&shared, cur_gen);
                        }
                    }

                    match open_audio_decoder(&path) {
                        Ok(dec) => {
                            let dur = dec
                                .total_duration()
                                .map(|d| d.as_secs_f32())
                                .filter(|&d| d.is_finite() && d > 0.1)
                                .unwrap_or_else(|| if fallback_dur.is_finite() { fallback_dur } else { 0.0 });
                            shared
                                .dur_ms
                                .store((dur.max(0.0) * 1000.0) as u64, Ordering::Relaxed);

                            match Sink::try_new(handle) {
                                Ok(new_sink) => {
                                    new_sink.set_volume(1.0);
                                    let meter = MeterSource::new(
                                        dec.convert_samples::<f32>(),
                                        shared.clone(),
                                        cur_gen,
                                    );
                                    new_sink.append(meter);
                                    new_sink.play();
                                    shared.is_playing.store(true, Ordering::Relaxed);
                                    sink = Some(new_sink);
                                    spawn_waveform_fallback(
                                        path.clone(),
                                        shared.waveform.clone(),
                                        cur_gen,
                                        shared.generation.clone(),
                                    );
                                    if let Ok(mut g) = shared.last_error.lock() {
                                        *g = None;
                                    }
                                }
                                Err(e) => {
                                    set_sink_error(&shared, e);
                                    finish_waveform(&shared.waveform, cur_gen);
                                }
                            }
                        }
                        Err(e) => {
                            shared.is_playing.store(false, Ordering::Relaxed);
                            finish_waveform(&shared.waveform, cur_gen);
                            if let Ok(mut g) = shared.last_error.lock() {
                                let msg = if crate::ui::is_en_global() {
                                    format!("Decoder error: {e}")
                                } else {
                                    format!("Ошибка декодера: {e}")
                                };
                                *g = Some(msg);
                            }
                        }
                    }
                }
                AudioCmd::CrossfadeTo(path, fallback_dur, fade_secs) => {
                    let do_fade = fade_secs.is_finite()
                        && fade_secs >= 0.25
                        && sink.is_some()
                        && shared.is_playing.load(Ordering::Relaxed);
                    if do_fade {
                        if let Some(old) = sink.take() {
                            while fading_out.len() >= 2 {
                                let rm = fading_out.remove(0);
                                if let Some(p) = rm.pcm {
                                    p.cancel.store(true, Ordering::Relaxed);
                                }
                                rm.sink.stop();
                            }
                            let cur_vol = old.volume().clamp(0.0, 1.0);
                            fading_out.push(FadeOutEntry {
                                sink: old,
                                pcm: active_pcm.take(),
                                start_vol: cur_vol,
                                elapsed: 0.0,
                                dur: fade_secs,
                            });
                        }
                        fade_in = Some(FadeInState {
                            elapsed: 0.0,
                            dur: fade_secs,
                        });
                    } else {
                        for old in fading_out.drain(..) {
                            if let Some(p) = old.pcm {
                                p.cancel.store(true, Ordering::Relaxed);
                            }
                            old.sink.stop();
                        }
                        fade_in = None;
                        if let Some(old_pcm) = active_pcm.take() {
                            old_pcm.cancel.store(true, Ordering::Relaxed);
                        }
                        if let Some(old) = sink.take() {
                            old.stop();
                        }
                        clear_spectrum(&shared);
                    }

                    shared.track_ended.store(false, Ordering::Relaxed);
                    shared.pos_ms.store(0, Ordering::Relaxed);
                    let cur_gen = shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
                    reset_waveform(&shared, cur_gen);

                    let Some(handle) = ensure_output(&mut output, &shared) else {
                        fade_in = None;
                        finish_waveform(&shared.waveform, cur_gen);
                        continue;
                    };

                    let start_vol = if do_fade { 0.0 } else { 1.0 };
                    let fsize = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    let use_pcm = fsize > 0
                        && fsize <= PCM_MAX_FILE_BYTES
                        && (fallback_dur <= 0.1 || fallback_dur <= PCM_MAX_EST_SECS);
                    if use_pcm {
                        if let Ok(pcm) = spawn_pcm_decode(path.clone(), shared.clone(), cur_gen) {
                            let dur = pcm
                                .total_dur
                                .map(|d| d.as_secs_f32())
                                .filter(|&d| d.is_finite() && d > 0.1)
                                .unwrap_or_else(|| if fallback_dur.is_finite() { fallback_dur } else { 0.0 });
                            shared
                                .dur_ms
                                .store((dur.max(0.0) * 1000.0) as u64, Ordering::Relaxed);

                            match Sink::try_new(handle) {
                                Ok(new_sink) => {
                                    new_sink.set_volume(start_vol);
                                    let src = PcmTrackSource::new(&pcm);
                                    let meter = MeterSource::new(src, shared.clone(), cur_gen);
                                    new_sink.append(meter);
                                    new_sink.play();
                                    shared.is_playing.store(true, Ordering::Relaxed);
                                    sink = Some(new_sink);
                                    active_pcm = Some(pcm);
                                    if let Ok(mut g) = shared.last_error.lock() {
                                        *g = None;
                                    }
                                    continue;
                                }
                                Err(e) => {
                                    pcm.cancel.store(true, Ordering::Relaxed);
                                    fade_in = None;
                                    reset_waveform(&shared, cur_gen);
                                    set_sink_error(&shared, e);
                                    finish_waveform(&shared.waveform, cur_gen);
                                    continue;
                                }
                            }
                        } else {
                            reset_waveform(&shared, cur_gen);
                        }
                    }

                    match open_audio_decoder(&path) {
                        Ok(dec) => {
                            let dur = dec
                                .total_duration()
                                .map(|d| d.as_secs_f32())
                                .filter(|&d| d.is_finite() && d > 0.1)
                                .unwrap_or_else(|| if fallback_dur.is_finite() { fallback_dur } else { 0.0 });
                            shared
                                .dur_ms
                                .store((dur.max(0.0) * 1000.0) as u64, Ordering::Relaxed);

                            match Sink::try_new(handle) {
                                Ok(new_sink) => {
                                    new_sink.set_volume(start_vol);
                                    let meter = MeterSource::new(
                                        dec.convert_samples::<f32>(),
                                        shared.clone(),
                                        cur_gen,
                                    );
                                    new_sink.append(meter);
                                    new_sink.play();
                                    shared.is_playing.store(true, Ordering::Relaxed);
                                    sink = Some(new_sink);
                                    spawn_waveform_fallback(
                                        path.clone(),
                                        shared.waveform.clone(),
                                        cur_gen,
                                        shared.generation.clone(),
                                    );
                                    if let Ok(mut g) = shared.last_error.lock() {
                                        *g = None;
                                    }
                                }
                                Err(e) => {
                                    fade_in = None;
                                    set_sink_error(&shared, e);
                                    finish_waveform(&shared.waveform, cur_gen);
                                }
                            }
                        }
                        Err(e) => {
                            fade_in = None;
                            shared.is_playing.store(false, Ordering::Relaxed);
                            finish_waveform(&shared.waveform, cur_gen);
                            if let Ok(mut g) = shared.last_error.lock() {
                                let msg = if crate::ui::is_en_global() {
                                    format!("Decoder error: {e}")
                                } else {
                                    format!("Ошибка декодера: {e}")
                                };
                                *g = Some(msg);
                            }
                        }
                    }
                }
                AudioCmd::SetPaused(paused) => {
                    for entry in &fading_out {
                        if paused {
                            entry.sink.pause();
                        } else {
                            entry.sink.play();
                        }
                    }
                    if let Some(s) = &sink {
                        if paused {
                            s.pause();
                            shared.is_playing.store(false, Ordering::Relaxed);
                        } else {
                            s.play();
                            shared.is_playing.store(true, Ordering::Relaxed);
                            last_fade_tick = Instant::now();
                        }
                    }
                }
                AudioCmd::Seek(secs) => {
                    if !secs.is_finite() {
                        continue;
                    }
                    let raw_dur_secs = shared.dur_ms.load(Ordering::Relaxed) as f64 / 1000.0;
                    let max_dur_secs = if raw_dur_secs > 0.2 {
                        raw_dur_secs
                    } else {
                        86_400.0
                    };
                    let clamped = (secs as f64).clamp(0.0, max_dur_secs);
                    if let Some(pcm) = &active_pcm {
                        let ch = pcm.ch.max(1);
                        let frames = (clamped * pcm.sr as f64)
                            .round()
                            .clamp(0.0, (usize::MAX / ch) as f64) as usize;
                        let mut target_idx = frames.saturating_mul(ch);
                        if let Ok(g) = pcm.buf.lock() {
                            if g.finished && g.total_samples > ch {
                                let max_idx = g.total_samples.saturating_sub(ch);
                                if target_idx > max_idx {
                                    target_idx = (max_idx / ch) * ch;
                                }
                            }
                        }
                        pcm.seek_target.store(target_idx, Ordering::Release);
                        pcm.seek_seq.fetch_add(1, Ordering::Release);
                        pcm.playback_pos.store(target_idx, Ordering::Relaxed);
                        let denom = ((pcm.sr as u128) * (ch as u128)).max(1);
                        let ms = ((target_idx as u128) * 1000) / denom;
                        shared.pos_ms.store(ms as u64, Ordering::Relaxed);
                    } else if let Some(s) = &sink {
                        if let Ok(target) = Duration::try_from_secs_f64(clamped) {
                            if s.try_seek(target).is_ok() {
                                shared
                                    .pos_ms
                                    .store(target.as_millis() as u64, Ordering::Relaxed);
                            }
                        }
                    }
                }
                AudioCmd::Stop => {
                    for old in fading_out.drain(..) {
                        if let Some(p) = old.pcm {
                            p.cancel.store(true, Ordering::Relaxed);
                        }
                        old.sink.stop();
                    }
                    fade_in = None;
                    if let Some(old_pcm) = active_pcm.take() {
                        old_pcm.cancel.store(true, Ordering::Relaxed);
                    }
                    if let Some(old) = sink.take() {
                        old.stop();
                    }
                    shared.is_playing.store(false, Ordering::Relaxed);
                    shared.pos_ms.store(0, Ordering::Relaxed);
                    let stop_gen = shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
                    reset_waveform(&shared, stop_gen);
                    clear_spectrum(&shared);
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                for old in fading_out.drain(..) {
                    if let Some(p) = old.pcm {
                        p.cancel.store(true, Ordering::Relaxed);
                    }
                    old.sink.stop();
                }
                if let Some(old_pcm) = active_pcm.take() {
                    old_pcm.cancel.store(true, Ordering::Relaxed);
                }
                break;
            }
        }

        if shared.is_playing.load(Ordering::Relaxed) {
            if let Some(fi) = fade_in.as_mut() {
                if let Some(s) = &sink {
                    fi.elapsed += fade_dt;
                    let t = (fi.elapsed / fi.dur.max(0.1)).clamp(0.0, 1.0);
                    s.set_volume((t * std::f32::consts::FRAC_PI_2).sin());
                    if t >= 1.0 {
                        s.set_volume(1.0);
                        fade_in = None;
                    }
                } else {
                    fade_in = None;
                }
            }

            if !fading_out.is_empty() {
                let mut idx = 0;
                while idx < fading_out.len() {
                    let done = {
                        let entry = &mut fading_out[idx];
                        entry.elapsed += fade_dt;
                        let t = (entry.elapsed / entry.dur.max(0.1)).clamp(0.0, 1.0);
                        let vol = entry.start_vol * (t * std::f32::consts::FRAC_PI_2).cos().max(0.0);
                        entry.sink.set_volume(vol);
                        t >= 1.0 || entry.sink.empty()
                    };
                    if done {
                        let rm = fading_out.remove(idx);
                        if let Some(p) = rm.pcm {
                            p.cancel.store(true, Ordering::Relaxed);
                        }
                        rm.sink.stop();
                    } else {
                        idx += 1;
                    }
                }
            }
        }

        if let Some(s) = &sink {
            if let Some(pcm) = &active_pcm {
                let cur_s = pcm.playback_pos.load(Ordering::Relaxed) as u128;
                let denom = ((pcm.sr as u128) * (pcm.ch.max(1) as u128)).max(1);
                shared.pos_ms.store(((cur_s * 1000) / denom) as u64, Ordering::Relaxed);
            } else {
                shared
                    .pos_ms
                    .store(s.get_pos().as_millis() as u64, Ordering::Relaxed);
            }
            if s.empty() {
                if let Some(old_pcm) = active_pcm.take() {
                    old_pcm.cancel.store(true, Ordering::Relaxed);
                }
                shared.is_playing.store(false, Ordering::Relaxed);
                shared.track_ended.store(true, Ordering::Relaxed);
                clear_spectrum(&shared);
                sink = None;
            }
        }
    }
}

fn clear_spectrum(shared: &AudioShared) {
    for slot in shared.spectrum.iter() {
        slot.store(0.0f32.to_bits(), Ordering::Relaxed);
    }
    shared.spectrum_consumed.store(true, Ordering::Release);
}

/// Zero-allocation 24-полосный логарифмический банк фильтров Goertzel (48 Hz – 13.8 kHz)
/// на кольцевом окне 512 семплов с окном Ханна. Частота обновления ~90 Hz с сохранением пиков.
struct MeterSource<S> {
    inner: S,
    shared: AudioShared,
    gen: u64,
    channels: usize,
    ch_idx: usize,
    ch_accum: f32,
    ring: [f32; FFT_WIN],
    ring_pos: usize,
    hann: [f32; FFT_WIN],
    coeffs: [f32; BANDS],
    gains: [f32; BANDS],
    hop: usize,
    hop_counter: usize,
    cur_gain: f32,
    target_gain: f32,
    gain_step_cnt: u8,
    last_vol_bits: u32,
    cached_vol_gain: f32,
}

impl<S: Source<Item = f32>> MeterSource<S> {
    fn new(inner: S, shared: AudioShared, gen: u64) -> Self {
        let channels = (inner.channels() as usize).max(1);
        let sr = (inner.sample_rate() as f32).max(8000.0);
        let vol_bits = shared.volume_bits.load(Ordering::Relaxed);
        let v = sanitize_volume(f32::from_bits(vol_bits));
        let init_gain = if v < 0.001 { 0.0 } else { v.powf(1.8) };

        let mut hann = [0.0f32; FFT_WIN];
        for (i, slot) in hann.iter_mut().enumerate() {
            *slot =
                0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / (FFT_WIN - 1) as f32).cos());
        }

        let mut coeffs = [0.0f32; BANDS];
        let mut gains = [1.0f32; BANDS];
        let f_min = 48.0_f32;
        let f_max = (sr * 0.42).min(13800.0);
        for b in 0..BANDS {
            let t = b as f32 / (BANDS - 1) as f32;
            let freq = f_min * (f_max / f_min).powf(t);
            let omega = 2.0 * std::f32::consts::PI * freq / sr;
            coeffs[b] = 2.0 * omega.cos();
            gains[b] = 0.85 + 0.65 * t;
        }

        let hop = (sr as usize / 90).max(256);

        Self {
            inner,
            shared,
            gen,
            channels,
            ch_idx: 0,
            ch_accum: 0.0,
            ring: [0.0; FFT_WIN],
            ring_pos: 0,
            hann,
            coeffs,
            gains,
            hop,
            hop_counter: 0,
            cur_gain: init_gain,
            target_gain: init_gain,
            gain_step_cnt: 0,
            last_vol_bits: vol_bits,
            cached_vol_gain: init_gain,
        }
    }

    #[inline]
    fn push_sample(&mut self, s: f32) {
        if self.shared.generation.load(Ordering::Relaxed) != self.gen
            || !self.shared.spectrum_enabled.load(Ordering::Relaxed)
        {
            self.hop_counter = 0;
            return;
        }
        self.ch_accum += s;
        self.ch_idx += 1;
        if self.ch_idx < self.channels {
            return;
        }
        let mono = self.ch_accum / self.channels as f32;
        self.ch_accum = 0.0;
        self.ch_idx = 0;

        self.ring[self.ring_pos] = mono;
        self.ring_pos = (self.ring_pos + 1) & (FFT_WIN - 1);

        self.hop_counter += 1;
        if self.hop_counter < self.hop {
            return;
        }
        self.hop_counter = 0;

        let mut win = [0.0f32; FFT_WIN];
        for (n, slot) in win.iter_mut().enumerate() {
            let idx = (self.ring_pos + n) & (FFT_WIN - 1);
            *slot = self.ring[idx] * self.hann[n];
        }

        let reset = self.shared.spectrum_consumed.swap(false, Ordering::AcqRel);
        let norm = 2.0 / FFT_WIN as f32;
        for b in 0..BANDS {
            let c = self.coeffs[b];
            let mut s1 = 0.0f32;
            let mut s2 = 0.0f32;
            for &x in &win {
                let s0 = x + c * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let power = (s1 * s1 + s2 * s2 - c * s1 * s2).max(0.0);
            let mag = (power.sqrt() * norm * self.gains[b]).max(1e-6);
            let db = 20.0 * mag.log10();
            let val = ((db + 50.0) / 48.0).clamp(0.0, 1.0).powf(1.15);
            let out_val = if reset {
                val
            } else {
                let prev = f32::from_bits(self.shared.spectrum[b].load(Ordering::Relaxed));
                prev.max(val)
            };
            self.shared.spectrum[b].store(out_val.to_bits(), Ordering::Relaxed);
        }
    }
}

impl<S: Source<Item = f32>> Iterator for MeterSource<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let s = self.inner.next()?;
        self.push_sample(s);
        self.gain_step_cnt = self.gain_step_cnt.wrapping_add(1) & 15;
        if self.gain_step_cnt == 0 {
            if self.shared.scrubbing.load(Ordering::Relaxed) {
                self.target_gain = 0.0;
            } else {
                let vol_bits = self.shared.volume_bits.load(Ordering::Relaxed);
                if vol_bits != self.last_vol_bits {
                    self.last_vol_bits = vol_bits;
                    let v = sanitize_volume(f32::from_bits(vol_bits));
                    self.cached_vol_gain = if v < 0.001 { 0.0 } else { v.powf(1.8) };
                }
                self.target_gain = self.cached_vol_gain;
            }
        }
        if !self.cur_gain.is_finite() {
            self.cur_gain = self.target_gain;
        }
        let coeff = if self.target_gain < self.cur_gain {
            0.015
        } else {
            0.0045
        };
        self.cur_gain += (self.target_gain - self.cur_gain) * coeff;
        Some(s * self.cur_gain)
    }
}

impl<S: Source<Item = f32>> Source for MeterSource<S> {
    fn current_frame_len(&self) -> Option<usize> {
        self.inner.current_frame_len()
    }

    fn channels(&self) -> u16 {
        self.inner.channels()
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        let res = self.inner.try_seek(pos);
        if res.is_ok() {
            if self.shared.scrubbing.load(Ordering::Relaxed) {
                self.cur_gain = 0.0;
            }
            self.ch_idx = 0;
            self.ch_accum = 0.0;
            self.ring = [0.0; FFT_WIN];
            self.hop_counter = 0;
        }
        res
    }
}
