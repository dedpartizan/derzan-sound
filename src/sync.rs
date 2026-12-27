//! Автоматическое распознавание и синхронизация текстов песен (1 к 1).
//!
//! Основной движок — встроенный **Telegram TinyASR** (INT4, ~32 МБ на пакет языков,
//! 75 языков, ~46 МБ ОЗУ во время работы, ~5–8 сек на трек на обычном CPU, без ffmpeg)
//! в связке с чистым Rust DSP-изолятором вокала (`vocal_dsp.rs`).
//! В качестве опционального запасного движка сохранён классический `whisper.cpp`.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};

use crate::lyrics::{LyricLine, LyricsData};
pub use crate::vocal_dsp::VocalFilterMode;

/// Движок ИИ-распознавания текста.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AsrEngine {
    /// Telegram TinyASR (~32 МБ, 75 языков, 5–8 сек на CPU, без ffmpeg). По умолчанию.
    TinyAsr,
    /// Классический whisper.cpp small (~190 МБ, медленнее на слабых ПК).
    Whisper,
}

impl Default for AsrEngine {
    fn default() -> Self {
        Self::TinyAsr
    }
}

/// Настройки распознавания и синхронизации.
#[derive(Clone, Copy, Debug)]
pub struct SyncConfig {
    pub engine: AsrEngine,
    pub vocal_filter: VocalFilterMode,
    /// Режим «Слабый ПК / Турбо»: greedy (`beam=1`), 1–2 потока — быстро и почти без нагрузки.
    pub fast_mode: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            engine: AsrEngine::TinyAsr,
            vocal_filter: VocalFilterMode::Auto,
            fast_mode: false,
        }
    }
}

const TINYASR_MIRRORS: &[&str] = &[
    "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models",
    "https://hf-mirror.com/TelegramMessenger/TinyASR/resolve/main/models",
    "https://github.com/dkaraush/tinyasr/raw/main/models",
];

const WHISPER_ZIP_URL: &str =
    "https://github.com/ggml-org/whisper.cpp/releases/download/v1.8.3/whisper-bin-x64.zip";
const WHISPER_MODEL_NAME: &str = "ggml-small-q5_1.bin";
const WHISPER_MODEL_URLS: &[&str] = &[
    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin",
    "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin",
];
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static SETUP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static TMP_NONCE: AtomicU64 = AtomicU64::new(1);

#[link(name = "kernel32")]
extern "system" {
    fn GetShortPathNameW(
        lpsz_short_path: *const u16,
        lpsz_long_path: *mut u16,
        cch_buffer: u32,
    ) -> u32;
}

pub enum SyncEvent {
    Progress {
        track_idx: usize,
        status: String,
    },
    Done {
        #[allow(dead_code)]
        track_idx: usize,
        track_path: PathBuf,
        result: Result<LyricsData, String>,
    },
}

fn window_alive(hwnd_raw: usize) -> bool {
    hwnd_raw != 0 && unsafe { IsWindow(hwnd_raw as HWND) != 0 }
}

fn wake_ui(hwnd_raw: usize, msg_id: u32) {
    if window_alive(hwnd_raw) {
        unsafe {
            PostMessageW(hwnd_raw as HWND, msg_id, 0, 0);
        }
    }
}

fn powershell_exe_path() -> PathBuf {
    let sys_root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(sys_root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe")
}

fn to_ansi_safe_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s.is_ascii() {
        return s.into_owned();
    }
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut buf = vec![0u16; 512];
    let len = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if len > 0 && (len as usize) < buf.len() {
        let short = String::from_utf16_lossy(&buf[..len as usize]);
        if !short.is_empty() {
            return short;
        }
    }
    s.into_owned()
}

struct TempFileGuard(Vec<PathBuf>);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}

struct CmdOutput {
    success: bool,
    #[allow(dead_code)]
    stderr: Vec<u8>,
}

fn run_command_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
    hwnd_raw: usize,
) -> Result<CmdOutput, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().map_err(|e| format!("{e}"))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let t_out = thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut v);
        }
        v
    });
    let t_err = thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut v);
        }
        v
    });

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if started.elapsed() >= timeout || !window_alive(hwnd_raw) {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = t_out.join();
                    let _ = t_err.join();
                    return Err(if crate::ui::is_en_global() {
                        "Process timed out or cancelled".to_string()
                    } else {
                        "Процесс превысил время ожидания или был прерван".to_string()
                    });
                }
                thread::sleep(Duration::from_millis(120));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = t_out.join();
                let _ = t_err.join();
                return Err(format!("{e}"));
            }
        }
    };

    let _ = t_out.join();
    let stderr = t_err.join().unwrap_or_default();
    Ok(CmdOutput {
        success: status.success(),
        stderr,
    })
}

// ---------------------------------------------------------------------------
// Telegram TinyASR: карта 75 языков -> компактный пакет (29–38 МБ) + загрузчик
// ---------------------------------------------------------------------------

fn tinyasr_dir() -> PathBuf {
    if let Some(la) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(la).join("DerzanSound").join("tinyasr")
    } else {
        std::env::temp_dir().join("DerzanSound_tinyasr")
    }
}

/// Языки, поддерживаемые автоопределением `tinylid` и пакетами TinyASR.
const TINYASR_SUPPORTED_LANGS: &[&str] = &[
    "ru", "en", "uk", "es", "it", "pt", "fr", "de", "pl", "cs", "sk", "tr", "az", "ja", "ko",
    "zh", "yue", "kk", "ky", "be", "uz", "bg", "sr", "hr", "bs", "sl", "mk", "nl", "sv", "no",
    "da", "is", "af", "hu", "fi", "et", "ro", "sq", "lt", "lv", "el", "ar", "fa", "he", "hi",
    "mr", "ur", "bn", "id", "ms", "vi", "th", "lo", "ka", "hy", "tt", "ba", "tg", "tk", "mn",
    "am", "my", "km", "ku", "ta", "te", "kn", "ml", "gu", "pa", "si", "or", "as",
];

/// Возвращает имя пакета `.tzf` (без `.gz`) для любого из 75 языков TinyASR.
fn pack_for_lang(lang: &str) -> &'static str {
    let base = lang.split(['-', '_']).next().unwrap_or("en");
    match base {
        "en" | "ru" | "uk" => "en-ru-uk.tzf",
        "es" | "it" | "pt" => "en-es-it-pt.tzf",
        "fr" | "de" => "fr-de.tzf",
        "pl" | "cs" | "sk" => "pl-cs-sk.tzf",
        "bg" | "sr" | "hr" | "bs" | "sl" | "mk" => "bg-sr-hr-bs-sl-mk.tzf",
        "nl" | "sv" | "no" | "da" | "is" | "af" => "nl-sv-no-da-is-af.tzf",
        "hu" | "fi" | "et" => "hu-fi-et.tzf",
        "ro" | "sq" => "ro-sq.tzf",
        "lt" | "lv" => "lt-lv.tzf",
        "tr" | "az" => "tr-az.tzf",
        "kk" | "ky" => "kk-ky.tzf",
        "tt" | "ba" => "tt-ba.tzf",
        "ka" | "hy" => "ka-hy.tzf",
        "be" => "be.tzf",
        "el" => "el.tzf",
        "uz" => "uz.tzf",
        "tg" => "tg.tzf",
        "tk" => "tk.tzf",
        "ja" => "ja.tzf",
        "ko" => "ko.tzf",
        "zh" => "zh.tzf",
        "yue" => "yue.tzf",
        "vi" => "vi.tzf",
        "th" | "lo" => "th-lo.tzf",
        "id" | "ms" => "id-ms.tzf",
        "ar" => "ar.tzf",
        "fa" => "fa.tzf",
        "he" => "he.tzf",
        "hi" | "mr" | "ur" => "hi-mr-ur.tzf",
        "bn" => "bn.tzf",
        "ta" | "te" | "kn" | "ml" => "ta-te-kn-ml.tzf",
        "gu" | "pa" | "si" | "or" | "as" => "gu-bn-pa-si-or-as.tzf",
        "am" => "am.tzf",
        "mn" => "mn.tzf",
        "my" => "my.tzf",
        "km" => "en-km.tzf",
        "ku" => "ku.tzf",
        _ => "en-ru-uk.tzf",
    }
}

/// Скачивает и распаковывает `.gz` файл модели Telegram TinyASR с поддержкой 3 зеркал и прогресса.
fn ensure_tinyasr_file(
    dir: &Path,
    uncompressed_name: &str,
    min_uncompressed_bytes: u64,
    label_ru: &str,
    label_en: &str,
    report: &dyn Fn(&str),
) -> Result<PathBuf, String> {
    let lock = SETUP_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let en = crate::ui::is_en_global();
    fs::create_dir_all(dir).map_err(|e| {
        if en {
            format!("Failed to create tinyasr folder: {e}")
        } else {
            format!("Не удалось создать папку tinyasr: {e}")
        }
    })?;

    let final_path = dir.join(uncompressed_name);
    if let Ok(meta) = fs::metadata(&final_path) {
        if meta.len() >= min_uncompressed_bytes {
            return Ok(final_path);
        }
        let _ = fs::remove_file(&final_path);
    }

    let gz_name = format!("{uncompressed_name}.gz");
    let gz_tmp = dir.join(format!("{gz_name}.part"));
    let out_tmp = dir.join(format!("{uncompressed_name}.tmp"));
    let _ = fs::remove_file(&gz_tmp);
    let _ = fs::remove_file(&out_tmp);

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(12))
        .timeout_read(Duration::from_secs(90))
        .build();

    let mut resp_opt = None;
    let mut last_err = String::new();
    for base in TINYASR_MIRRORS {
        let url = format!("{base}/{gz_name}");
        match agent.get(&url).set("User-Agent", "DerzanSound/1.3").call() {
            Ok(r) if r.status() == 200 => {
                resp_opt = Some(r);
                break;
            }
            Ok(r) => last_err = format!("HTTP {}", r.status()),
            Err(e) => last_err = format!("{e}"),
        }
    }

    let resp = resp_opt.ok_or_else(|| {
        if en {
            format!("Failed to download {label_en}: {last_err}")
        } else {
            format!("Не удалось скачать {label_ru}: {last_err}")
        }
    })?;

    let expected_gz = resp
        .header("content-length")
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| n > 0);
    let total_mb = expected_gz.unwrap_or(min_uncompressed_bytes) as f64 / (1024.0 * 1024.0);

    report(&if en {
        format!("Downloading {label_en} ({total_mb:.0} MB)…")
    } else {
        format!("Скачиваем {label_ru} ({total_mb:.0} МБ)…")
    });

    let mut reader = resp.into_reader();
    let mut f = File::create(&gz_tmp).map_err(|e| format!("{e}"))?;
    let mut buf = vec![0u8; 128 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_reported_mb: u64 = 0;
    let t0 = Instant::now();

    loop {
        let n = reader.read(&mut buf).map_err(|e| {
            let _ = fs::remove_file(&gz_tmp);
            if en {
                format!("Download interrupted ({label_en}): {e}")
            } else {
                format!("Загрузка прервана ({label_ru}): {e}")
            }
        })?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| {
            let _ = fs::remove_file(&gz_tmp);
            format!("{e}")
        })?;
        downloaded += n as u64;
        let mb = downloaded / (1024 * 1024);
        if total_mb >= 6.0 && mb >= last_reported_mb + 2 {
            last_reported_mb = mb;
            let speed =
                (downloaded as f64 / (1024.0 * 1024.0)) / t0.elapsed().as_secs_f64().max(0.2);
            report(&if en {
                format!("Downloading {label_en}: {mb} / {total_mb:.0} MB ({speed:.1} MB/s)…")
            } else {
                format!("Скачиваем {label_ru}: {mb} / {total_mb:.0} МБ ({speed:.1} МБ/с)…")
            });
        }
    }
    f.flush().map_err(|e| format!("{e}"))?;
    drop(f);

    if let Some(exp) = expected_gz {
        if downloaded != exp {
            let _ = fs::remove_file(&gz_tmp);
            return Err(if en {
                format!("Incomplete download for {label_en}")
            } else {
                format!("Неполная загрузка {label_ru}")
            });
        }
    }

    report(&if en {
        format!("Unpacking {label_en}…")
    } else {
        format!("Распаковываем {label_ru}…")
    });

    let unpack_res = (|| -> std::io::Result<u64> {
        let gz_file = File::open(&gz_tmp)?;
        let mut decoder = GzDecoder::new(gz_file);
        let mut out_f = File::create(&out_tmp)?;
        let written = std::io::copy(&mut decoder, &mut out_f)?;
        out_f.flush()?;
        Ok(written)
    })();
    let _ = fs::remove_file(&gz_tmp);

    let written = match unpack_res {
        Ok(w) if w >= min_uncompressed_bytes => w,
        Ok(_) => {
            let _ = fs::remove_file(&out_tmp);
            return Err(if en {
                format!("Unpacked {label_en} is corrupted")
            } else {
                format!("Распакованный файл {label_ru} повреждён")
            });
        }
        Err(e) => {
            let _ = fs::remove_file(&out_tmp);
            return Err(if en {
                format!("Failed to unpack {label_en}: {e}")
            } else {
                format!("Ошибка распаковки {label_ru}: {e}")
            });
        }
    };
    let _ = written;

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&out_tmp, &final_path).map_err(|e| {
        let _ = fs::remove_file(&out_tmp);
        format!("{e}")
    })?;
    Ok(final_path)
}

/// Определяет язык из уже существующего текста песни (мгновенно и точнее аудио-LID при наличии текста).
fn detect_lang_from_lyrics(existing: &LyricsData) -> Option<&'static str> {
    let mut ru_cyr = 0usize;
    let mut uk_spec = 0usize;
    let mut be_spec = 0usize;
    let mut kk_spec = 0usize;
    let mut ja_kana = 0usize;
    let mut ko_hangul = 0usize;
    let mut cjk_han = 0usize;
    let mut arabic = 0usize;
    let mut hebrew = 0usize;
    let mut greek = 0usize;
    let mut latin = 0usize;
    let mut fr_diac = 0usize;
    let mut de_diac = 0usize;
    let mut es_diac = 0usize;
    let mut pt_diac = 0usize;
    let mut pl_diac = 0usize;
    let mut tr_diac = 0usize;

    for l in &existing.lines {
        for c in l.text.chars() {
            match c {
                'а'..='я' | 'А'..='Я' | 'ё' | 'Ё' => ru_cyr += 1,
                'і' | 'І' | 'ї' | 'Ї' | 'є' | 'Є' | 'ґ' | 'Ґ' => uk_spec += 1,
                'ў' | 'Ў' => be_spec += 1,
                'ә' | 'Ә' | 'ғ' | 'Ғ' | 'қ' | 'Қ' | 'ң' | 'Ң' | 'ө' | 'Ө' | 'ұ' | 'Ұ' | 'ү' | 'Ү' | 'һ' | 'Һ' => kk_spec += 1,
                '\u{3040}'..='\u{30FF}' => ja_kana += 1,
                '\u{AC00}'..='\u{D7AF}' => ko_hangul += 1,
                '\u{4E00}'..='\u{9FFF}' => cjk_han += 1,
                '\u{0600}'..='\u{06FF}' => arabic += 1,
                '\u{0590}'..='\u{05FF}' => hebrew += 1,
                '\u{0370}'..='\u{03FF}' => greek += 1,
                'a'..='z' | 'A'..='Z' => latin += 1,
                'é' | 'è' | 'ê' | 'ë' | 'ç' | 'à' | 'ù' | 'ô' | 'î' | 'œ' => {
                    latin += 1;
                    fr_diac += 1;
                }
                'ä' | 'ö' | 'ü' | 'ß' => {
                    latin += 1;
                    de_diac += 1;
                }
                'ñ' | '¿' | '¡' => {
                    latin += 1;
                    es_diac += 1;
                }
                'ã' | 'õ' => {
                    latin += 1;
                    pt_diac += 1;
                }
                'ą' | 'ć' | 'ę' | 'ł' | 'ń' | 'ś' | 'ź' | 'ż' => {
                    latin += 1;
                    pl_diac += 1;
                }
                'ğ' | 'ı' | 'İ' | 'ş' => {
                    latin += 1;
                    tr_diac += 1;
                }
                _ => {}
            }
        }
    }

    let total = ru_cyr + uk_spec + be_spec + kk_spec + ja_kana + ko_hangul + cjk_han + arabic + hebrew + greek + latin;
    if total < 12 {
        return None;
    }
    if ko_hangul >= 6 {
        return Some("ko");
    }
    if ja_kana >= 4 {
        return Some("ja");
    }
    if cjk_han >= 8 && ja_kana == 0 {
        return Some("zh");
    }
    if arabic * 3 >= total {
        return Some("ar");
    }
    if hebrew * 3 >= total {
        return Some("he");
    }
    if greek * 3 >= total {
        return Some("el");
    }
    let cyr_total = ru_cyr + uk_spec + be_spec + kk_spec;
    if cyr_total * 2 >= total {
        if kk_spec >= 3 {
            return Some("kk");
        }
        if be_spec >= 2 {
            return Some("be");
        }
        if uk_spec >= 3 {
            return Some("uk");
        }
        return Some("ru");
    }
    if latin * 2 >= total {
        if pl_diac >= 3 {
            return Some("pl");
        }
        if tr_diac >= 3 {
            return Some("tr");
        }
        if de_diac >= 3 {
            return Some("de");
        }
        if pt_diac >= 2 {
            return Some("pt");
        }
        if es_diac >= 2 {
            return Some("es");
        }
        if fr_diac >= 5 {
            return Some("fr");
        }
        // Остальную латиницу отдаём либо в en, либо (если есть сомнения) уточним через tinylid
        let all_words: String = existing
            .lines
            .iter()
            .take(12)
            .map(|l| l.text.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        let en_hits = [" the ", " you ", " and ", " that ", " with ", " my ", " i'm ", " don't ", " your "]
            .iter()
            .filter(|&&w| all_words.contains(w))
            .count();
        if en_hits >= 2 {
            return Some("en");
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Декодирование аудио (чистый Rust без ffmpeg + fallback на ffmpeg при экзотике)
// ---------------------------------------------------------------------------

fn decode_and_isolate(
    track_path: &Path,
    filter_mode: VocalFilterMode,
    hwnd_raw: usize,
    report: &dyn Fn(&str),
) -> Result<Vec<f32>, String> {
    let en = crate::ui::is_en_global();
    report(if en {
        "Decoding audio…"
    } else {
        "Декодируем аудио…"
    });

    let (left, right) = match crate::vocal_dsp::decode_track_to_stereo_16k(track_path) {
        Ok(pair) => pair,
        Err(native_err) => {
            // Запасной путь через ffmpeg только для редких контейнеров (например, WMA/Opus)
            decode_via_ffmpeg_fallback(track_path, hwnd_raw).map_err(|ff_err| {
                if en {
                    format!("Audio decode failed ({native_err}; ffmpeg: {ff_err})")
                } else {
                    format!("Не удалось декодировать трек ({native_err}; ffmpeg: {ff_err})")
                }
            })?
        }
    };

    if !window_alive(hwnd_raw) {
        return Err("Cancelled".to_string());
    }

    report(match filter_mode {
        VocalFilterMode::Auto => {
            if en {
                "Isolating vocals from bass & mix…"
            } else {
                "Отделяем вокал от басов и бита…"
            }
        }
        VocalFilterMode::Fast => {
            if en {
                "Filtering bass & normalizing…"
            } else {
                "Режем бас и выравниваем вокал…"
            }
        }
        VocalFilterMode::Off => {
            if en {
                "Normalizing audio…"
            } else {
                "Нормализуем аудио…"
            }
        }
    });

    let pcm = crate::vocal_dsp::isolate_vocals_16k(&left, &right, filter_mode);
    drop(left);
    drop(right);
    if pcm.len() < 4000 {
        return Err(if en {
            "Audio track is too short".to_string()
        } else {
            "Аудиофайл слишком короткий".to_string()
        });
    }
    Ok(pcm)
}

fn decode_via_ffmpeg_fallback(
    track_path: &Path,
    hwnd_raw: usize,
) -> Result<(Vec<f32>, Vec<f32>), String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = TMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let wav_path = std::env::temp_dir().join(format!("derzan_ff_{pid}_{stamp}_{seq}.wav"));
    let _cleanup = TempFileGuard(vec![wav_path.clone()]);

    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-nostdin")
        .arg("-y")
        .arg("-i")
        .arg(track_path)
        .args(["-vn", "-sn", "-dn", "-ar", "16000", "-ac", "2", "-c:a", "pcm_s16le"])
        .arg(&wav_path);

    let out = run_command_with_timeout(&mut cmd, Duration::from_secs(120), hwnd_raw)?;
    if !out.success || !wav_path.exists() {
        return Err("ffmpeg failed".to_string());
    }
    let data = fs::read(&wav_path).map_err(|e| format!("{e}"))?;
    if data.len() < 44 || &data[0..4] != b"RIFF" {
        return Err("bad wav".to_string());
    }
    let mut pos = 12usize;
    let mut pcm: &[u8] = &[];
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let sz =
            u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
                as usize;
        let bs = pos + 8;
        let be = (bs + sz).min(data.len());
        if id == b"data" {
            pcm = &data[bs..be];
            break;
        }
        pos = bs + sz + (sz & 1);
    }
    let n_frames = pcm.len() / 4;
    let mut l = Vec::with_capacity(n_frames);
    let mut r = Vec::with_capacity(n_frames);
    for c in pcm.chunks_exact(4) {
        l.push(i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0);
        r.push(i16::from_le_bytes([c[2], c[3]]) as f32 / 32768.0);
    }
    Ok((l, r))
}

// ---------------------------------------------------------------------------
// Основной пайплайн Telegram TinyASR
// ---------------------------------------------------------------------------

fn run_tinyasr_pipeline(
    pcm: &[f32],
    existing: Option<&LyricsData>,
    config: SyncConfig,
    hwnd_raw: usize,
    report: &dyn Fn(&str),
) -> Result<LyricsData, String> {
    let en = crate::ui::is_en_global();
    let dir = tinyasr_dir();
    let audio_dur = pcm.len() as f32 / crate::vocal_dsp::TARGET_SR as f32;

    // 1. Определяем язык песни (из текста или через лёгкий tinylid 3.8 МБ)
    let mut chosen_lang = existing
        .and_then(detect_lang_from_lyrics)
        .map(|s| s.to_string());

    if chosen_lang.is_none() {
        let lid_path = ensure_tinyasr_file(
            &dir,
            "tinylid.bin",
            3_500_000,
            "определитель языка (3.8 МБ)",
            "language detector (3.8 MB)",
            report,
        )?;
        report(if en {
            "Detecting track language…"
        } else {
            "Определяем язык песни…"
        });
        let lid_bytes = fs::read(&lid_path).map_err(|e| format!("{e}"))?;
        let mut lid = tinyasr::lid::Model::from_bytes(&lid_bytes)
            .map_err(|e| format!("tinylid load: {e}"))?;
        let lid_threads = thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(2);
        lid.set_threads(lid_threads);

        let vocal_win = crate::vocal_dsp::pick_vocal_window_for_lid(pcm);
        // Для музыки запускаем tinylid без жёсткого Silero VAD, чтобы музыка не обрезала вокал
        let detected = lid.detect(vocal_win, TINYASR_SUPPORTED_LANGS);
        chosen_lang = Some(match detected {
            Some((code, prob)) if prob >= 0.22 => code,
            _ => {
                if en {
                    "en".to_string()
                } else {
                    "ru".to_string()
                }
            }
        });
    }

    let lang_code = chosen_lang.unwrap_or_else(|| "ru".to_string());
    let pack_name = pack_for_lang(&lang_code);
    let pack_short = pack_name.trim_end_matches(".tzf");

    // 2. Скачиваем компактную модель Telegram TinyASR (~32 МБ) и Silero VAD (~1.9 МБ)
    let asr_path = ensure_tinyasr_file(
        &dir,
        pack_name,
        20_000_000,
        &format!("Telegram TinyASR ({pack_short})"),
        &format!("Telegram TinyASR ({pack_short})"),
        report,
    )?;
    let vad_path = ensure_tinyasr_file(
        &dir,
        "silero_vad.onnx",
        1_500_000,
        "Silero VAD (1.9 МБ)",
        "Silero VAD (1.9 MB)",
        report,
    )?;

    if !window_alive(hwnd_raw) {
        return Err("Cancelled".to_string());
    }

    report(if en {
        "Loading Telegram TinyASR…"
    } else {
        "Загружаем Telegram TinyASR…"
    });
    let mut models = tinyasr::Models::load_file(&asr_path, &vad_path)
        .map_err(|e| format!("TinyASR load failed: {e}"))?;

    let threads = if config.fast_mode {
        thread::available_parallelism()
            .map(|n| n.get().clamp(1, 2))
            .unwrap_or(2)
    } else {
        thread::available_parallelism()
            .map(|n| n.get().clamp(2, 6))
            .unwrap_or(4)
    };
    models.set_threads(threads);
    // Выбираем точный код языка, который есть внутри загруженного пакета
    let model_langs: Vec<String> = models.langs().into_iter().map(|s| s.to_string()).collect();
    let effective_lang = if model_langs.iter().any(|l| {
        l.eq_ignore_ascii_case(&lang_code)
            || l.split(['-', '_'])
                .next()
                .map(|b| b.eq_ignore_ascii_case(&lang_code))
                .unwrap_or(false)
    }) {
        lang_code
    } else {
        model_langs
            .first()
            .cloned()
            .unwrap_or_else(|| "en".to_string())
    };

    // Контекстный бустинг редких слов и сленга из существующего текста песни
    let ctx_text: String = match existing {
        Some(ex) if !ex.instrumental && !ex.lines.is_empty() => ex
            .lines
            .iter()
            .map(|l| l.text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    };
    let has_ctx = !config.fast_mode && !ctx_text.is_empty();
    let ctx_sources = [(ctx_text.as_str(), 2.0f32)];
    let ctx_opt = if has_ctx {
        Some(&ctx_sources[..])
    } else {
        None
    };

    // Научно проверенный тюнинг для музыки:
    // - Когда есть текст песни (синхронизация 1:1): beam=4 + ContextGraph даёт +15..30% точности.
    // - При распознавании с нуля (без текста) или в режиме «Слабый ПК»: greedy (beam=1)
    //   не подавляет пение пустыми blank-токенами на громком бите и работает в 2× быстрее!
    let beam = if has_ctx { 4 } else { 1 };

    report(&if en {
        format!("Recognizing vocals ({effective_lang}): 0%…")
    } else {
        format!("Распознаём вокал ({effective_lang}): 0%…")
    });

    let mut last_pct: i32 = -1;
    let raw_words = models.transcribe_music_windowed(
        pcm,
        &effective_lang,
        beam,
        ctx_opt,
        tinyasr::DEFAULT_CONTEXT_SCORE,
        |frac| {
            let pct = (frac * 100.0).round() as i32;
            if pct >= last_pct + 5 || pct == 100 {
                last_pct = pct;
                report(&if en {
                    format!("Recognizing vocals ({effective_lang}): {pct}%…")
                } else {
                    format!("Распознаём вокал ({effective_lang}): {pct}%…")
                });
            }
        },
    )?;

    // Освобождаем модель (~46 МБ ОЗУ) сразу после распознавания
    drop(models);

    let words: Vec<(f32, f32, String)> = raw_words
        .into_iter()
        .filter(|w| !w.text.trim().is_empty())
        .map(|w| (w.start.max(0.0), w.end.max(w.start.max(0.0)), w.text))
        .collect();

    if words.is_empty() {
        return Err(if en {
            "No vocals detected in this track".to_string()
        } else {
            "В этом треке не удалось распознать вокал".to_string()
        });
    }

    let aligned = match existing {
        Some(ex) if !ex.instrumental && !ex.lines.is_empty() => {
            align_existing_lyrics_words(ex, &words, audio_dur)
        }
        _ => group_words_into_lyric_lines(&words),
    };

    Ok(aligned)
}

// ---------------------------------------------------------------------------
// Группировка слов с таймингами в красивые музыкальные строки (распознавание с нуля)
// ---------------------------------------------------------------------------

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(s.len());
    for uc in first.to_uppercase() {
        out.push(uc);
    }
    out.push_str(chars.as_str());
    out
}

fn group_words_into_lyric_lines(words: &[(f32, f32, String)]) -> LyricsData {
    let mut lines: Vec<LyricLine> = Vec::new();
    let mut cur_text = String::new();
    let mut cur_start = 0.0f32;
    let mut cur_end = 0.0f32;

    let flush = |lines: &mut Vec<LyricLine>, text: &mut String, start: f32, end: f32, gap_after: f32| {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let end_secs = if gap_after >= 2.5 {
                Some((end + 0.5).max(start + 0.6))
            } else {
                None
            };
            lines.push(LyricLine {
                time_secs: Some(start),
                end_secs,
                text: capitalize_first(trimmed),
            });
        }
        text.clear();
    };

    for (idx, (ws, we, wtxt)) in words.iter().enumerate() {
        let t = wtxt.trim();
        if t.is_empty() {
            continue;
        }
        if cur_text.is_empty() {
            cur_start = *ws;
            cur_end = *we;
            cur_text.push_str(t);
        } else {
            let gap = *ws - cur_end;
            let span = *we - cur_start;
            let cur_chars = cur_text.chars().count();
            let ends_strong = cur_text.ends_with(['.', '!', '?', '…', '。', '！', '？']);
            let ends_comma = cur_text.ends_with([',', ';', ':']);

            let should_break = gap >= 0.52
                || (ends_strong && cur_chars >= 10)
                || (ends_comma && cur_chars >= 26)
                || cur_chars + t.chars().count() + 1 > 46
                || span >= 4.4;

            if should_break {
                flush(&mut lines, &mut cur_text, cur_start, cur_end, gap.max(0.0));
                cur_start = *ws;
                cur_end = *we;
                cur_text.push_str(t);
            } else {
                cur_text.push(' ');
                cur_text.push_str(t);
                cur_end = (*we).max(cur_end);
            }
        }

        if idx + 1 == words.len() {
            flush(&mut lines, &mut cur_text, cur_start, cur_end, 3.0);
        }
    }

    LyricsData {
        synced: true,
        instrumental: false,
        hold_secs: None,
        lines,
    }
}

// ---------------------------------------------------------------------------
// Точный выравниватель существующего текста по потоку слов (Non-Overlapping Time-Aware DP)
// ---------------------------------------------------------------------------

fn norm_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                cur.push(if lc == 'ё' { 'е' } else { lc });
            }
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn lexical_similarity(a: &str, b: &str) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let wa: HashSet<&str> = a.split_whitespace().collect();
    let wb: HashSet<&str> = b.split_whitespace().collect();
    let word_score = if wa.is_empty() || wb.is_empty() {
        0.0
    } else {
        let inter = wa.intersection(&wb).count() as f32;
        (2.0 * inter) / (wa.len() + wb.len()) as f32
    };

    let ca: Vec<char> = a.chars().filter(|c| !c.is_whitespace()).collect();
    let cb: Vec<char> = b.chars().filter(|c| !c.is_whitespace()).collect();
    let bigram_score = if ca.len() >= 2 && cb.len() >= 2 {
        let ba: HashSet<(char, char)> = ca.windows(2).map(|w| (w[0], w[1])).collect();
        let bb: HashSet<(char, char)> = cb.windows(2).map(|w| (w[0], w[1])).collect();
        let inter = ba.intersection(&bb).count() as f32;
        (2.0 * inter) / (ba.len() + bb.len()).max(1) as f32
    } else {
        0.0
    };

    let raw = word_score.max(bigram_score * 0.92);
    if ca.len() < 4 {
        raw * 0.65
    } else {
        raw
    }
}

fn align_existing_lyrics_words(
    existing: &LyricsData,
    segments_or_words: &[(f32, f32, String)],
    audio_dur: f32,
) -> LyricsData {
    let lines: Vec<String> = existing
        .lines
        .iter()
        .map(|l| l.text.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    let n = lines.len();
    if segments_or_words.is_empty() {
        return existing.clone();
    }
    if n == 0 {
        return group_words_into_lyric_lines(segments_or_words);
    }

    // Разворачиваем сегменты/слова в единый поток нормализованных слов с точным временем
    let mut flat_words: Vec<(f32, f32, String)> = Vec::new();
    for (s, e, text) in segments_or_words {
        let ws = norm_words(text);
        let cnt = ws.len().max(1);
        for (idx, w) in ws.into_iter().enumerate() {
            let t0 = s + (e - s) * (idx as f32 / cnt as f32);
            let t1 = s + (e - s) * ((idx + 1) as f32 / cnt as f32);
            flat_words.push((t0, t1.max(t0), w));
        }
    }
    let mw = flat_words.len();
    if mw == 0 {
        return existing.clone();
    }

    let line_words: Vec<Vec<String>> = lines.iter().map(|l| norm_words(l)).collect();
    let line_norms: Vec<String> = line_words.iter().map(|ws| ws.join(" ")).collect();
    let char_weights: Vec<f32> = lines
        .iter()
        .map(|l| (l.chars().count().max(4)) as f32)
        .collect();
    let total_chars: f32 = char_weights.iter().sum::<f32>().max(1.0);
    let mut cum_frac = vec![0.0f32; n];
    {
        let mut acc = 0.0f32;
        for i in 0..n {
            cum_frac[i] = acc / total_chars;
            acc += char_weights[i];
        }
    }

    let min_t = flat_words.first().map(|x| x.0).unwrap_or(0.0);
    let max_t = flat_words
        .last()
        .map(|x| x.1)
        .unwrap_or(audio_dur.max(1.0));
    let span_t = (max_t - min_t).max(1.0);

    // Минимальный шаг по словам между соседними строками (запрещает налипание на один припев)
    let step_words: Vec<usize> = line_words
        .iter()
        .map(|ws| ((ws.len() + 1) / 2).max(1))
        .collect();

    let mut score_mat = vec![vec![0.0f32; mw]; n];
    for i in 0..n {
        let k = line_words[i].len().clamp(1, 14);
        if line_norms[i].is_empty() {
            continue;
        }
        let exp_frac = cum_frac[i];
        for j in 0..mw {
            let t_frac = ((flat_words[j].0 - min_t) / span_t).clamp(0.0, 1.0);
            let dt_diff = (exp_frac - t_frac).abs();
            if dt_diff > 0.55 {
                continue;
            }
            let mut best_lex = 0.0f32;
            for dk in [0isize, -1, 1] {
                let len = (k as isize + dk).clamp(1, 16) as usize;
                let end_j = (j + len).min(mw);
                let span_text: String = flat_words[j..end_j]
                    .iter()
                    .map(|x| x.2.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                let lex = lexical_similarity(&line_norms[i], &span_text);
                if lex > best_lex {
                    best_lex = lex;
                }
            }
            if best_lex >= 0.36 && (dt_diff <= 0.38 || best_lex >= 0.60) {
                let time_prior = (1.0 - 0.75 * dt_diff).max(0.20);
                let first_bonus =
                    if !line_words[i].is_empty() && flat_words[j].2 == line_words[i][0] {
                        0.14
                    } else {
                        0.0
                    };
                let len_weight = (line_words[i].len() as f32 / 3.0).clamp(0.45, 1.35);
                score_mat[i][j] = (best_lex + first_bonus) * time_prior * len_weight;
            }
        }
    }

    // Непересекающийся монотонный DP
    let mut dp = vec![vec![0.0f32; mw + 1]; n + 1];
    let mut take = vec![vec![false; mw + 1]; n + 1];
    let mut back_j = vec![vec![0usize; mw + 1]; n + 1];

    for i in 1..=n {
        let prev_step = if i >= 2 { step_words[i - 2] } else { 1 };
        for j in 1..=mw {
            let mut best = dp[i - 1][j];
            let mut chosen = false;
            let mut bj = j;
            if dp[i][j - 1] > best {
                best = dp[i][j - 1];
                bj = j - 1;
            }
            let sc = score_mat[i - 1][j - 1];
            if sc > 0.0 {
                let prev_j_lim = (j - 1).saturating_sub(prev_step - 1);
                let cand = dp[i - 1][prev_j_lim] + sc;
                if cand > best {
                    best = cand;
                    chosen = true;
                    bj = prev_j_lim;
                }
            }
            dp[i][j] = best;
            take[i][j] = chosen;
            back_j[i][j] = bj;
        }
    }

    let mut anchors: Vec<(usize, usize)> = Vec::new();
    let (mut ci, mut cj) = (n, mw);
    while ci > 0 && cj > 0 {
        if take[ci][cj] {
            anchors.push((ci - 1, cj - 1));
            let pj = back_j[ci][cj];
            ci -= 1;
            cj = pj;
        } else if dp[ci - 1][cj] >= dp[ci][cj - 1] {
            ci -= 1;
        } else {
            cj -= 1;
        }
    }
    anchors.reverse();

    let mut times = vec![0.0f32; n];
    let mut end_hints: Vec<Option<f32>> = vec![None; n];

    if !anchors.is_empty() {
        for &(ai, aj) in &anchors {
            times[ai] = flat_words[aj].0;
            let k = line_words[ai].len().clamp(1, 14);
            let end_j = (aj + k).min(mw).saturating_sub(1);
            end_hints[ai] = Some(flat_words[end_j].1);
        }

        for w in anchors.windows(2) {
            let (i0, _) = w[0];
            let (i1, _) = w[1];
            if i1 <= i0 + 1 {
                continue;
            }
            let t0 = times[i0];
            let t1 = times[i1].max(t0);
            let span = t1 - t0;
            let total_w: f32 = char_weights[i0..i1].iter().sum::<f32>().max(1.0);
            let mut acc = 0.0f32;
            for k in (i0 + 1)..i1 {
                acc += char_weights[k - 1];
                times[k] = t0 + span * (acc / total_w);
            }
        }

        let (first_i, _) = anchors[0];
        let (last_i, last_j) = *anchors.last().unwrap();
        let sec_per_char = if anchors.len() >= 2 && last_i > first_i {
            let anchor_w: f32 = char_weights[first_i..last_i].iter().sum::<f32>().max(1.0);
            let anchor_dt = (times[last_i] - times[first_i]).max(0.5);
            (anchor_dt / anchor_w).clamp(0.03, 0.25)
        } else {
            let total_w: f32 = char_weights.iter().sum::<f32>().max(1.0);
            ((max_t - min_t).max(1.0) / total_w).clamp(0.04, 0.20)
        };

        if first_i > 0 {
            let t_end = times[first_i];
            let lead_w: f32 = char_weights[..first_i].iter().sum::<f32>().max(1.0);
            let est_start = (t_end - lead_w * sec_per_char)
                .max(min_t.min(t_end))
                .max(0.0);
            let span = (t_end - est_start).max(0.0);
            let mut acc = 0.0f32;
            for k in 0..first_i {
                times[k] = est_start + span * (acc / lead_w);
                acc += char_weights[k];
            }
        }

        if last_i + 1 < n {
            let tail_end = flat_words[last_j].1.max(max_t);
            let mut prev_t = times[last_i];
            for k in (last_i + 1)..n {
                let dt = (char_weights[k - 1] * sec_per_char).max(0.35);
                prev_t = (prev_t + dt).min(tail_end.max(prev_t + 0.2));
                times[k] = prev_t;
            }
        }
    } else {
        let span = (max_t - min_t).max((n as f32) * 1.2);
        let total_w: f32 = char_weights.iter().sum::<f32>().max(1.0);
        let mut acc = 0.0f32;
        for i in 0..n {
            times[i] = min_t + span * (acc / total_w);
            acc += char_weights[i];
        }
    }

    for i in 1..n {
        if times[i] < times[i - 1] {
            times[i] = times[i - 1];
        }
    }

    // Ставим аккуратный end_secs перед длинными инструментальными паузами (>= 3.5 сек)
    let mut out_lines = Vec::with_capacity(n);
    for i in 0..n {
        let t = times[i];
        let next_t = times.get(i + 1).copied();
        let end_secs = match (end_hints[i], next_t) {
            (Some(eh), Some(nt)) if nt - eh >= 3.5 && eh > t + 0.25 => {
                Some((eh + 0.6).min(nt - 0.3))
            }
            (Some(eh), None) if eh > t + 0.25 => Some(eh + 0.8),
            _ => None,
        };
        out_lines.push(LyricLine {
            time_secs: Some(t),
            end_secs,
            text: lines[i].clone(),
        });
    }

    LyricsData {
        synced: true,
        instrumental: false,
        hold_secs: existing.hold_secs,
        lines: out_lines,
    }
}

// ---------------------------------------------------------------------------
// Опциональный классический движок whisper.cpp (для совместимости)
// ---------------------------------------------------------------------------

fn whisper_tools_dir() -> PathBuf {
    if let Some(la) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(la).join("DerzanSound").join("whisper")
    } else {
        std::env::temp_dir().join("DerzanSound_whisper")
    }
}

fn find_whisper_cli(dir: &Path) -> Option<PathBuf> {
    find_exe_recursive(dir, 0, "whisper-cli.exe")
        .or_else(|| find_exe_recursive(dir, 0, "main.exe"))
}

fn find_exe_recursive(dir: &Path, depth: usize, target_lower: &str) -> Option<PathBuf> {
    if depth > 3 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.eq_ignore_ascii_case(target_lower) {
                    return Some(p);
                }
            }
        } else if p.is_dir() {
            subdirs.push(p);
        }
    }
    for sub in subdirs {
        if let Some(found) = find_exe_recursive(&sub, depth + 1, target_lower) {
            return Some(found);
        }
    }
    None
}

fn is_valid_ggml_model(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if meta.len() < 120_000_000 || meta.len() > 260_000_000 {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_err() {
        return false;
    }
    &magic == b"lmgg" || &magic == b"ggml" || &magic == b"tfgg" || &magic == b"ggjt"
}

fn ensure_whisper_ready(
    dir: &Path,
    hwnd_raw: usize,
    report: &dyn Fn(&str),
) -> Result<(PathBuf, PathBuf), String> {
    let lock = SETUP_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let en = crate::ui::is_en_global();
    fs::create_dir_all(dir).map_err(|e| format!("{e}"))?;

    let cli_path = if let Some(found) = find_whisper_cli(dir) {
        found
    } else {
        report(if en {
            "Downloading whisper.cpp (4 MB)…"
        } else {
            "Скачиваем whisper.cpp (4 МБ)…"
        });
        let zip_path = dir.join("whisper.zip");
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(120))
            .build();
        let resp = agent
            .get(WHISPER_ZIP_URL)
            .set("User-Agent", "DerzanSound/1.3")
            .call()
            .map_err(|e| format!("Failed to download whisper.cpp: {e}"))?;
        let mut reader = resp.into_reader();
        let mut f = File::create(&zip_path).map_err(|e| format!("{e}"))?;
        std::io::copy(&mut reader, &mut f).map_err(|e| format!("{e}"))?;
        drop(f);

        report(if en {
            "Unpacking whisper.cpp…"
        } else {
            "Распаковываем whisper.cpp…"
        });
        let zip_esc = zip_path.to_string_lossy().replace('\'', "''");
        let dir_esc = dir.to_string_lossy().replace('\'', "''");
        let ps_cmd = format!(
            "Expand-Archive -LiteralPath '{zip_esc}' -DestinationPath '{dir_esc}' -Force"
        );
        let mut ps = Command::new(powershell_exe_path());
        ps.args(["-NoProfile", "-Command", &ps_cmd]);
        let out = run_command_with_timeout(&mut ps, Duration::from_secs(90), hwnd_raw)?;
        let _ = fs::remove_file(&zip_path);
        if !out.success {
            return Err("Failed to unpack whisper.cpp".to_string());
        }
        find_whisper_cli(dir).ok_or_else(|| "whisper-cli.exe not found".to_string())?
    };

    let model_path = dir.join(WHISPER_MODEL_NAME);
    if !is_valid_ggml_model(&model_path) {
        if model_path.exists() {
            let _ = fs::remove_file(&model_path);
        }
        download_whisper_model(dir, &model_path, report)?;
    }

    Ok((cli_path, model_path))
}

fn download_whisper_model(
    dir: &Path,
    model_path: &Path,
    report: &dyn Fn(&str),
) -> Result<(), String> {
    let en = crate::ui::is_en_global();
    let part_path = dir.join(format!("{WHISPER_MODEL_NAME}.part"));
    report(if en {
        "Downloading Whisper Small (190 MB)…"
    } else {
        "Скачиваем Whisper Small (190 МБ)…"
    });
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(420))
        .build();
    let mut resp_opt = None;
    let mut last_err = String::new();
    for &url in WHISPER_MODEL_URLS {
        match agent.get(url).set("User-Agent", "DerzanSound/1.3").call() {
            Ok(r) => {
                resp_opt = Some(r);
                break;
            }
            Err(e) => last_err = format!("{e}"),
        }
    }
    let resp = resp_opt.ok_or_else(|| format!("Failed to download Whisper: {last_err}"))?;
    let expected_total = resp
        .header("content-length")
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| n > 0);
    let total_mb = (expected_total.unwrap_or(190_000_000) as f64) / (1024.0 * 1024.0);

    let mut reader = resp.into_reader();
    let mut f = File::create(&part_path).map_err(|e| format!("{e}"))?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_reported_mb: u64 = 0;
    let t0 = Instant::now();
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("{e}"))?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| format!("{e}"))?;
        downloaded += n as u64;
        let mb = downloaded / (1024 * 1024);
        if mb >= last_reported_mb + 2 {
            last_reported_mb = mb;
            let speed =
                (downloaded as f64 / (1024.0 * 1024.0)) / t0.elapsed().as_secs_f64().max(0.2);
            report(&if en {
                format!("Downloading Whisper Small: {mb} / {total_mb:.0} MB ({speed:.1} MB/s)…")
            } else {
                format!("Скачиваем Whisper Small: {mb} / {total_mb:.0} МБ ({speed:.1} МБ/с)…")
            });
        }
    }
    f.flush().map_err(|e| format!("{e}"))?;
    drop(f);

    if !is_valid_ggml_model(&part_path) {
        let _ = fs::remove_file(&part_path);
        return Err("Downloaded Whisper model is corrupted".to_string());
    }
    if model_path.exists() {
        let _ = fs::remove_file(model_path);
    }
    fs::rename(&part_path, model_path).map_err(|e| format!("{e}"))?;
    Ok(())
}

fn parse_srt_timestamp(s: &str) -> Option<f32> {
    let first_tok = s.split_whitespace().next()?;
    let clean = first_tok.trim().replace(',', ".");
    let mut parts = clean.split(':');
    let h: f32 = parts.next()?.trim().parse().ok()?;
    let m: f32 = parts.next()?.trim().parse().ok()?;
    let sec: f32 = parts.next()?.trim().parse().ok()?;
    let total = h * 3600.0 + m * 60.0 + sec;
    if total.is_finite() && total >= 0.0 {
        Some(total)
    } else {
        None
    }
}

fn parse_srt(srt_text: &str) -> Vec<(f32, f32, String)> {
    let normalized = srt_text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::new();
    let mut block_lines: Vec<&str> = Vec::new();
    let flush_block = |bl: &mut Vec<&str>, out: &mut Vec<(f32, f32, String)>| {
        if bl.is_empty() {
            return;
        }
        let mut iter = bl.iter().copied();
        let Some(first) = iter.next() else {
            bl.clear();
            return;
        };
        let time_line = if first.contains("-->") {
            first
        } else if let Some(second) = iter.next() {
            if second.contains("-->") {
                second
            } else {
                bl.clear();
                return;
            }
        } else {
            bl.clear();
            return;
        };
        if let Some((start_s, end_s)) = time_line.split_once("-->") {
            if let (Some(start), Some(end)) =
                (parse_srt_timestamp(start_s), parse_srt_timestamp(end_s))
            {
                let text = iter.collect::<Vec<_>>().join(" ").trim().to_string();
                if !text.is_empty() {
                    let s0 = start.max(0.0);
                    out.push((s0, end.max(s0), text));
                }
            }
        }
        bl.clear();
    };
    for raw_line in normalized.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            flush_block(&mut block_lines, &mut out);
        } else {
            block_lines.push(trimmed);
        }
    }
    flush_block(&mut block_lines, &mut out);
    out
}

fn run_whisper_pipeline(
    pcm: &[f32],
    existing: Option<&LyricsData>,
    config: SyncConfig,
    hwnd_raw: usize,
    report: &dyn Fn(&str),
) -> Result<LyricsData, String> {
    let en = crate::ui::is_en_global();
    let tools_dir = whisper_tools_dir();
    let (cli_path, model_path) = ensure_whisper_ready(&tools_dir, hwnd_raw, report)?;
    let audio_dur = pcm.len() as f32 / crate::vocal_dsp::TARGET_SR as f32;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = TMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp_dir = std::env::temp_dir();
    let wav_path = tmp_dir.join(format!("derzan_sync_{pid}_{stamp}_{seq}.wav"));
    let out_prefix = tmp_dir.join(format!("derzan_sync_{pid}_{stamp}_{seq}_out"));
    let srt_path = tmp_dir.join(format!("derzan_sync_{pid}_{stamp}_{seq}_out.srt"));
    let _cleanup = TempFileGuard(vec![wav_path.clone(), srt_path.clone()]);

    crate::vocal_dsp::write_wav_mono16(&wav_path, pcm)?;

    report(if en {
        "Running Whisper AI…"
    } else {
        "Распознаём через Whisper AI…"
    });

    let cli_dir = cli_path.parent().unwrap_or(&tools_dir);
    let lang = existing
        .and_then(detect_lang_from_lyrics)
        .unwrap_or("auto");
    let threads = thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4)
        .to_string();
    let beam = if config.fast_mode { "1" } else { "3" };
    let args: Vec<String> = vec![
        "-m".into(),
        to_ansi_safe_path(&model_path),
        "-f".into(),
        to_ansi_safe_path(&wav_path),
        "-l".into(),
        lang.into(),
        "-t".into(),
        threads,
        "--beam-size".into(),
        beam.into(),
        "--best-of".into(),
        beam.into(),
        "--no-fallback".into(),
        "-osrt".into(),
        "-of".into(),
        to_ansi_safe_path(&out_prefix),
        "-ml".into(),
        "42".into(),
    ];

    let mut cmd = Command::new(&cli_path);
    cmd.current_dir(cli_dir).args(&args);
    let out = run_command_with_timeout(&mut cmd, Duration::from_secs(360), hwnd_raw)?;
    if !out.success {
        return Err(if en {
            "Whisper process failed".to_string()
        } else {
            "Ошибка процесса Whisper".to_string()
        });
    }

    let srt_raw = fs::read_to_string(&srt_path).unwrap_or_default();
    let segments = parse_srt(&srt_raw);
    if segments.is_empty() {
        return Err(if en {
            "No lyric lines detected in audio".to_string()
        } else {
            "В аудио не распознано ни одной строки".to_string()
        });
    }

    let aligned = match existing {
        Some(ex) if !ex.instrumental && !ex.lines.is_empty() => {
            align_existing_lyrics_words(ex, &segments, audio_dur)
        }
        _ => LyricsData {
            synced: true,
            instrumental: false,
            hold_secs: None,
            lines: segments
                .into_iter()
                .map(|(s, _, text)| LyricLine {
                    time_secs: Some(s),
                    end_secs: None,
                    text,
                })
                .collect(),
        },
    };
    Ok(aligned)
}

// ---------------------------------------------------------------------------
// Точка входа из UI
// ---------------------------------------------------------------------------

pub fn spawn_auto_sync(
    track_idx: usize,
    track_path: PathBuf,
    existing: Option<LyricsData>,
    config: SyncConfig,
    tx: Sender<SyncEvent>,
    hwnd_raw: usize,
    msg_id: u32,
) {
    thread::spawn(move || {
        let report = |status: &str| {
            if tx
                .send(SyncEvent::Progress {
                    track_idx,
                    status: status.to_string(),
                })
                .is_ok()
            {
                wake_ui(hwnd_raw, msg_id);
            }
        };

        let result = (|| -> Result<LyricsData, String> {
            let pcm = decode_and_isolate(&track_path, config.vocal_filter, hwnd_raw, &report)?;
            match config.engine {
                AsrEngine::TinyAsr => {
                    run_tinyasr_pipeline(&pcm, existing.as_ref(), config, hwnd_raw, &report)
                }
                AsrEngine::Whisper => {
                    run_whisper_pipeline(&pcm, existing.as_ref(), config, hwnd_raw, &report)
                }
            }
        })();

        if tx
            .send(SyncEvent::Done {
                track_idx,
                track_path,
                result,
            })
            .is_ok()
        {
            wake_ui(hwnd_raw, msg_id);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_mapping_covers_major_languages() {
        assert_eq!(pack_for_lang("ru"), "en-ru-uk.tzf");
        assert_eq!(pack_for_lang("en"), "en-ru-uk.tzf");
        assert_eq!(pack_for_lang("uk"), "en-ru-uk.tzf");
        assert_eq!(pack_for_lang("ja"), "ja.tzf");
        assert_eq!(pack_for_lang("ko"), "ko.tzf");
        assert_eq!(pack_for_lang("fr"), "fr-de.tzf");
        assert_eq!(pack_for_lang("de"), "fr-de.tzf");
        assert_eq!(pack_for_lang("es"), "en-es-it-pt.tzf");
        assert_eq!(pack_for_lang("uz-Cyrl"), "uz.tzf");
    }

    #[test]
    fn word_grouping_and_alignment_work() {
        let words = vec![
            (1.0, 1.3, "привет".to_string()),
            (1.35, 1.7, "мир.".to_string()),
            (5.0, 5.4, "новый".to_string()),
            (5.45, 5.9, "куплет".to_string()),
        ];
        let grouped = group_words_into_lyric_lines(&words);
        assert_eq!(grouped.lines.len(), 2);
        assert_eq!(grouped.lines[0].text, "Привет мир.");
        assert!(grouped.lines[0].end_secs.is_some());
        assert_eq!(grouped.lines[1].text, "Новый куплет");
        assert!((grouped.lines[1].time_secs.unwrap() - 5.0).abs() < 0.01);

        let plain = LyricsData {
            synced: false,
            instrumental: false,
            hold_secs: None,
            lines: vec![
                LyricLine { time_secs: None, end_secs: None, text: "Привет мир".into() },
                LyricLine { time_secs: None, end_secs: None, text: "Новый куплет".into() },
            ],
        };
        let aligned = align_existing_lyrics_words(&plain, &words, 10.0);
        assert!(aligned.synced);
        assert!((aligned.lines[0].time_secs.unwrap() - 1.0).abs() < 0.05);
        assert!((aligned.lines[1].time_secs.unwrap() - 5.0).abs() < 0.05);
    }
}
