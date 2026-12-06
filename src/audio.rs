use std::fs::{self, File};
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rodio::{Decoder, OutputStream, Sink, Source};

const PCM_MAX_FILE_BYTES: u64 = 28 * 1024 * 1024;
const PCM_MAX_SAMPLES: usize = 30_000_000;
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

impl AudioShared {
    fn new(initial_volume: f32) -> Self {
        let arr: [AtomicU32; BANDS] = std::array::from_fn(|_| AtomicU32::new(0.0f32.to_bits()));
        let vol = initial_volume.clamp(0.0, 1.0);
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
        let _ = self.tx.send(AudioCmd::Seek(secs.max(0.0)));
    }

    pub fn set_scrubbing(&self, active: bool) {
        self.shared.scrubbing.store(active, Ordering::Relaxed);
    }

    pub fn set_volume(&self, vol: f32) {
        self.shared
            .volume_bits
            .store(vol.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(AudioCmd::Stop);
    }
}

struct PcmBuffer {
    samples: Vec<i16>,
    finished: bool,
}

struct ActivePcm {
    buf: Arc<Mutex<PcmBuffer>>,
    pos_samples: Arc<AtomicUsize>,
    seek_seq: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    sr: u32,
    ch: usize,
    total_dur: Option<Duration>,
}

struct PcmTrackSource {
    buf: Arc<Mutex<PcmBuffer>>,
    pos_samples: Arc<AtomicUsize>,
    seek_seq: Arc<AtomicU64>,
    last_seek_seq: u64,
    sr: u32,
    ch: u16,
    total_dur: Option<Duration>,
    local: Vec<i16>,
    local_idx: usize,
    cur_pos: usize,
    ramp_rem: usize,
}

impl PcmTrackSource {
    fn new(pcm: &ActivePcm) -> Self {
        Self {
            buf: pcm.buf.clone(),
            pos_samples: pcm.pos_samples.clone(),
            seek_seq: pcm.seek_seq.clone(),
            last_seek_seq: pcm.seek_seq.load(Ordering::Acquire),
            sr: pcm.sr,
            ch: pcm.ch as u16,
            total_dur: pcm.total_dur,
            local: Vec::with_capacity(PCM_CHUNK_CAP),
            local_idx: 0,
            cur_pos: 0,
            ramp_rem: 0,
        }
    }
}

impl Iterator for PcmTrackSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let seq = self.seek_seq.load(Ordering::Acquire);
        if seq != self.last_seek_seq {
            self.last_seek_seq = seq;
            let raw_pos = self.pos_samples.load(Ordering::Acquire);
            let ch = (self.ch as usize).max(1);
            self.cur_pos = (raw_pos / ch) * ch;
            self.local.clear();
            self.local_idx = 0;
            self.ramp_rem = 96;
        }

        if self.local_idx >= self.local.len() {
            self.local.clear();
            self.local_idx = 0;
            if let Ok(guard) = self.buf.lock() {
                let len = guard.samples.len();
                if self.cur_pos < len {
                    let end = (self.cur_pos + PCM_CHUNK_CAP).min(len);
                    self.local.extend_from_slice(&guard.samples[self.cur_pos..end]);
                } else if guard.finished {
                    return None;
                } else {
                    // Фоновый декодер ещё подгружает нужную секунду — кратковременная тишина
                    return Some(0.0);
                }
            } else {
                return Some(0.0);
            }
        }

        if self.local_idx < self.local.len() {
            let s = self.local[self.local_idx] as f32 / 32768.0;
            self.local_idx += 1;
            self.cur_pos += 1;
            if self.local_idx == self.local.len() || (self.cur_pos & 511) == 0 {
                // Обновляем позицию, только если в этот момент не прилетел новый Seek
                if self.seek_seq.load(Ordering::Relaxed) == self.last_seek_seq {
                    self.pos_samples.store(self.cur_pos, Ordering::Relaxed);
                }
            }
            if self.ramp_rem > 0 {
                let g = 1.0 - (self.ramp_rem as f32 / 96.0);
                self.ramp_rem -= 1;
                return Some(s * g);
            }
            Some(s)
        } else {
            Some(0.0)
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
        let frames = (pos.as_secs_f64().max(0.0) * self.sr as f64).round() as usize;
        let idx = frames * ch;
        self.pos_samples.store(idx, Ordering::Release);
        let next_seq = self.seek_seq.fetch_add(1, Ordering::Release) + 1;
        self.last_seek_seq = next_seq;
        self.cur_pos = idx;
        self.local.clear();
        self.local_idx = 0;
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

fn spawn_waveform_fallback(
    path: PathBuf,
    waveform: Arc<Mutex<WaveformData>>,
    wf_gen: u64,
    shared_gen: Arc<AtomicU64>,
) {
    let _ = thread::Builder::new()
        .name("derzan-wf".into())
        .spawn(move || {
            let Ok(file) = File::open(&path) else {
                return;
            };
            let Ok(dec) = Decoder::new(BufReader::new(file)) else {
                return;
            };
            let sr = dec.sample_rate().max(8000);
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
    waveform: Arc<Mutex<WaveformData>>,
    wf_gen: u64,
) -> Result<ActivePcm, String> {
    let buf = Arc::new(Mutex::new(PcmBuffer {
        samples: Vec::with_capacity(262_144),
        finished: false,
    }));
    let cancel = Arc::new(AtomicBool::new(false));
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(u32, u16, Option<Duration>), String>>(1);

    let buf_bg = buf.clone();
    let cancel_bg = cancel.clone();
    thread::Builder::new()
        .name("derzan-pcm-dec".into())
        .spawn(move || {
            let open_res = File::open(&path)
                .map(BufReader::new)
                .map_err(|e| format!("{e}"))
                .and_then(|r| Decoder::new(r).map_err(|e| format!("{e}")));
            let dec = match open_res {
                Ok(d) => d,
                Err(e) => {
                    let _ = init_tx.send(Err(e));
                    if let Ok(mut g) = buf_bg.lock() {
                        g.finished = true;
                    }
                    return;
                }
            };
            let sr = dec.sample_rate().max(8000);
            let ch = dec.channels().max(1);
            let dur = dec.total_duration();
            let _ = init_tx.send(Ok((sr, ch, dur)));

            let wf_bucket = ((sr as f32 / WAVEFORM_HZ).round() as usize * ch as usize).max(1);
            let mut wf_count = 0usize;
            let mut wf_max_abs = 0i32;
            let mut wf_peaks = Vec::with_capacity(32);

            let mut iter = dec.convert_samples::<i16>();
            let mut batch = Vec::with_capacity(16_384);
            loop {
                if cancel_bg.load(Ordering::Relaxed) {
                    break;
                }
                batch.clear();
                for _ in 0..16_384 {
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
                let hit_cap = if let Ok(mut g) = buf_bg.lock() {
                    let rem = PCM_MAX_SAMPLES.saturating_sub(g.samples.len());
                    let take = rem.min(batch.len());
                    if take > 0 {
                        g.samples.extend_from_slice(&batch[..take]);
                    }
                    g.samples.len() >= PCM_MAX_SAMPLES
                } else {
                    true
                };
                if hit_cap || batch.len() < 16_384 {
                    break;
                }
            }
            if !cancel_bg.load(Ordering::Relaxed) {
                if let Ok(mut wf) = waveform.lock() {
                    if wf.generation == wf_gen {
                        if wf_count > 0 {
                            wf.peaks.push(waveform_peak_u8(wf_max_abs));
                        }
                        wf.finished = true;
                    }
                }
            }
            if let Ok(mut g) = buf_bg.lock() {
                g.finished = true;
            }
        })
        .map_err(|e| format!("{e}"))?;

    let (sr, ch, total_dur) = init_rx
        .recv()
        .map_err(|e| format!("{e}"))??;

    Ok(ActivePcm {
        buf,
        pos_samples: Arc::new(AtomicUsize::new(0)),
        seek_seq: Arc::new(AtomicU64::new(0)),
        cancel,
        sr,
        ch: ch as usize,
        total_dur,
    })
}

fn audio_thread(rx: mpsc::Receiver<AudioCmd>, shared: AudioShared) {
    let Ok((_stream, handle)) = OutputStream::try_default() else {
        if let Ok(mut g) = shared.last_error.lock() {
            let msg = if crate::ui::is_en_global() {
                "No audio output device found"
            } else {
                "Аудиоустройство вывода не найдено"
            };
            *g = Some(msg.to_string());
        }
        while rx.recv().is_ok() {}
        return;
    };

    let mut sink: Option<Sink> = None;
    let mut active_pcm: Option<ActivePcm> = None;
    let mut fading_out: Vec<(Sink, Option<ActivePcm>, Instant, f32)> = Vec::new();
    let mut fade_in: Option<(Instant, f32)> = None;

    loop {
        let has_fade = fade_in.is_some() || !fading_out.is_empty();
        let is_active = sink.is_some() && shared.is_playing.load(Ordering::Relaxed);
        let cmd_res = if !has_fade && !is_active {
            rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        } else {
            let wait_ms = if has_fade { 16 } else { 33 };
            rx.recv_timeout(Duration::from_millis(wait_ms))
        };
        match cmd_res {
            Ok(cmd) => match cmd {
                AudioCmd::Play(path, fallback_dur) => {
                    for (old_s, old_pcm, _, _) in fading_out.drain(..) {
                        if let Some(p) = old_pcm {
                            p.cancel.store(true, Ordering::Relaxed);
                        }
                        old_s.stop();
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

                    let fsize = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    let use_pcm = fsize > 0 && fsize <= PCM_MAX_FILE_BYTES;
                    if use_pcm {
                        if let Ok(pcm) = spawn_pcm_decode(path.clone(), shared.waveform.clone(), cur_gen) {
                            let dur = pcm
                                .total_dur
                                .map(|d| d.as_secs_f32())
                                .filter(|&d| d > 0.1)
                                .unwrap_or(fallback_dur);
                            shared
                                .dur_ms
                                .store((dur.max(0.0) * 1000.0) as u64, Ordering::Relaxed);

                            if let Ok(new_sink) = Sink::try_new(&handle) {
                                new_sink.set_volume(1.0);
                                let src = PcmTrackSource::new(&pcm);
                                let meter = MeterSource::new(src, shared.clone());
                                new_sink.append(meter);
                                new_sink.play();
                                shared.is_playing.store(true, Ordering::Relaxed);
                                sink = Some(new_sink);
                                active_pcm = Some(pcm);
                                if let Ok(mut g) = shared.last_error.lock() {
                                    *g = None;
                                }
                                continue;
                            } else {
                                pcm.cancel.store(true, Ordering::Relaxed);
                            }
                        }
                    }

                    match File::open(&path).map(BufReader::new).and_then(|r| {
                        Decoder::new(r)
                            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                    }) {
                        Ok(dec) => {
                            let dur = dec
                                .total_duration()
                                .map(|d| d.as_secs_f32())
                                .filter(|&d| d > 0.1)
                                .unwrap_or(fallback_dur);
                            shared
                                .dur_ms
                                .store((dur.max(0.0) * 1000.0) as u64, Ordering::Relaxed);

                            if let Ok(new_sink) = Sink::try_new(&handle) {
                                new_sink.set_volume(1.0);
                                let meter =
                                    MeterSource::new(dec.convert_samples::<f32>(), shared.clone());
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
                        }
                        Err(e) => {
                            shared.is_playing.store(false, Ordering::Relaxed);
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
                    let do_fade = fade_secs >= 0.25
                        && sink.is_some()
                        && shared.is_playing.load(Ordering::Relaxed);
                    if do_fade {
                        if let Some(old) = sink.take() {
                            while fading_out.len() >= 2 {
                                let (rm_s, rm_pcm, _, _) = fading_out.remove(0);
                                if let Some(p) = rm_pcm {
                                    p.cancel.store(true, Ordering::Relaxed);
                                }
                                rm_s.stop();
                            }
                            fading_out.push((old, active_pcm.take(), Instant::now(), fade_secs));
                        }
                        fade_in = Some((Instant::now(), fade_secs));
                    } else {
                        for (old_s, old_pcm, _, _) in fading_out.drain(..) {
                            if let Some(p) = old_pcm {
                                p.cancel.store(true, Ordering::Relaxed);
                            }
                            old_s.stop();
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

                    let start_vol = if do_fade { 0.0 } else { 1.0 };
                    let fsize = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    let use_pcm = fsize > 0 && fsize <= PCM_MAX_FILE_BYTES;
                    if use_pcm {
                        if let Ok(pcm) = spawn_pcm_decode(path.clone(), shared.waveform.clone(), cur_gen) {
                            let dur = pcm
                                .total_dur
                                .map(|d| d.as_secs_f32())
                                .filter(|&d| d > 0.1)
                                .unwrap_or(fallback_dur);
                            shared
                                .dur_ms
                                .store((dur.max(0.0) * 1000.0) as u64, Ordering::Relaxed);

                            if let Ok(new_sink) = Sink::try_new(&handle) {
                                new_sink.set_volume(start_vol);
                                let src = PcmTrackSource::new(&pcm);
                                let meter = MeterSource::new(src, shared.clone());
                                new_sink.append(meter);
                                new_sink.play();
                                shared.is_playing.store(true, Ordering::Relaxed);
                                sink = Some(new_sink);
                                active_pcm = Some(pcm);
                                if let Ok(mut g) = shared.last_error.lock() {
                                    *g = None;
                                }
                                continue;
                            } else {
                                pcm.cancel.store(true, Ordering::Relaxed);
                            }
                        }
                    }

                    match File::open(&path).map(BufReader::new).and_then(|r| {
                        Decoder::new(r)
                            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                    }) {
                        Ok(dec) => {
                            let dur = dec
                                .total_duration()
                                .map(|d| d.as_secs_f32())
                                .filter(|&d| d > 0.1)
                                .unwrap_or(fallback_dur);
                            shared
                                .dur_ms
                                .store((dur.max(0.0) * 1000.0) as u64, Ordering::Relaxed);

                            if let Ok(new_sink) = Sink::try_new(&handle) {
                                new_sink.set_volume(start_vol);
                                let meter =
                                    MeterSource::new(dec.convert_samples::<f32>(), shared.clone());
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
                        }
                        Err(e) => {
                            fade_in = None;
                            shared.is_playing.store(false, Ordering::Relaxed);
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
                    for (fs, _, _, _) in &fading_out {
                        if paused {
                            fs.pause();
                        } else {
                            fs.play();
                        }
                    }
                    if let Some(s) = &sink {
                        if paused {
                            s.pause();
                            shared.is_playing.store(false, Ordering::Relaxed);
                        } else {
                            s.play();
                            shared.is_playing.store(true, Ordering::Relaxed);
                        }
                    }
                }
                AudioCmd::Seek(secs) => {
                    if let Some(pcm) = &active_pcm {
                        let clamped = secs.max(0.0);
                        let frames = (clamped as f64 * pcm.sr as f64).round() as usize;
                        let mut target_idx = frames * pcm.ch.max(1);
                        if let Ok(g) = pcm.buf.lock() {
                            if g.finished && g.samples.len() > pcm.ch {
                                let max_idx = g.samples.len().saturating_sub(pcm.ch);
                                if target_idx > max_idx {
                                    target_idx = (max_idx / pcm.ch.max(1)) * pcm.ch.max(1);
                                }
                            }
                        }
                        pcm.pos_samples.store(target_idx, Ordering::Release);
                        pcm.seek_seq.fetch_add(1, Ordering::Release);
                        let denom = ((pcm.sr as u64) * (pcm.ch as u64)).max(1);
                        let ms = ((target_idx as u64) * 1000) / denom;
                        shared.pos_ms.store(ms, Ordering::Relaxed);
                    } else if let Some(s) = &sink {
                        let target = Duration::from_secs_f32(secs.max(0.0));
                        if s.try_seek(target).is_ok() {
                            shared
                                .pos_ms
                                .store(target.as_millis() as u64, Ordering::Relaxed);
                        }
                    }
                }
                AudioCmd::Stop => {
                    for (old_s, old_pcm, _, _) in fading_out.drain(..) {
                        if let Some(p) = old_pcm {
                            p.cancel.store(true, Ordering::Relaxed);
                        }
                        old_s.stop();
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
                for (old_s, old_pcm, _, _) in fading_out.drain(..) {
                    if let Some(p) = old_pcm {
                        p.cancel.store(true, Ordering::Relaxed);
                    }
                    old_s.stop();
                }
                if let Some(old_pcm) = active_pcm.take() {
                    old_pcm.cancel.store(true, Ordering::Relaxed);
                }
                break;
            }
        }

        if let Some((t0, dur)) = fade_in {
            if let Some(s) = &sink {
                let t = (t0.elapsed().as_secs_f32() / dur.max(0.1)).clamp(0.0, 1.0);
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
                let (ref fs, _, t0, dur) = fading_out[idx];
                let t = (t0.elapsed().as_secs_f32() / dur.max(0.1)).clamp(0.0, 1.0);
                let vol = (t * std::f32::consts::FRAC_PI_2).cos().max(0.0);
                fs.set_volume(vol);
                if t >= 1.0 || fs.empty() {
                    let (rm_s, rm_pcm, _, _) = fading_out.remove(idx);
                    if let Some(p) = rm_pcm {
                        p.cancel.store(true, Ordering::Relaxed);
                    }
                    rm_s.stop();
                } else {
                    idx += 1;
                }
            }
        }

        if let Some(s) = &sink {
            if let Some(pcm) = &active_pcm {
                let cur_s = pcm.pos_samples.load(Ordering::Relaxed) as u64;
                let denom = ((pcm.sr as u64) * (pcm.ch as u64)).max(1);
                shared.pos_ms.store((cur_s * 1000) / denom, Ordering::Relaxed);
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
/// на кольцевом окне 256 семплов с окном Ханна. Частота обновления ~86 Hz (без пропусков на 60 FPS).
struct MeterSource<S> {
    inner: S,
    shared: AudioShared,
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
    fn new(inner: S, shared: AudioShared) -> Self {
        let channels = (inner.channels() as usize).max(1);
        let sr = (inner.sample_rate() as f32).max(8000.0);
        let vol_bits = shared.volume_bits.load(Ordering::Relaxed);
        let v = f32::from_bits(vol_bits).clamp(0.0, 1.0);
        let init_gain = if v < 0.001 { 0.0 } else { v.powf(1.8) };

        let mut hann = [0.0f32; FFT_WIN];
        for i in 0..FFT_WIN {
            hann[i] =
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
            // Лёгкий tilt-подъём высоких частот (музыкальная АЧХ)
            gains[b] = 0.85 + 0.65 * t;
        }

        let hop = (sr as usize / 90).max(256);

        Self {
            inner,
            shared,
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
        if !self.shared.spectrum_enabled.load(Ordering::Relaxed) {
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
        for n in 0..FFT_WIN {
            let idx = (self.ring_pos + n) & (FFT_WIN - 1);
            win[n] = self.ring[idx] * self.hann[n];
        }

        // 24 полосы Goertzel без аллокаций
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
                    let v = f32::from_bits(vol_bits).clamp(0.0, 1.0);
                    self.cached_vol_gain = if v < 0.001 { 0.0 } else { v.powf(1.8) };
                }
                self.target_gain = self.cached_vol_gain;
            }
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
            self.ring = [0.0; FFT_WIN];
            self.hop_counter = 0;
        }
        res
    }
}
