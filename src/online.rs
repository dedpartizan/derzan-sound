use std::collections::{HashMap, HashSet};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{ErrorKind, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};

use crate::metadata;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MIN_VALID_AUDIO_BYTES: u64 = 2048;
const MAX_HTML_BYTES: u64 = 8 * 1024 * 1024;
const MAX_JSON_BYTES: u64 = 4 * 1024 * 1024;
const MAX_STDIO_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DEEZER_TRACKS: usize = 500;

static TEMP_NONCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum OnlineSource {
    YouTube,
    SoundCloud,
    Mp3Catalog,
}

impl OnlineSource {
    pub const ALL: [OnlineSource; 3] = [
        OnlineSource::Mp3Catalog,
        OnlineSource::YouTube,
        OnlineSource::SoundCloud,
    ];

    pub fn short_tag(self) -> &'static str {
        match self {
            OnlineSource::Mp3Catalog => "MP3",
            OnlineSource::YouTube => "YT",
            OnlineSource::SoundCloud => "SC",
        }
    }
}

#[derive(Clone)]
pub struct OnlineTrack {
    pub uid: String,
    pub source: OnlineSource,
    pub title: String,
    pub artist: String,
    pub full_title: String,
    pub duration_secs: f32,
    pub cover_url: String,
    pub page_url: String,
    pub preview_url: Option<String>,
    pub local_preview: Option<PathBuf>,
    pub preview_loading: bool,
    pub downloading: bool,
    pub downloaded: bool,
    pub error: Option<String>,
}

pub enum OnlineEvent {
    SearchResults {
        search_id: u64,
        source: OnlineSource,
        tracks: Result<Vec<OnlineTrack>, String>,
    },
    CoverLoaded {
        search_id: u64,
        uid: String,
        bgra: Option<(u32, u32, Vec<u8>)>,
    },
    PreviewReady {
        req_id: u64,
        uid: String,
        path: Result<PathBuf, String>,
        auto_play: bool,
    },
    Downloaded {
        uid: String,
        result: Result<PathBuf, String>,
    },
    LyricsResults {
        search_id: u64,
        items: Result<Vec<crate::lyrics::LyricsCandidate>, String>,
    },
    ImportListReady {
        import_id: u64,
        result: Result<ImportPlaylist, String>,
    },
    ImportTrackUpdate {
        batch_id: u64,
        idx: usize,
        status: ImportItemStatus,
        error: Option<String>,
        saved_path: Option<PathBuf>,
    },
    ImportBatchFinished {
        batch_id: u64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImportPlatform {
    AppleMusic,
    Spotify,
    YouTubeMusic,
    Deezer,
    Tidal,
    Bandcamp,
    AmazonMusic,
    SoundCloud,
    YandexMusic,
}

impl ImportPlatform {
    pub fn label(self) -> &'static str {
        match self {
            ImportPlatform::AppleMusic => "APPLE MUSIC",
            ImportPlatform::Spotify => "SPOTIFY",
            ImportPlatform::YouTubeMusic => "YOUTUBE MUSIC",
            ImportPlatform::Deezer => "DEEZER",
            ImportPlatform::Tidal => "TIDAL",
            ImportPlatform::Bandcamp => "BANDCAMP",
            ImportPlatform::AmazonMusic => "AMAZON MUSIC",
            ImportPlatform::SoundCloud => "SOUNDCLOUD",
            ImportPlatform::YandexMusic => {
                if crate::ui::is_en_global() {
                    "YANDEX MUSIC"
                } else {
                    "ЯНДЕКС МУЗЫКА"
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImportItemStatus {
    Pending,
    Downloading,
    Done,
    AlreadyExists,
    Failed,
}

#[derive(Clone)]
pub struct ImportTrack {
    pub idx: usize,
    pub title: String,
    pub full_title: String,
    pub file_stem: String,
    pub duration_secs: f32,
    pub download_url: String,
    pub fallback_search: String,
    pub status: ImportItemStatus,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct ImportPlaylist {
    pub platform: ImportPlatform,
    pub name: String,
    pub tracks: Vec<ImportTrack>,
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn create(prefix: &str) -> Result<Self, String> {
        let pid = std::process::id();
        let nonce = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("derzan_{prefix}_{pid}_{nonce}"));
        std::fs::create_dir_all(&dir).map_err(|e| format!("temp dir error: {e}"))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn is_hwnd_alive(hwnd_raw: usize) -> bool {
    if hwnd_raw == 0 {
        return true;
    }
    unsafe { IsWindow(hwnd_raw as HWND) != 0 }
}

fn send_and_wake(tx: &Sender<OnlineEvent>, ev: OnlineEvent, hwnd_raw: usize, msg_id: u32) -> bool {
    if tx.send(ev).is_ok() {
        if hwnd_raw != 0 && is_hwnd_alive(hwnd_raw) {
            unsafe {
                PostMessageW(hwnd_raw as HWND, msg_id, 0, 0);
            }
        }
        true
    } else {
        false
    }
}

fn clean_duration(v: f64) -> f32 {
    if v.is_finite() && v >= 0.0 && v < 86_400.0 * 7.0 {
        v as f32
    } else {
        0.0
    }
}

fn clean_duration_f32(v: f32) -> f32 {
    if v.is_finite() && v >= 0.0 && v < 86_400.0 * 7.0 {
        v
    } else {
        0.0
    }
}

fn stable_hash_hex(s: &str) -> String {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn strip_yt_topic(artist: &str) -> String {
    let trimmed = artist.trim();
    if let Some(stripped) = trimmed.strip_suffix(" - Topic") {
        stripped.trim().to_string()
    } else if let Some(stripped) = trimmed.strip_suffix(" – Topic") {
        stripped.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn title_contains_artist(title: &str, artist: &str) -> bool {
    let a = artist.trim();
    if a.is_empty() {
        return true;
    }
    let t_low = title.to_lowercase();
    let a_low = a.to_lowercase();
    if let Some(pos) = t_low.find(&a_low) {
        let before_ok = t_low[..pos]
            .chars()
            .next_back()
            .map(|c| !c.is_alphanumeric())
            .unwrap_or(true);
        let after_idx = pos + a_low.len();
        let after_ok = t_low[after_idx..]
            .chars()
            .next()
            .map(|c| !c.is_alphanumeric())
            .unwrap_or(true);
        return before_ok && after_ok;
    }
    false
}

fn compose_full_title(title: &str, artist: &str) -> String {
    let t = title.trim();
    let a = artist.trim();
    if a.is_empty() || title_contains_artist(t, a) {
        t.to_string()
    } else {
        format!("{a} — {t}")
    }
}

fn clean_search_query_part(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\r' || c == '\n' || c == '\t' || c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn build_fallback_search(title: &str, artist: &str, platform: Option<ImportPlatform>) -> String {
    let t = clean_search_query_part(title);
    let a = clean_search_query_part(artist);
    if t.is_empty() && a.is_empty() {
        return String::new();
    }
    if platform == Some(ImportPlatform::SoundCloud) {
        let ft = compose_full_title(&t, &a);
        if ft.is_empty() {
            String::new()
        } else {
            format!("scsearch1:{ft}")
        }
    } else if a.is_empty() || title_contains_artist(&t, &a) {
        format!("ytsearch1:{t} audio")
    } else {
        format!("ytsearch1:{a} - {t} audio")
    }
}

fn is_unavailable_title(title: &str) -> bool {
    let low = title.trim().to_ascii_lowercase();
    low.is_empty()
        || low == "[deleted video]"
        || low == "[private video]"
        || low == "[unavailable video]"
        || low == "deleted video"
        || low == "private video"
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(semi) = after.find(';').filter(|&i| i <= 10) {
            let ent = &after[1..semi];
            let decoded = match ent {
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" | "#39" | "#x27" | "#X27" => Some('\''),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "nbsp" | "#160" | "#xA0" | "#xa0" => Some(' '),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &after[1..];
    }
    out.push_str(rest);
    out
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push_str(&format!("{:02X}", b));
            }
        }
    }
    out
}

fn is_windows_reserved_name(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or(stem).trim_end_matches(' ');
    let upper = base.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn is_invisible_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
            | '\u{00AD}'
    )
}

fn sanitize_filename_max(name: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if is_invisible_format_char(ch) {
            continue;
        }
        if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_matches('.');
    let truncated: String = trimmed.chars().take(max_chars.max(16)).collect();
    let final_trim = truncated.trim().trim_matches('.');
    if final_trim.is_empty() {
        return "track".to_string();
    }
    if is_windows_reserved_name(final_trim) {
        format!("_{final_trim}")
    } else {
        final_trim.to_string()
    }
}

#[cfg(test)]
fn sanitize_filename(name: &str) -> String {
    sanitize_filename_max(name, 100)
}

fn sanitize_filename_for_dir(name: &str, dir: &Path) -> String {
    // Оставляем запас под Windows MAX_PATH (260), расширение ".mp3" и временный суффикс.
    let dir_len = dir.to_string_lossy().chars().count();
    let budget = 240usize.saturating_sub(dir_len + 16).clamp(24, 100);
    sanitize_filename_max(name, budget)
}

fn is_valid_audio_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.len() > MIN_VALID_AUDIO_BYTES)
        .unwrap_or(false)
}

fn check_exists_in_library(library_dir: &Path, stem: &str) -> bool {
    let base_name = sanitize_filename_for_dir(stem, library_dir);
    is_valid_audio_file(&library_dir.join(format!("{base_name}.mp3")))
}

fn deduplicate_import_filenames(tracks: &mut [ImportTrack], library_dir: &Path) {
    let mut used: HashMap<String, usize> = HashMap::new();
    for tr in tracks.iter_mut() {
        let base = sanitize_filename_for_dir(&tr.full_title, library_dir);
        let key = base.to_lowercase();
        let count = used.entry(key).or_insert(0);
        *count += 1;
        let stem = if *count == 1 {
            base
        } else {
            let suffix = format!(" ({})", *count);
            let dir_len = library_dir.to_string_lossy().chars().count();
            let max_base = 240usize
                .saturating_sub(dir_len + 16 + suffix.len())
                .clamp(16, 100);
            let shortened = sanitize_filename_max(&tr.full_title, max_base);
            format!("{shortened}{suffix}")
        };
        tr.file_stem = stem;
        tr.status = if check_exists_in_library(library_dir, &tr.file_stem) {
            ImportItemStatus::AlreadyExists
        } else {
            ImportItemStatus::Pending
        };
    }
}

fn parse_http_url_host(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    let en = crate::ui::is_en_global();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(if en {
            "Invalid link format".to_string()
        } else {
            "Некорректный формат ссылки".to_string()
        });
    }
    let after_scheme = if let Some(rest) = trimmed.strip_prefix("https://") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        rest
    } else {
        return Err(if en {
            "Link must start with https:// or http://".to_string()
        } else {
            "Ссылка должна начинаться с https:// или http://".to_string()
        });
    };
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let host_low = host.trim_end_matches('.').to_ascii_lowercase();
    if host_low.is_empty() || !host_low.contains('.') {
        return Err(if en {
            "Invalid domain in link".to_string()
        } else {
            "Некорректный домен в ссылке".to_string()
        });
    }
    Ok(host_low)
}

fn host_matches(host: &str, domain: &str) -> bool {
    host == domain
        || (host.len() > domain.len()
            && host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

fn is_safe_ytdlp_target(target: &str) -> bool {
    let t = target.trim();
    if t.is_empty() || t.starts_with('-') || t.chars().any(|c| c.is_control()) {
        return false;
    }
    if t.starts_with("https://") || t.starts_with("http://") {
        return !t.chars().any(|c| c.is_whitespace());
    }
    t.starts_with("ytsearch1:")
        || t.starts_with("scsearch1:")
        || t.starts_with("scsearch3:")
        || t.starts_with("ytsearch6:")
        || t.starts_with("scsearch6:")
        || t.starts_with("ytsearch8:")
        || t.starts_with("scsearch8:")
}

fn normalize_ytdlp_entry_url(raw: &str, platform_is_yt: bool) -> String {
    let t = raw.trim();
    if t.is_empty() || t.starts_with('-') || t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return String::new();
    }
    if t.starts_with("https://") || t.starts_with("http://") {
        return t.to_string();
    }
    // yt-dlp --flat-playlist для YouTube часто возвращает голый 11-символьный video id
    if platform_is_yt
        && t.len() == 11
        && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return format!("https://www.youtube.com/watch?v={t}");
    }
    String::new()
}

struct YtdlpOutput {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

enum YtdlpRunError {
    NotFound(String),
    Cancelled,
    TimedOut(String),
    Failed(String),
}

impl YtdlpRunError {
    fn into_string(self) -> String {
        match self {
            YtdlpRunError::NotFound(s)
            | YtdlpRunError::TimedOut(s)
            | YtdlpRunError::Failed(s) => s,
            YtdlpRunError::Cancelled => {
                if crate::ui::is_en_global() {
                    "Cancelled".to_string()
                } else {
                    "Отменено".to_string()
                }
            }
        }
    }
}

fn read_capped<R: Read>(mut reader: R, limit: u64) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = reader.by_ref().take(limit).read_to_end(&mut buf);
    // Дочитываем остаток в /dev/null, чтобы дочерний процесс не завис на записи в pipe
    let mut sink = [0u8; 4096];
    while let Ok(n) = reader.read(&mut sink) {
        if n == 0 {
            break;
        }
    }
    buf
}

fn run_ytdlp_with_timeout(
    args: &[&str],
    timeout: Duration,
    cancel: Option<&AtomicBool>,
    cancel_fn: Option<&dyn Fn() -> bool>,
    hwnd_raw: usize,
) -> Result<YtdlpOutput, YtdlpRunError> {
    let en = crate::ui::is_en_global();
    if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
        || cancel_fn.map(|f| f()).unwrap_or(false)
        || !is_hwnd_alive(hwnd_raw)
    {
        return Err(YtdlpRunError::Cancelled);
    }

    let mut cmd = Command::new("yt-dlp");
    cmd.args(["--socket-timeout", "15", "--retries", "2"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            YtdlpRunError::NotFound(if en {
                "yt-dlp not found in PATH".to_string()
            } else {
                "yt-dlp не найден в системе (PATH)".to_string()
            })
        } else {
            YtdlpRunError::Failed(if en {
                format!("Failed to start yt-dlp: {e}")
            } else {
                format!("Не удалось запустить yt-dlp: {e}")
            })
        }
    })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let out_handle = thread::spawn(move || {
        stdout_pipe
            .map(|p| read_capped(p, MAX_STDIO_BYTES))
            .unwrap_or_default()
    });
    let err_handle = thread::spawn(move || {
        stderr_pipe
            .map(|p| read_capped(p, MAX_STDIO_BYTES))
            .unwrap_or_default()
    });

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                let cancelled = cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
                    || cancel_fn.map(|f| f()).unwrap_or(false)
                    || !is_hwnd_alive(hwnd_raw);
                if cancelled {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(YtdlpRunError::Cancelled);
                }
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(YtdlpRunError::TimedOut(if en {
                        "yt-dlp timed out".to_string()
                    } else {
                        "Таймаут ожидания yt-dlp".to_string()
                    }));
                }
                thread::sleep(Duration::from_millis(60));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(YtdlpRunError::Failed(format!("yt-dlp wait error: {e}")));
            }
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok(YtdlpOutput {
        success: status.success(),
        stdout,
        stderr,
    })
}

fn extract_ytdlp_error(stderr: &[u8], fallback: &str) -> String {
    let text = String::from_utf8_lossy(stderr);
    if let Some(err_line) = text
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("ERROR:") || l.starts_with("error:"))
    {
        return err_line.to_string();
    }
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

fn read_http_string_capped(resp: ureq::Response, max_bytes: u64) -> Result<String, String> {
    let en = crate::ui::is_en_global();
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(max_bytes)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            if en {
                format!("Response read error: {e}")
            } else {
                format!("Ошибка чтения ответа: {e}")
            }
        })?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_http_json_capped(resp: ureq::Response, max_bytes: u64) -> Result<serde_json::Value, String> {
    let en = crate::ui::is_en_global();
    let s = read_http_string_capped(resp, max_bytes)?;
    serde_json::from_str(&s).map_err(|e| {
        if en {
            format!("JSON error: {e}")
        } else {
            format!("Ошибка JSON: {e}")
        }
    })
}

fn atomic_move_audio(src: &Path, dst: &Path) -> Result<PathBuf, String> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
    }
    if std::fs::rename(src, dst).is_ok() {
        return Ok(dst.to_path_buf());
    }
    // Cross-device fallback (например, %TEMP% на C: и медиатека на E:)
    let nonce = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_name = format!(
        ".{}.{}.{}.tmp",
        dst.file_name().and_then(|s| s.to_str()).unwrap_or("audio"),
        pid,
        nonce
    );
    let tmp_dst = dst.with_file_name(tmp_name);
    {
        let mut src_f = std::fs::File::open(src).map_err(|e| format!("open temp audio: {e}"))?;
        let mut dst_f = std::fs::File::create(&tmp_dst).map_err(|e| format!("create target audio: {e}"))?;
        if let Err(e) = std::io::copy(&mut src_f, &mut dst_f) {
            let _ = std::fs::remove_file(&tmp_dst);
            return Err(format!("copy audio: {e}"));
        }
        let _ = dst_f.sync_all();
    }
    if dst.exists() {
        let _ = std::fs::remove_file(dst);
    }
    if let Err(e) = std::fs::rename(&tmp_dst, dst) {
        let _ = std::fs::remove_file(&tmp_dst);
        return Err(format!("rename audio: {e}"));
    }
    let _ = std::fs::remove_file(src);
    Ok(dst.to_path_buf())
}

fn prune_preview_cache(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let max_age = Duration::from_secs(3 * 24 * 3600);
    let mut entries: Vec<(PathBuf, SystemTime)> = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if now.duration_since(mtime).unwrap_or_default() > max_age {
            let _ = std::fs::remove_file(&p);
        } else {
            entries.push((p, mtime));
        }
    }
    if entries.len() > 40 {
        entries.sort_by_key(|(_, t)| *t);
        for (p, _) in entries.into_iter().take(20) {
            let _ = std::fs::remove_file(p);
        }
    }
}

pub fn spawn_search_all(
    query: String,
    search_id: u64,
    latest_search_id: Arc<AtomicU64>,
    tx: Sender<OnlineEvent>,
    hwnd_raw: usize,
    msg_id: u32,
) {
    {
        let q = query.clone();
        let tx_l = tx.clone();
        let latest = latest_search_id.clone();
        thread::spawn(move || {
            if latest.load(Ordering::Relaxed) != search_id || !is_hwnd_alive(hwnd_raw) {
                return;
            }
            let items = crate::lyrics::search_lyrics_candidates(&q);
            if latest.load(Ordering::Relaxed) != search_id {
                return;
            }
            send_and_wake(
                &tx_l,
                OnlineEvent::LyricsResults { search_id, items },
                hwnd_raw,
                msg_id,
            );
        });
    }
    for source in OnlineSource::ALL {
        let q = query.clone();
        let tx_c = tx.clone();
        let latest = latest_search_id.clone();
        thread::spawn(move || {
            if latest.load(Ordering::Relaxed) != search_id || !is_hwnd_alive(hwnd_raw) {
                return;
            }
            let res = match source {
                OnlineSource::Mp3Catalog => search_deezer(&q),
                OnlineSource::YouTube => {
                    search_yt_dlp(&q, OnlineSource::YouTube, search_id, &latest, hwnd_raw)
                }
                OnlineSource::SoundCloud => {
                    search_yt_dlp(&q, OnlineSource::SoundCloud, search_id, &latest, hwnd_raw)
                }
            };
            if latest.load(Ordering::Relaxed) != search_id {
                return;
            }
            let covers: Vec<(String, String)> = match &res {
                Ok(list) => list
                    .iter()
                    .filter(|t| !t.cover_url.is_empty())
                    .map(|t| (t.uid.clone(), t.cover_url.clone()))
                    .collect(),
                Err(_) => Vec::new(),
            };
            // Сначала отдаём список треков в UI, чтобы карточки появились мгновенно
            if !send_and_wake(
                &tx_c,
                OnlineEvent::SearchResults {
                    search_id,
                    source,
                    tracks: res,
                },
                hwnd_raw,
                msg_id,
            ) {
                return;
            }
            // Затем в том же потоке последовательно подгружаем обложки (без взрыва числа потоков)
            for (uid, url) in covers {
                if latest.load(Ordering::Relaxed) != search_id || !is_hwnd_alive(hwnd_raw) {
                    break;
                }
                let bgra = fetch_cover_bgra(&url);
                if latest.load(Ordering::Relaxed) != search_id {
                    break;
                }
                if !send_and_wake(
                    &tx_c,
                    OnlineEvent::CoverLoaded {
                        search_id,
                        uid,
                        bgra,
                    },
                    hwnd_raw,
                    msg_id,
                ) {
                    break;
                }
            }
        });
    }
}

fn search_deezer(query: &str) -> Result<Vec<OnlineTrack>, String> {
    let en = crate::ui::is_en_global();
    let url = format!("https://api.deezer.com/search?q={}&limit=10", urlencode(query));
    let resp = ureq::get(&url)
        .timeout(Duration::from_secs(8))
        .call()
        .map_err(|e| {
            if en {
                format!("Network error: {e}")
            } else {
                format!("Ошибка сети: {e}")
            }
        })?;
    let val = read_http_json_capped(resp, MAX_JSON_BYTES)?;
    let arr = val
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or_else(|| {
            if en {
                "Empty response from Deezer".to_string()
            } else {
                "Пустой ответ Deezer".to_string()
            }
        })?;
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(if en { "Untitled" } else { "Без названия" })
            .to_string();
        let artist = item
            .get("artist")
            .and_then(|a| a.get("name"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let id = item
            .get("id")
            .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(|s| s.to_string())))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| stable_hash_hex(&format!("dz:{artist}:{title}:{idx}")));
        let dur = item
            .get("duration")
            .and_then(|v| v.as_f64())
            .map(clean_duration)
            .unwrap_or(0.0);
        let cover_url = item
            .get("album")
            .and_then(|a| a.get("cover_medium").or_else(|| a.get("cover")))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let preview_url = item
            .get("preview")
            .and_then(|v| v.as_str())
            .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
            .map(|s| s.to_string());
        let full_title = compose_full_title(&title, &artist);
        let search_dl = build_fallback_search(&title, &artist, None);
        out.push(OnlineTrack {
            uid: format!("dz_{id}"),
            source: OnlineSource::Mp3Catalog,
            title,
            artist,
            full_title,
            duration_secs: dur,
            cover_url,
            page_url: search_dl,
            preview_url,
            local_preview: None,
            preview_loading: false,
            downloading: false,
            downloaded: false,
            error: None,
        });
    }
    Ok(out)
}

fn search_yt_dlp(
    query: &str,
    source: OnlineSource,
    search_id: u64,
    latest_search_id: &AtomicU64,
    hwnd_raw: usize,
) -> Result<Vec<OnlineTrack>, String> {
    let en = crate::ui::is_en_global();
    let cleaned_q = clean_search_query_part(query);
    if cleaned_q.is_empty() {
        return Ok(Vec::new());
    }
    let prefix = match source {
        OnlineSource::YouTube => format!("ytsearch8:{cleaned_q}"),
        OnlineSource::SoundCloud => format!("scsearch8:{cleaned_q}"),
        OnlineSource::Mp3Catalog => return Ok(Vec::new()),
    };
    let cancel_check = || latest_search_id.load(Ordering::Relaxed) != search_id;
    let output = run_ytdlp_with_timeout(
        &["--dump-json", "--flat-playlist", "--no-warnings", "--", &prefix],
        Duration::from_secs(25),
        None,
        Some(&cancel_check),
        hwnd_raw,
    )
    .map_err(|e| e.into_string())?;

    if !output.success && output.stdout.is_empty() {
        return Err(extract_ytdlp_error(
            &output.stderr,
            if en {
                "yt-dlp search error"
            } else {
                "Ошибка поиска yt-dlp"
            },
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut out = Vec::new();
    let is_yt = source == OnlineSource::YouTube;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let raw_id = v
            .get("id")
            .and_then(|x| {
                x.as_str()
                    .map(|s| s.trim().to_string())
                    .or_else(|| x.as_u64().map(|n| n.to_string()))
            })
            .filter(|s| !s.is_empty());
        let title = v
            .get("title")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if is_unavailable_title(&title) {
            continue;
        }
        let raw_artist = v
            .get("uploader")
            .or_else(|| v.get("channel"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let artist = if is_yt {
            strip_yt_topic(raw_artist)
        } else {
            raw_artist.trim().to_string()
        };
        let dur = v
            .get("duration")
            .and_then(|x| x.as_f64())
            .map(clean_duration)
            .unwrap_or(0.0);
        let raw_url = v
            .get("webpage_url")
            .or_else(|| v.get("url"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let mut page_url = normalize_ytdlp_entry_url(raw_url, is_yt);
        if page_url.is_empty() && is_yt {
            if let Some(ref yt_id) = raw_id {
                page_url = normalize_ytdlp_entry_url(yt_id, true);
            }
        }
        if page_url.is_empty() {
            continue;
        }
        let mut cover_url = v
            .get("thumbnail")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if cover_url.is_empty() {
            if let Some(arr) = v.get("thumbnails").and_then(|x| x.as_array()) {
                if let Some(last) = arr.last() {
                    if let Some(u) = last.get("url").and_then(|x| x.as_str()) {
                        cover_url = u.to_string();
                    }
                }
            }
        }
        if cover_url.is_empty() && is_yt {
            if let Some(ref yt_id) = raw_id {
                if yt_id.len() == 11
                    && yt_id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    cover_url = format!("https://i.ytimg.com/vi/{yt_id}/hqdefault.jpg");
                }
            }
        }
        let uid_part = raw_id.unwrap_or_else(|| stable_hash_hex(&format!("{page_url}:{title}")));
        let full_title = compose_full_title(&title, &artist);
        out.push(OnlineTrack {
            uid: format!("{}_{}", source.short_tag(), uid_part),
            source,
            title,
            artist,
            full_title,
            duration_secs: dur,
            cover_url,
            page_url,
            preview_url: None,
            local_preview: None,
            preview_loading: false,
            downloading: false,
            downloaded: false,
            error: None,
        });
    }
    Ok(out)
}

fn fetch_cover_bgra(url: &str) -> Option<(u32, u32, Vec<u8>)> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let resp = ureq::get(url)
        .timeout(Duration::from_secs(7))
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(2 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    metadata::decode_cover_bgra(&bytes, 128)
}

pub fn spawn_prepare_preview(
    track: OnlineTrack,
    req_id: u64,
    latest_req_id: Arc<AtomicU64>,
    tx: Sender<OnlineEvent>,
    hwnd_raw: usize,
    msg_id: u32,
) {
    thread::spawn(move || {
        if latest_req_id.load(Ordering::Relaxed) != req_id || !is_hwnd_alive(hwnd_raw) {
            return;
        }
        let res = prepare_preview_sync(&track, req_id, &latest_req_id, hwnd_raw);
        if latest_req_id.load(Ordering::Relaxed) != req_id {
            return;
        }
        send_and_wake(
            &tx,
            OnlineEvent::PreviewReady {
                req_id,
                uid: track.uid,
                path: res,
                auto_play: true,
            },
            hwnd_raw,
            msg_id,
        );
    });
}

fn strip_broken_empty_id3v2(bytes: &[u8]) -> &[u8] {
    if bytes.len() >= 14 && &bytes[0..3] == b"ID3" {
        let size = (((bytes[6] & 0x7F) as usize) << 21)
            | (((bytes[7] & 0x7F) as usize) << 14)
            | (((bytes[8] & 0x7F) as usize) << 7)
            | ((bytes[9] & 0x7F) as usize);
        if size == 0 {
            return &bytes[10..];
        }
    }
    bytes
}

fn repair_cached_preview_if_needed(path: &Path) {
    let Ok(mut f) = std::fs::File::open(path) else {
        return;
    };
    let mut hdr = [0u8; 10];
    if f.read_exact(&mut hdr).is_err() {
        return;
    }
    if &hdr[0..3] != b"ID3" {
        return;
    }
    let size = (((hdr[6] & 0x7F) as usize) << 21)
        | (((hdr[7] & 0x7F) as usize) << 14)
        | (((hdr[8] & 0x7F) as usize) << 7)
        | ((hdr[9] & 0x7F) as usize);
    if size != 0 {
        return;
    }
    drop(f);
    if let Ok(all) = std::fs::read(path) {
        let fixed = strip_broken_empty_id3v2(&all);
        if fixed.len() < all.len() && (fixed.len() as u64) > MIN_VALID_AUDIO_BYTES {
            let nonce = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
            let tmp = path.with_extension(format!("fix{nonce}.tmp"));
            if std::fs::write(&tmp, fixed).is_ok() {
                if atomic_move_audio(&tmp, path).is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }
}

fn clean_catalog_preview_query(raw: &str) -> String {
    let mut s = raw.to_string();
    for tag in [
        "(Official Video)",
        "(Official Music Video)",
        "(Official Lyric Video)",
        "(Official Audio)",
        "(Lyric Video)",
        "(Audio)",
        "(Music Video)",
        "[Official Video]",
        "[Official Audio]",
        "[Official Music Video]",
        "[Lyric Video]",
        "(HD)",
        "(HQ)",
        "(4K)",
    ] {
        let low_s = s.to_ascii_lowercase();
        let low_t = tag.to_ascii_lowercase();
        if let Some(pos) = low_s.find(&low_t) {
            s.replace_range(pos..pos + tag.len(), " ");
        }
    }
    clean_search_query_part(&s)
}

fn is_remix_or_variant_title(title: &str) -> bool {
    let low = title.to_ascii_lowercase();
    [
        "slowed",
        "reverb",
        "remix",
        "nightcore",
        "mashup",
        "sped up",
        "speed up",
        "bass boost",
        "cover",
        "karaoke",
        "instrumental",
        "type beat",
        "bootleg",
        "8d audio",
        "live at",
        "(live)",
        "[live]",
    ]
    .iter()
    .any(|kw| low.contains(kw))
}

fn fetch_direct_preview_to_file(
    p_url: &str,
    dir: &Path,
    safe: &str,
    ext: &str,
) -> Option<PathBuf> {
    if !(p_url.starts_with("https://") || p_url.starts_with("http://")) {
        return None;
    }
    let resp = ureq::get(p_url)
        .timeout(Duration::from_secs(10))
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(8 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let slice = if ext == "mp3" {
        strip_broken_empty_id3v2(&bytes)
    } else {
        bytes.as_slice()
    };
    if (slice.len() as u64) <= MIN_VALID_AUDIO_BYTES {
        return None;
    }
    let dst = dir.join(format!("{safe}.{ext}"));
    let nonce = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp_file = dir.join(format!(".{safe}.{nonce}.tmp"));
    if std::fs::write(&tmp_file, slice).is_ok() {
        if let Ok(final_p) = atomic_move_audio(&tmp_file, &dst) {
            return Some(final_p);
        }
        let _ = std::fs::remove_file(&tmp_file);
    }
    None
}

fn catalog_match_acceptable(query: &str, cand_title: &str, cand_artist: &str) -> bool {
    let q_low = query.to_ascii_lowercase();
    let cand_low = format!("{cand_artist} {cand_title}").to_ascii_lowercase();
    let q_words: Vec<&str> = q_low
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .collect();
    if q_words.is_empty() {
        return true;
    }
    let matched = q_words.iter().filter(|w| cand_low.contains(**w)).count();
    let needed = if q_words.len() >= 3 { 2 } else { 1 };
    matched >= needed
}

fn fetch_catalog_preview_to_file(query: &str, dir: &Path, safe: &str) -> Option<PathBuf> {
    let q = clean_catalog_preview_query(query);
    if q.is_empty() {
        return None;
    }
    // 1) Deezer public search -> мгновенное 30-сек MP3 превью
    let dz_url = format!("https://api.deezer.com/search?q={}&limit=3", urlencode(&q));
    if let Ok(resp) = ureq::get(&dz_url).timeout(Duration::from_secs(7)).call() {
        if let Ok(val) = read_http_json_capped(resp, MAX_JSON_BYTES) {
            if let Some(arr) = val.get("data").and_then(|d| d.as_array()) {
                for item in arr {
                    let t = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
                    let a = item
                        .get("artist")
                        .and_then(|x| x.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if !catalog_match_acceptable(&q, t, a) {
                        continue;
                    }
                    if let Some(p_url) = item.get("preview").and_then(|v| v.as_str()) {
                        if let Some(p) = fetch_direct_preview_to_file(p_url, dir, safe, "mp3") {
                            return Some(p);
                        }
                    }
                }
            }
        }
    }
    // 2) iTunes Search API -> мгновенное 30-сек M4A/AAC превью
    let it_url = format!(
        "https://itunes.apple.com/search?term={}&media=music&entity=song&limit=3",
        urlencode(&q)
    );
    if let Ok(resp) = ureq::get(&it_url).timeout(Duration::from_secs(7)).call() {
        if let Ok(val) = read_http_json_capped(resp, MAX_JSON_BYTES) {
            if let Some(arr) = val.get("results").and_then(|d| d.as_array()) {
                for item in arr {
                    let t = item.get("trackName").and_then(|v| v.as_str()).unwrap_or("");
                    let a = item.get("artistName").and_then(|v| v.as_str()).unwrap_or("");
                    if !catalog_match_acceptable(&q, t, a) {
                        continue;
                    }
                    if let Some(p_url) = item.get("previewUrl").and_then(|v| v.as_str()) {
                        if let Some(p) = fetch_direct_preview_to_file(p_url, dir, safe, "m4a") {
                            return Some(p);
                        }
                    }
                }
            }
        }
    }
    None
}

fn run_ytdlp_preview_clip(
    target: &str,
    mp3_path: &Path,
    timeout_secs: u64,
    allow_full_fallback: bool,
    cancel_check: &dyn Fn() -> bool,
    hwnd_raw: usize,
) -> Result<PathBuf, String> {
    let en = crate::ui::is_en_global();
    if !is_safe_ytdlp_target(target) {
        return Err(if en {
            "Invalid track URL for preview".to_string()
        } else {
            "Некорректная ссылка для превью".to_string()
        });
    }
    let tmp_dir = TempDirGuard::create("prev")?;
    let tpl = tmp_dir.path().join("preview.%(ext)s");
    let tpl_str = tpl.to_string_lossy().into_owned();

    let output = run_ytdlp_with_timeout(
        &[
            "-x",
            "--audio-format",
            "mp3",
            "--audio-quality",
            "5",
            "--no-playlist",
            "--no-warnings",
            "--match-filter",
            "!is_live",
            "--max-filesize",
            "25M",
            "--download-sections",
            "*0:00-0:35",
            "-o",
            &tpl_str,
            "--",
            target,
        ],
        Duration::from_secs(timeout_secs),
        None,
        Some(cancel_check),
        hwnd_raw,
    )
    .map_err(|e| e.into_string())?;

    let produced = tmp_dir.path().join("preview.mp3");
    if output.success && is_valid_audio_file(&produced) {
        return atomic_move_audio(&produced, mp3_path);
    }

    if allow_full_fallback && !cancel_check() && !is_valid_audio_file(&produced) {
        let output2 = run_ytdlp_with_timeout(
            &[
                "-x",
                "--audio-format",
                "mp3",
                "--audio-quality",
                "5",
                "--no-playlist",
                "--no-warnings",
                "--match-filter",
                "!is_live",
                "--max-filesize",
                "25M",
                "-o",
                &tpl_str,
                "--",
                target,
            ],
            Duration::from_secs(timeout_secs + 10),
            None,
            Some(cancel_check),
            hwnd_raw,
        )
        .map_err(|e| e.into_string())?;
        if output2.success && is_valid_audio_file(&produced) {
            return atomic_move_audio(&produced, mp3_path);
        }
        return Err(extract_ytdlp_error(
            &output2.stderr,
            if en {
                "Failed to prepare preview"
            } else {
                "Не удалось подготовить превью"
            },
        ));
    }

    Err(extract_ytdlp_error(
        &output.stderr,
        if en {
            "Failed to prepare preview"
        } else {
            "Не удалось подготовить превью"
        },
    ))
}

fn prepare_preview_sync(
    track: &OnlineTrack,
    req_id: u64,
    latest_req_id: &AtomicU64,
    hwnd_raw: usize,
) -> Result<PathBuf, String> {
    let en = crate::ui::is_en_global();
    let dir = std::env::temp_dir().join("derzan_previews");
    std::fs::create_dir_all(&dir).map_err(|e| {
        if en {
            format!("Preview folder error: {e}")
        } else {
            format!("Ошибка папки превью: {e}")
        }
    })?;
    prune_preview_cache(&dir);

    let safe = sanitize_filename_for_dir(&track.uid, &dir);
    let mp3_path = dir.join(format!("{safe}.mp3"));
    if is_valid_audio_file(&mp3_path) {
        repair_cached_preview_if_needed(&mp3_path);
        if is_valid_audio_file(&mp3_path) {
            return Ok(mp3_path);
        }
    }
    let m4a_path = dir.join(format!("{safe}.m4a"));
    if is_valid_audio_file(&m4a_path) {
        return Ok(m4a_path);
    }

    let cancel_check = || latest_req_id.load(Ordering::Relaxed) != req_id;

    // 1) Прямой Deezer preview URL (мгновенно, вырезаем пустой ID3v2 заголовок для symphonia)
    if let Some(ref p_url) = track.preview_url {
        if let Some(p) = fetch_direct_preview_to_file(p_url, &dir, &safe, "mp3") {
            return Ok(p);
        }
    }

    if cancel_check() {
        return Err(if en { "Cancelled".to_string() } else { "Отменено".to_string() });
    }

    // 2) Для MP3-Каталога если токен превью протух — пробуем свежий поиск превью в каталоге (Deezer/iTunes)
    if track.source == OnlineSource::Mp3Catalog {
        if let Some(p) = fetch_catalog_preview_to_file(&track.full_title, &dir, &safe) {
            return Ok(p);
        }
    }

    // 3) Для обычных YouTube-треков (не ремиксов/slowed) сначала мгновенно пробуем точное совпадение
    //    в каталоге Deezer/iTunes (~0.3с), чтобы превью играло сразу без ожидания yt-dlp и капчи YouTube.
    let is_yt = track.source == OnlineSource::YouTube
        || track.page_url.contains("youtube.com")
        || track.page_url.contains("youtu.be")
        || track.page_url.starts_with("ytsearch");
    let is_variant = is_remix_or_variant_title(&track.full_title);
    if is_yt && !is_variant {
        if let Some(p) = fetch_catalog_preview_to_file(&track.full_title, &dir, &safe) {
            return Ok(p);
        }
        if cancel_check() {
            return Err(if en { "Cancelled".to_string() } else { "Отменено".to_string() });
        }
    }

    // 4) Основной путь через yt-dlp (для SoundCloud, ремиксов или если в каталоге нет точного матча)
    let primary_res = run_ytdlp_preview_clip(
        &track.page_url,
        &mp3_path,
        if is_yt { 18 } else { 35 },
        !is_yt,
        &cancel_check,
        hwnd_raw,
    );
    if primary_res.is_ok() || cancel_check() {
        return primary_res;
    }

    // 5) Запасной fallback через SoundCloud для YouTube/каталога
    let cleaned = clean_catalog_preview_query(&track.full_title);
    if !cleaned.is_empty() && track.source != OnlineSource::SoundCloud {
        let sc_target = format!("scsearch1:{cleaned}");
        if let Ok(p) =
            run_ytdlp_preview_clip(&sc_target, &mp3_path, 30, true, &cancel_check, hwnd_raw)
        {
            return Ok(p);
        }
    }

    // Последний шанс для ремиксов/SoundCloud — каталог Deezer/iTunes
    if !cancel_check() && (!is_yt || is_variant) {
        if let Some(p) = fetch_catalog_preview_to_file(&track.full_title, &dir, &safe) {
            return Ok(p);
        }
    }

    primary_res
}

pub fn spawn_download_track(
    track: OnlineTrack,
    library_dir: PathBuf,
    attached_lrc: Option<String>,
    tx: Sender<OnlineEvent>,
    hwnd_raw: usize,
    msg_id: u32,
) {
    thread::spawn(move || {
        let res = download_track_sync(&track, &library_dir, hwnd_raw);
        if let (Ok(ref mp3_path), Some(ref lrc_raw)) = (&res, &attached_lrc) {
            let _ = crate::lyrics::save_lyrics_lrc(mp3_path, lrc_raw);
        }
        send_and_wake(
            &tx,
            OnlineEvent::Downloaded {
                uid: track.uid,
                result: res,
            },
            hwnd_raw,
            msg_id,
        );
    });
}

fn download_with_ytdlp_target(
    target: &str,
    base_name: &str,
    library_dir: &Path,
    cancel: Option<&AtomicBool>,
    hwnd_raw: usize,
) -> Result<PathBuf, YtdlpRunError> {
    let en = crate::ui::is_en_global();
    if !is_safe_ytdlp_target(target) {
        return Err(YtdlpRunError::Failed(if en {
            "Invalid download target".to_string()
        } else {
            "Некорректная цель для скачивания".to_string()
        }));
    }
    std::fs::create_dir_all(library_dir).map_err(|e| {
        YtdlpRunError::Failed(if en {
            format!("Cannot create library folder: {e}")
        } else {
            format!("Не удалось создать папку медиатеки: {e}")
        })
    })?;

    let safe_stem = sanitize_filename_for_dir(base_name, library_dir);
    let out_mp3 = library_dir.join(format!("{safe_stem}.mp3"));

    // Скачиваем в изолированную временную папку с фиксированным шаблоном audio.%(ext)s:
    // это полностью защищает от знака '%' в названии трека и не мусорит .part/.webm в медиатеке.
    let tmp_dir = TempDirGuard::create("dl").map_err(YtdlpRunError::Failed)?;
    let tpl = tmp_dir.path().join("audio.%(ext)s");
    let tpl_str = tpl.to_string_lossy().into_owned();

    let output = run_ytdlp_with_timeout(
        &[
            "-x",
            "--audio-format",
            "mp3",
            "--audio-quality",
            "0",
            "--embed-thumbnail",
            "--add-metadata",
            "--no-playlist",
            "--no-warnings",
            "--match-filter",
            "!is_live",
            "-o",
            &tpl_str,
            "--",
            target,
        ],
        Duration::from_secs(180),
        cancel,
        None,
        hwnd_raw,
    )?;

    let produced = tmp_dir.path().join("audio.mp3");
    if output.success && is_valid_audio_file(&produced) {
        atomic_move_audio(&produced, &out_mp3).map_err(YtdlpRunError::Failed)
    } else {
        Err(YtdlpRunError::Failed(extract_ytdlp_error(
            &output.stderr,
            if en {
                "Failed to download track"
            } else {
                "Не удалось скачать трек"
            },
        )))
    }
}

fn find_best_soundcloud_full_url(query: &str, hwnd_raw: usize) -> Option<String> {
    let cleaned = clean_catalog_preview_query(query);
    if cleaned.is_empty() {
        return None;
    }
    let target = format!("scsearch6:{cleaned}");
    let out = run_ytdlp_with_timeout(
        &["--dump-json", "--flat-playlist", "--no-warnings", "--", &target],
        Duration::from_secs(18),
        None,
        None,
        hwnd_raw,
    )
    .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut best_full: Option<String> = None;
    let mut first_any: Option<String> = None;
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        let dur = v.get("duration").and_then(|d| d.as_f64()).unwrap_or(0.0);
        let raw_url = v
            .get("webpage_url")
            .or_else(|| v.get("url"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let url = normalize_ytdlp_entry_url(raw_url, false);
        if url.is_empty() {
            continue;
        }
        if first_any.is_none() {
            first_any = Some(url.clone());
        }
        if dur > 45.0 {
            best_full = Some(url);
            break;
        }
    }
    best_full.or(first_any)
}

fn download_track_sync(
    track: &OnlineTrack,
    library_dir: &Path,
    hwnd_raw: usize,
) -> Result<PathBuf, String> {
    let primary =
        download_with_ytdlp_target(&track.page_url, &track.full_title, library_dir, None, hwnd_raw);
    if primary.is_ok() {
        return primary.map_err(|e| e.into_string());
    }
    let is_yt = track.page_url.starts_with("ytsearch")
        || track.page_url.contains("youtube.com")
        || track.page_url.contains("youtu.be");
    if is_yt {
        if let Some(sc_url) = find_best_soundcloud_full_url(&track.full_title, hwnd_raw) {
            if let Ok(path) =
                download_with_ytdlp_target(&sc_url, &track.full_title, library_dir, None, hwnd_raw)
            {
                return Ok(path);
            }
        }
    }
    primary.map_err(|e| e.into_string())
}

fn parse_spotify_kind_id(url: &str) -> Option<(&'static str, String)> {
    let path_only = url
        .split('?')
        .next()
        .unwrap_or(url)
        .split('#')
        .next()
        .unwrap_or(url);
    let low = path_only.to_ascii_lowercase();
    for kind in ["playlist", "album", "track"] {
        let pat = format!("/{kind}/");
        if let Some(pos) = low.find(&pat) {
            let rest = &path_only[pos + pat.len()..];
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            if !id.is_empty() {
                return Some((kind, id));
            }
        }
    }
    None
}

fn fetch_spotify_import(url: &str, library_dir: &Path) -> Result<ImportPlaylist, String> {
    let en = crate::ui::is_en_global();
    let mut resolved = url.to_string();
    if let Ok(host) = parse_http_url_host(url) {
        if host_matches(&host, "spotify.link") || host_matches(&host, "spoti.fi") {
            if let Ok(resp) = ureq::get(url)
                .set(
                    "User-Agent",
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
                )
                .timeout(Duration::from_secs(10))
                .call()
            {
                let final_url = resp.get_url().to_string();
                if let Ok(fh) = parse_http_url_host(&final_url) {
                    if host_matches(&fh, "spotify.com") {
                        resolved = final_url;
                    }
                }
            }
        }
    }

    let (kind, id) = parse_spotify_kind_id(&resolved).ok_or_else(|| {
        if en {
            "Invalid Spotify link (playlist, album, or track expected)".to_string()
        } else {
            "Неверная ссылка Spotify (нужен playlist, album или track)".to_string()
        }
    })?;
    let embed_url = format!("https://open.spotify.com/embed/{kind}/{id}");
    let resp = ureq::get(&embed_url)
        .set(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
        )
        .timeout(Duration::from_secs(15))
        .call()
        .map_err(|e| {
            if en {
                format!("Spotify load error: {e}")
            } else {
                format!("Ошибка загрузки Spotify: {e}")
            }
        })?;
    let html = read_http_string_capped(resp, MAX_HTML_BYTES)?;

    let v = extract_script_json_by_id(&html, "__NEXT_DATA__").ok_or_else(|| {
        if en {
            "Spotify returned no track data (playlist may be private)".to_string()
        } else {
            "Spotify не вернул данные треков (возможно приватный)".to_string()
        }
    })?;

    let entity = &v["props"]["pageProps"]["state"]["data"]["entity"];
    if entity.is_null() {
        return Err(if en {
            "Spotify playlist or track not found".to_string()
        } else {
            "Плейлист или трек Spotify не найден".to_string()
        });
    }

    let pl_name = decode_html_entities(
        entity
            .get("name")
            .or_else(|| entity.get("title"))
            .and_then(|x| x.as_str())
            .unwrap_or("Spotify"),
    )
    .replace('\u{00A0}', " ")
    .trim()
    .to_string();
    let pl_name = if pl_name.is_empty() {
        "Spotify".to_string()
    } else {
        pl_name
    };

    let album_artist = entity
        .get("artists")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
                .map(|s| decode_html_entities(s).replace('\u{00A0}', " "))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();

    let mut tracks = Vec::new();
    if let Some(arr) = entity.get("trackList").and_then(|x| x.as_array()) {
        for item in arr {
            let title = decode_html_entities(
                item.get("title").and_then(|x| x.as_str()).unwrap_or(""),
            )
            .replace('\u{00A0}', " ")
            .trim()
            .to_string();
            if is_unavailable_title(&title) {
                continue;
            }
            let mut artist = decode_html_entities(
                item.get("subtitle").and_then(|x| x.as_str()).unwrap_or(""),
            )
            .replace('\u{00A0}', " ")
            .trim()
            .to_string();
            if artist.is_empty() {
                artist = album_artist.clone();
            }
            let dur = item
                .get("duration")
                .and_then(|x| x.as_f64())
                .map(|ms| clean_duration(ms / 1000.0))
                .unwrap_or(0.0);
            tracks.push(make_import_track(
                tracks.len(),
                title,
                artist,
                dur,
                String::new(),
                None,
                library_dir,
            ));
        }
    } else if kind == "track" {
        let title = decode_html_entities(
            entity
                .get("name")
                .or_else(|| entity.get("title"))
                .and_then(|x| x.as_str())
                .unwrap_or(""),
        )
        .replace('\u{00A0}', " ")
        .trim()
        .to_string();
        if !is_unavailable_title(&title) {
            let artist = if !album_artist.is_empty() {
                album_artist
            } else {
                decode_html_entities(
                    entity.get("subtitle").and_then(|x| x.as_str()).unwrap_or(""),
                )
                .replace('\u{00A0}', " ")
                .trim()
                .to_string()
            };
            let dur = entity
                .get("duration")
                .and_then(|x| x.as_f64())
                .map(|ms| clean_duration(ms / 1000.0))
                .unwrap_or(0.0);
            tracks.push(make_import_track(
                0,
                title,
                artist,
                dur,
                String::new(),
                None,
                library_dir,
            ));
        }
    }

    if tracks.is_empty() {
        return Err(if en {
            "No tracks found in this Spotify link".to_string()
        } else {
            "В Spotify-ссылке не найдено ни одного трека".to_string()
        });
    }

    deduplicate_import_filenames(&mut tracks, library_dir);
    Ok(ImportPlaylist {
        platform: ImportPlatform::Spotify,
        name: pl_name,
        tracks,
    })
}

fn fetch_ytdlp_import(
    url: &str,
    platform: ImportPlatform,
    library_dir: &Path,
    hwnd_raw: usize,
) -> Result<ImportPlaylist, String> {
    let en = crate::ui::is_en_global();
    let output = run_ytdlp_with_timeout(
        &["--flat-playlist", "--dump-json", "--no-warnings", "--", url],
        Duration::from_secs(45),
        None,
        None,
        hwnd_raw,
    )
    .map_err(|e| e.into_string())?;

    let text = String::from_utf8_lossy(&output.stdout);
    let mut tracks = Vec::new();
    let mut playlist_name = String::new();
    let is_yt = platform == ImportPlatform::YouTubeMusic;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if playlist_name.is_empty() {
            if let Some(pl) = v
                .get("playlist_title")
                .or_else(|| v.get("playlist"))
                .and_then(|x| x.as_str())
            {
                if !pl.trim().is_empty() {
                    playlist_name = pl.trim().to_string();
                }
            }
        }
        let title = v
            .get("title")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if is_unavailable_title(&title) {
            continue;
        }
        let raw_artist = v
            .get("artist")
            .or_else(|| v.get("uploader"))
            .or_else(|| v.get("channel"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let artist = if is_yt {
            strip_yt_topic(raw_artist)
        } else {
            raw_artist.trim().to_string()
        };
        let dur = v
            .get("duration")
            .and_then(|x| x.as_f64())
            .map(clean_duration)
            .unwrap_or(0.0);
        let raw_url = v
            .get("webpage_url")
            .or_else(|| v.get("url"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let mut webpage_url = normalize_ytdlp_entry_url(raw_url, is_yt);
        if webpage_url.is_empty() && is_yt {
            if let Some(id_s) = v.get("id").and_then(|x| x.as_str()) {
                webpage_url = normalize_ytdlp_entry_url(id_s, true);
            }
        }

        tracks.push(make_import_track(
            tracks.len(),
            title,
            artist,
            dur,
            webpage_url,
            Some(platform),
            library_dir,
        ));
    }

    if tracks.is_empty() {
        let err_line = extract_ytdlp_error(
            &output.stderr,
            if en {
                "Failed to fetch tracks from link"
            } else {
                "Не удалось получить треки по ссылке"
            },
        );
        if platform == ImportPlatform::YandexMusic {
            return Err(if en {
                format!("Yandex Music rejected the request or playlist is private ({err_line})")
            } else {
                format!("Яндекс Музыка отклонила запрос или плейлист приватный ({err_line})")
            });
        }
        return Err(err_line);
    }

    if playlist_name.is_empty() {
        playlist_name = match platform {
            ImportPlatform::AppleMusic => "Apple Music".to_string(),
            ImportPlatform::Spotify => "Spotify".to_string(),
            ImportPlatform::YouTubeMusic => "YouTube Music".to_string(),
            ImportPlatform::Deezer => "Deezer".to_string(),
            ImportPlatform::Tidal => "Tidal".to_string(),
            ImportPlatform::Bandcamp => "Bandcamp".to_string(),
            ImportPlatform::AmazonMusic => "Amazon Music".to_string(),
            ImportPlatform::SoundCloud => "SoundCloud".to_string(),
            ImportPlatform::YandexMusic => {
                if en {
                    "Yandex Music".to_string()
                } else {
                    "Яндекс Музыка".to_string()
                }
            }
        };
    }

    deduplicate_import_filenames(&mut tracks, library_dir);
    Ok(ImportPlaylist {
        platform,
        name: playlist_name,
        tracks,
    })
}

fn make_import_track(
    idx: usize,
    title: String,
    artist: String,
    duration_secs: f32,
    download_url: String,
    platform: Option<ImportPlatform>,
    library_dir: &Path,
) -> ImportTrack {
    let full_title = compose_full_title(&title, &artist);
    let file_stem = sanitize_filename_for_dir(&full_title, library_dir);
    let fallback_search = build_fallback_search(&title, &artist, platform);
    let status = if check_exists_in_library(library_dir, &file_stem) {
        ImportItemStatus::AlreadyExists
    } else {
        ImportItemStatus::Pending
    };
    ImportTrack {
        idx,
        title,
        full_title,
        file_stem,
        duration_secs: clean_duration_f32(duration_secs),
        download_url,
        fallback_search,
        status,
        error: None,
    }
}

fn parse_iso8601_duration_secs(s: &str) -> f32 {
    let s = s.trim();
    if s.is_empty() {
        return 0.0;
    }
    let up = s.to_ascii_uppercase();
    if !up.starts_with('P') {
        let normalized = up.replace(',', ".");
        return clean_duration_f32(normalized.parse::<f32>().unwrap_or(0.0));
    }
    let Some(t_pos) = up.find('T') else {
        return 0.0;
    };
    let mut total = 0.0f32;
    let mut num = String::new();
    for ch in up[t_pos + 1..].chars() {
        if ch.is_ascii_digit() || ch == '.' || ch == ',' {
            num.push(if ch == ',' { '.' } else { ch });
        } else {
            let val = num.parse::<f32>().unwrap_or(0.0);
            num.clear();
            if val.is_finite() && val >= 0.0 {
                match ch {
                    'H' => total += val * 3600.0,
                    'M' => total += val * 60.0,
                    'S' => total += val,
                    _ => {}
                }
            }
        }
    }
    clean_duration_f32(total)
}

fn fetch_html_page(url: &str) -> Result<String, String> {
    let en = crate::ui::is_en_global();
    let resp = ureq::get(url)
        .set(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36",
        )
        .set("Accept-Language", "en-US,en;q=0.9")
        .timeout(Duration::from_secs(15))
        .call()
        .map_err(|e| {
            if en {
                format!("Network error: {e}")
            } else {
                format!("Ошибка сети: {e}")
            }
        })?;
    read_http_string_capped(resp, MAX_HTML_BYTES)
}

fn extract_json_ld_blocks(html: &str) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    let low = html.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find("<script") {
        let tag_start = pos + rel;
        let Some(gt_rel) = low[tag_start..].find('>') else {
            break;
        };
        let header = &low[tag_start..tag_start + gt_rel];
        let body_start = tag_start + gt_rel + 1;
        let Some(end_rel) = low[body_start..].find("</script>") else {
            break;
        };
        let body_end = body_start + end_rel;
        if header.contains("ld+json") {
            let raw = html[body_start..body_end].trim();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
                out.push(v);
            }
        }
        pos = body_end + 9;
    }
    out
}

fn extract_script_json_by_id(html: &str, id_name: &str) -> Option<serde_json::Value> {
    let low = html.to_ascii_lowercase();
    let id_low = id_name.to_ascii_lowercase();
    let pat1 = format!("id=\"{id_low}\"");
    let pat2 = format!("id='{id_low}'");
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find("<script") {
        let tag_start = pos + rel;
        let gt_rel = low[tag_start..].find('>')?;
        let header = &low[tag_start..tag_start + gt_rel];
        let body_start = tag_start + gt_rel + 1;
        let end_rel = low[body_start..].find("</script>")?;
        let body_end = body_start + end_rel;
        if header.contains(&pat1) || header.contains(&pat2) {
            if let Ok(v) = serde_json::from_str(html[body_start..body_end].trim()) {
                return Some(v);
            }
        }
        pos = body_end + 9;
    }
    None
}

fn json_ld_type_contains(obj: &serde_json::Map<String, serde_json::Value>, needle: &str) -> bool {
    match obj.get("@type") {
        Some(serde_json::Value::String(s)) => s.to_ascii_lowercase().contains(needle),
        Some(serde_json::Value::Array(arr)) => arr.iter().any(|x| {
            x.as_str()
                .map(|s| s.to_ascii_lowercase().contains(needle))
                .unwrap_or(false)
        }),
        _ => false,
    }
}

fn json_ld_artist_name(v: &serde_json::Value) -> String {
    if let Some(a) = v.get("byArtist").or_else(|| v.get("artist")) {
        if let Some(s) = a.as_str() {
            return decode_html_entities(s).trim().to_string();
        }
        if let Some(s) = a.get("name").and_then(|x| x.as_str()) {
            return decode_html_entities(s).trim().to_string();
        }
        if let Some(arr) = a.as_array() {
            let names: Vec<String> = arr
                .iter()
                .filter_map(|x| x.as_str().or_else(|| x.get("name").and_then(|n| n.as_str())))
                .map(|s| decode_html_entities(s).trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !names.is_empty() {
                return names.join(", ");
            }
        }
    }
    String::new()
}

fn collect_json_ld_node(
    node: &serde_json::Value,
    pl_name: &mut String,
    tracks: &mut Vec<ImportTrack>,
    seen: &mut HashSet<(String, String)>,
    library_dir: &Path,
) {
    if let Some(arr) = node.as_array() {
        for item in arr {
            collect_json_ld_node(item, pl_name, tracks, seen, library_dir);
        }
        return;
    }
    let Some(obj) = node.as_object() else {
        return;
    };
    if let Some(graph) = obj.get("@graph") {
        collect_json_ld_node(graph, pl_name, tracks, seen, library_dir);
    }
    if let Some(main_ent) = obj.get("mainEntity") {
        collect_json_ld_node(main_ent, pl_name, tracks, seen, library_dir);
    }
    if (json_ld_type_contains(obj, "playlist") || json_ld_type_contains(obj, "album"))
        && pl_name.is_empty()
    {
        if let Some(n) = obj.get("name").and_then(|x| x.as_str()) {
            let tr = decode_html_entities(n).trim().to_string();
            if !tr.is_empty() {
                *pl_name = tr;
            }
        }
    }
    let album_artist = json_ld_artist_name(node);
    let track_list_opt = obj
        .get("track")
        .or_else(|| obj.get("tracks"))
        .and_then(|x| {
            x.as_array()
                .or_else(|| x.get("itemListElement").and_then(|e| e.as_array()))
        })
        .or_else(|| obj.get("itemListElement").and_then(|e| e.as_array()));

    if let Some(list) = track_list_opt {
        for item in list {
            let inner = item.get("item").unwrap_or(item);
            let title = inner
                .get("name")
                .and_then(|x| x.as_str())
                .map(|s| decode_html_entities(s).trim().to_string())
                .unwrap_or_default();
            if is_unavailable_title(&title) {
                continue;
            }
            let mut artist = json_ld_artist_name(inner);
            if artist.is_empty() {
                artist = album_artist.clone();
            }
            let dur = inner
                .get("duration")
                .and_then(|x| {
                    x.as_str()
                        .map(parse_iso8601_duration_secs)
                        .or_else(|| x.as_f64().map(clean_duration))
                })
                .unwrap_or(0.0);
            let key = (artist.to_lowercase(), title.to_lowercase());
            if seen.insert(key) {
                tracks.push(make_import_track(
                    tracks.len(),
                    title,
                    artist,
                    dur,
                    String::new(),
                    None,
                    library_dir,
                ));
            }
        }
    } else if json_ld_type_contains(obj, "musicrecording") {
        let title = obj
            .get("name")
            .and_then(|x| x.as_str())
            .map(|s| decode_html_entities(s).trim().to_string())
            .unwrap_or_default();
        if !is_unavailable_title(&title) {
            if pl_name.is_empty() {
                *pl_name = title.clone();
            }
            let dur = obj
                .get("duration")
                .and_then(|x| {
                    x.as_str()
                        .map(parse_iso8601_duration_secs)
                        .or_else(|| x.as_f64().map(clean_duration))
                })
                .unwrap_or(0.0);
            let key = (album_artist.to_lowercase(), title.to_lowercase());
            if seen.insert(key) {
                tracks.push(make_import_track(
                    tracks.len(),
                    title,
                    album_artist,
                    dur,
                    String::new(),
                    None,
                    library_dir,
                ));
            }
        }
    }
}

fn parse_json_ld_tracks(
    blocks: &[serde_json::Value],
    platform: ImportPlatform,
    default_name: &str,
    library_dir: &Path,
) -> Option<ImportPlaylist> {
    let mut pl_name = String::new();
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    for b in blocks {
        collect_json_ld_node(b, &mut pl_name, &mut tracks, &mut seen, library_dir);
    }
    if tracks.is_empty() {
        return None;
    }
    if pl_name.is_empty() {
        pl_name = default_name.to_string();
    }
    deduplicate_import_filenames(&mut tracks, library_dir);
    Some(ImportPlaylist {
        platform,
        name: pl_name,
        tracks,
    })
}

fn extract_query_param(url: &str, key: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    let query = query.split('#').next().unwrap_or(query);
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k.eq_ignore_ascii_case(key) && !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn extract_apple_country(url: &str) -> Option<String> {
    let after_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (_, path) = after_scheme.split_once('/')?;
    let seg = path.split('/').next()?;
    if seg.len() == 2 && seg.chars().all(|c| c.is_ascii_alphabetic()) {
        Some(seg.to_ascii_lowercase())
    } else {
        None
    }
}

fn extract_apple_numeric_id(url: &str) -> Option<(bool, String)> {
    if let Some(i_param) = extract_query_param(url, "i") {
        let trimmed = i_param
            .strip_prefix("id")
            .or_else(|| i_param.strip_prefix("ID"))
            .unwrap_or(&i_param);
        let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return Some((true, digits));
        }
    }
    let path_only = url
        .split('?')
        .next()
        .unwrap_or(url)
        .split('#')
        .next()
        .unwrap_or(url);
    let last_seg = path_only.trim_end_matches('/').rsplit('/').next()?;
    let trimmed = last_seg
        .strip_prefix("id")
        .or_else(|| last_seg.strip_prefix("ID"))
        .unwrap_or(last_seg);
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 4 && digits.len() == trimmed.len() {
        let is_song = path_only.to_ascii_lowercase().contains("/song/");
        Some((is_song, digits))
    } else {
        None
    }
}

fn is_apple_unrelated_section(obj: &serde_json::Map<String, serde_json::Value>) -> bool {
    for key in ["id", "itemKind", "kind", "sectionType"] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
            let low = s.to_ascii_lowercase();
            if low.contains("more-by")
                || low.contains("you-might-also-like")
                || low.contains("other-versions")
                || low.contains("similar")
                || low.contains("related")
                || low.contains("featured-albums")
                || low.contains("music-video")
            {
                return true;
            }
        }
    }
    false
}

fn collect_apple_server_tracks(
    v: &serde_json::Value,
    pl_name: &mut String,
    tracks: &mut Vec<ImportTrack>,
    seen: &mut HashSet<(String, String)>,
    library_dir: &Path,
) {
    match v {
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_apple_server_tracks(item, pl_name, tracks, seen, library_dir);
            }
        }
        serde_json::Value::Object(obj) => {
            if is_apple_unrelated_section(obj) {
                return;
            }
            if pl_name.is_empty() {
                if let Some(seo) = obj
                    .get("seoData")
                    .and_then(|s| s.get("title").or_else(|| s.get("name")))
                    .and_then(|x| x.as_str())
                {
                    let tr = decode_html_entities(seo).trim().to_string();
                    if !tr.is_empty() {
                        *pl_name = tr;
                    }
                }
            }
            if let Some(attrs) = obj.get("attributes").and_then(|a| a.as_object()) {
                let kind = obj.get("type").and_then(|t| t.as_str()).unwrap_or("");
                let name = decode_html_entities(
                    attrs.get("name").and_then(|n| n.as_str()).unwrap_or(""),
                )
                .trim()
                .to_string();
                let artist = decode_html_entities(
                    attrs
                        .get("artistName")
                        .and_then(|n| n.as_str())
                        .unwrap_or(""),
                )
                .trim()
                .to_string();
                let dur = attrs
                    .get("durationInMillis")
                    .and_then(|d| d.as_f64())
                    .map(|ms| clean_duration(ms / 1000.0))
                    .unwrap_or(0.0);
                if !name.is_empty()
                    && !artist.is_empty()
                    && (kind == "songs"
                        || kind == "library-songs"
                        || attrs.contains_key("durationInMillis"))
                {
                    let key = (artist.to_lowercase(), name.to_lowercase());
                    if seen.insert(key) {
                        tracks.push(make_import_track(
                            tracks.len(),
                            name,
                            artist,
                            dur,
                            String::new(),
                            None,
                            library_dir,
                        ));
                    }
                }
            }
            // В современных Apple Music server-data треки лежат как trackLockup с duration/trackNumber
            let is_track_lockup = obj
                .get("contentDescriptor")
                .and_then(|c| c.get("kind"))
                .and_then(|k| k.as_str())
                .map(|k| k.eq_ignore_ascii_case("song"))
                .unwrap_or(false)
                || obj.contains_key("trackNumber")
                || obj.contains_key("durationInMillis");
            if is_track_lockup {
                let title_opt = obj
                    .get("title")
                    .and_then(|x| x.as_str())
                    .map(|s| decode_html_entities(s).trim().to_string());
                let artist_opt = obj
                    .get("artistName")
                    .and_then(|x| x.as_str())
                    .map(|s| decode_html_entities(s).trim().to_string())
                    .or_else(|| {
                        obj.get("subtitleLinks")
                            .and_then(|x| x.as_array())
                            .and_then(|a| a.first())
                            .and_then(|item| item.get("title"))
                            .and_then(|t| t.as_str())
                            .map(|s| decode_html_entities(s).trim().to_string())
                    });
                if let (Some(title), Some(artist)) = (title_opt, artist_opt) {
                    if !title.is_empty() && !artist.is_empty() {
                        let dur = obj
                            .get("durationInMillis")
                            .and_then(|x| x.as_f64())
                            .map(|ms| clean_duration(ms / 1000.0))
                            .or_else(|| {
                                obj.get("duration").and_then(|x| x.as_f64()).map(|d| {
                                    // В Apple Music trackLockup поле duration хранится в миллисекундах
                                    clean_duration(d / 1000.0)
                                })
                            })
                            .unwrap_or(0.0);
                        let key = (artist.to_lowercase(), title.to_lowercase());
                        if seen.insert(key) {
                            tracks.push(make_import_track(
                                tracks.len(),
                                title,
                                artist,
                                dur,
                                String::new(),
                                None,
                                library_dir,
                            ));
                        }
                    }
                }
            }
            for val in obj.values() {
                collect_apple_server_tracks(val, pl_name, tracks, seen, library_dir);
            }
        }
        _ => {}
    }
}

fn fetch_apple_music_import(url: &str, library_dir: &Path) -> Result<ImportPlaylist, String> {
    let en = crate::ui::is_en_global();
    let low = url.to_ascii_lowercase();
    if !low.contains("/playlist/") {
        if let Some((is_song, id)) = extract_apple_numeric_id(url) {
            let country_param = extract_apple_country(url)
                .map(|cc| format!("&country={cc}"))
                .unwrap_or_default();
            let api_url =
                format!("https://itunes.apple.com/lookup?id={id}&entity=song&limit=200{country_param}");
            if let Ok(resp) = ureq::get(&api_url).timeout(Duration::from_secs(12)).call() {
                if let Ok(val) = read_http_json_capped(resp, MAX_JSON_BYTES) {
                    if let Some(arr) = val.get("results").and_then(|x| x.as_array()) {
                        let mut pl_name = String::new();
                        let mut tracks = Vec::new();
                        let target_id_num = id.parse::<u64>().ok();
                        for item in arr {
                            let wt = item
                                .get("wrapperType")
                                .and_then(|x| x.as_str())
                                .unwrap_or("");
                            let kind = item.get("kind").and_then(|x| x.as_str()).unwrap_or("");
                            if wt == "collection" && pl_name.is_empty() {
                                if let Some(cn) = item.get("collectionName").and_then(|x| x.as_str())
                                {
                                    pl_name = cn.trim().to_string();
                                }
                            } else if kind == "song" {
                                if is_song {
                                    if let (Some(want), Some(got)) = (
                                        target_id_num,
                                        item.get("trackId").and_then(|x| x.as_u64()),
                                    ) {
                                        if want != got {
                                            continue;
                                        }
                                    }
                                }
                                let title = item
                                    .get("trackName")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                if title.is_empty() {
                                    continue;
                                }
                                let artist = item
                                    .get("artistName")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                let dur = item
                                    .get("trackTimeMillis")
                                    .and_then(|x| x.as_f64())
                                    .map(|ms| clean_duration(ms / 1000.0))
                                    .unwrap_or(0.0);
                                tracks.push(make_import_track(
                                    tracks.len(),
                                    title,
                                    artist,
                                    dur,
                                    String::new(),
                                    None,
                                    library_dir,
                                ));
                            }
                        }
                        if !tracks.is_empty() {
                            if pl_name.is_empty() {
                                pl_name = tracks[0].title.clone();
                            }
                            deduplicate_import_filenames(&mut tracks, library_dir);
                            return Ok(ImportPlaylist {
                                platform: ImportPlatform::AppleMusic,
                                name: pl_name,
                                tracks,
                            });
                        }
                    }
                }
            }
        }
    }

    let html = fetch_html_page(url)?;
    let blocks = extract_json_ld_blocks(&html);
    if let Some(pl) =
        parse_json_ld_tracks(&blocks, ImportPlatform::AppleMusic, "Apple Music", library_dir)
    {
        return Ok(pl);
    }

    if let Some(server_data) = extract_script_json_by_id(&html, "serialized-server-data") {
        let mut pl_name = String::new();
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        collect_apple_server_tracks(&server_data, &mut pl_name, &mut tracks, &mut seen, library_dir);
        if !tracks.is_empty() {
            if pl_name.is_empty() {
                pl_name = "Apple Music".to_string();
            }
            deduplicate_import_filenames(&mut tracks, library_dir);
            return Ok(ImportPlaylist {
                platform: ImportPlatform::AppleMusic,
                name: pl_name,
                tracks,
            });
        }
    }

    Err(if en {
        "Could not extract tracks from Apple Music (playlist may be private or region-locked)"
            .to_string()
    } else {
        "Не удалось извлечь треки из Apple Music (возможно, плейлист приватный или недоступен)"
            .to_string()
    })
}

fn parse_deezer_kind_id(url: &str) -> Option<(&'static str, String)> {
    let path_only = url
        .split('?')
        .next()
        .unwrap_or(url)
        .split('#')
        .next()
        .unwrap_or(url);
    let low = path_only.to_ascii_lowercase();
    for kind in ["playlist", "album", "track"] {
        let pat = format!("/{kind}/");
        if let Some(pos) = low.find(&pat) {
            let rest = &path_only[pos + pat.len()..];
            let id: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !id.is_empty() {
                return Some((kind, id));
            }
        }
    }
    None
}

fn fetch_deezer_import(url: &str, library_dir: &Path) -> Result<ImportPlaylist, String> {
    let en = crate::ui::is_en_global();
    let mut resolved = url.to_string();
    if let Ok(host) = parse_http_url_host(url) {
        if host_matches(&host, "deezer.page.link")
            || host_matches(&host, "dzr.page.link")
            || host_matches(&host, "link.deezer.com")
        {
            if let Ok(resp) = ureq::get(url)
                .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
                .timeout(Duration::from_secs(10))
                .call()
            {
                let final_url = resp.get_url().to_string();
                if let Ok(fh) = parse_http_url_host(&final_url) {
                    if host_matches(&fh, "deezer.com") {
                        resolved = final_url;
                    }
                }
            }
        }
    }
    let (kind, id) = parse_deezer_kind_id(&resolved).ok_or_else(|| {
        if en {
            "Invalid Deezer link (playlist, album, or track expected)".to_string()
        } else {
            "Неверная ссылка Deezer (нужен playlist, album или track)".to_string()
        }
    })?;
    let api_url = format!("https://api.deezer.com/{kind}/{id}");
    let resp = ureq::get(&api_url)
        .timeout(Duration::from_secs(12))
        .call()
        .map_err(|e| {
            if en {
                format!("Deezer network error: {e}")
            } else {
                format!("Ошибка сети Deezer: {e}")
            }
        })?;
    let val = read_http_json_capped(resp, MAX_JSON_BYTES)?;
    if let Some(err_msg) = val
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
    {
        return Err(format!("Deezer: {err_msg}"));
    }

    let mut pl_name = val
        .get("title")
        .and_then(|x| x.as_str())
        .unwrap_or("Deezer")
        .trim()
        .to_string();
    let fallback_artist = val
        .get("artist")
        .and_then(|a| a.get("name"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let mut tracks = Vec::new();
    if kind == "track" {
        let dur = val
            .get("duration")
            .and_then(|d| d.as_f64())
            .map(clean_duration)
            .unwrap_or(0.0);
        if !pl_name.is_empty() {
            tracks.push(make_import_track(
                0,
                pl_name.clone(),
                fallback_artist,
                dur,
                String::new(),
                None,
                library_dir,
            ));
        }
    } else {
        let mut items = Vec::new();
        let mut next_url: Option<String> = Some(format!(
            "https://api.deezer.com/{kind}/{id}/tracks?limit=100"
        ));
        let mut pages = 0usize;
        while let Some(page_url) = next_url.take() {
            if pages >= 6 || items.len() >= MAX_DEEZER_TRACKS {
                break;
            }
            // При пагинации проверяем, что next тоже ведёт на api.deezer.com
            if let Ok(h) = parse_http_url_host(&page_url) {
                if !host_matches(&h, "deezer.com") {
                    break;
                }
            } else {
                break;
            }
            pages += 1;
            let Ok(r2) = ureq::get(&page_url).timeout(Duration::from_secs(12)).call() else {
                break;
            };
            let Ok(v2) = read_http_json_capped(r2, MAX_JSON_BYTES) else {
                break;
            };
            if let Some(arr2) = v2.get("data").and_then(|d| d.as_array()) {
                for it in arr2 {
                    if items.len() >= MAX_DEEZER_TRACKS {
                        break;
                    }
                    items.push(it.clone());
                }
            }
            next_url = v2
                .get("next")
                .and_then(|n| n.as_str())
                .map(|s| s.to_string());
        }
        if items.is_empty() {
            if let Some(inline) = val
                .get("tracks")
                .and_then(|t| t.get("data"))
                .and_then(|d| d.as_array())
            {
                items = inline.clone();
            }
        }
        for item in items {
            let title = item
                .get("title")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if title.is_empty() {
                continue;
            }
            let artist = item
                .get("artist")
                .and_then(|a| a.get("name"))
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&fallback_artist)
                .to_string();
            let dur = item
                .get("duration")
                .and_then(|d| d.as_f64())
                .map(clean_duration)
                .unwrap_or(0.0);
            tracks.push(make_import_track(
                tracks.len(),
                title,
                artist,
                dur,
                String::new(),
                None,
                library_dir,
            ));
        }
    }

    if tracks.is_empty() {
        return Err(if en {
            "No tracks found in this Deezer link".to_string()
        } else {
            "По ссылке Deezer не найдено ни одного трека".to_string()
        });
    }
    if pl_name.is_empty() {
        pl_name = "Deezer".to_string();
    }
    deduplicate_import_filenames(&mut tracks, library_dir);
    Ok(ImportPlaylist {
        platform: ImportPlatform::Deezer,
        name: pl_name,
        tracks,
    })
}

fn fetch_tidal_import(url: &str, library_dir: &Path) -> Result<ImportPlaylist, String> {
    let en = crate::ui::is_en_global();
    if let Ok(html) = fetch_html_page(url) {
        let blocks = extract_json_ld_blocks(&html);
        if let Some(pl) =
            parse_json_ld_tracks(&blocks, ImportPlatform::Tidal, "Tidal", library_dir)
        {
            return Ok(pl);
        }
    }
    let path_only = url
        .split('?')
        .next()
        .unwrap_or(url)
        .split('#')
        .next()
        .unwrap_or(url);
    let low = path_only.to_ascii_lowercase();
    for kind in ["playlist", "album", "track"] {
        let pat = format!("/{kind}/");
        if let Some(pos) = low.find(&pat) {
            let rest = &path_only[pos + pat.len()..];
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            if !id.is_empty() {
                let embed = format!("https://embed.tidal.com/{kind}s/{id}");
                if let Ok(html) = fetch_html_page(&embed) {
                    let blocks = extract_json_ld_blocks(&html);
                    if let Some(pl) =
                        parse_json_ld_tracks(&blocks, ImportPlatform::Tidal, "Tidal", library_dir)
                    {
                        return Ok(pl);
                    }
                }
            }
        }
    }
    Err(if en {
        "Could not extract tracks from Tidal (playlist may be private or protected)".to_string()
    } else {
        "Не удалось загрузить треки из Tidal (возможно, плейлист приватный или защищён)".to_string()
    })
}

fn fetch_amazon_music_import(url: &str, library_dir: &Path) -> Result<ImportPlaylist, String> {
    let en = crate::ui::is_en_global();
    let html = fetch_html_page(url)?;
    let blocks = extract_json_ld_blocks(&html);
    if let Some(pl) = parse_json_ld_tracks(
        &blocks,
        ImportPlatform::AmazonMusic,
        "Amazon Music",
        library_dir,
    ) {
        return Ok(pl);
    }
    Err(if en {
        "Could not load Amazon Music tracks (playlist may be private or region-locked)".to_string()
    } else {
        "Не удалось загрузить треки из Amazon Music (возможно, плейлист приватный или недоступен)"
            .to_string()
    })
}

fn classify_import_platform(url: &str) -> Result<ImportPlatform, String> {
    let host = parse_http_url_host(url)?;
    if host_matches(&host, "spotify.com")
        || host_matches(&host, "spotify.link")
        || host_matches(&host, "spoti.fi")
    {
        Ok(ImportPlatform::Spotify)
    } else if host_matches(&host, "music.apple.com") || host_matches(&host, "itunes.apple.com") {
        Ok(ImportPlatform::AppleMusic)
    } else if host_matches(&host, "deezer.com")
        || host_matches(&host, "deezer.page.link")
        || host_matches(&host, "dzr.page.link")
        || host_matches(&host, "link.deezer.com")
    {
        Ok(ImportPlatform::Deezer)
    } else if host_matches(&host, "youtube.com") || host_matches(&host, "youtu.be") {
        Ok(ImportPlatform::YouTubeMusic)
    } else if host_matches(&host, "tidal.com") {
        Ok(ImportPlatform::Tidal)
    } else if host_matches(&host, "bandcamp.com") {
        Ok(ImportPlatform::Bandcamp)
    } else if host.starts_with("music.amazon.") {
        Ok(ImportPlatform::AmazonMusic)
    } else if host_matches(&host, "soundcloud.com") || host_matches(&host, "on.soundcloud.com") {
        Ok(ImportPlatform::SoundCloud)
    } else if host.starts_with("music.yandex.") {
        Ok(ImportPlatform::YandexMusic)
    } else {
        let msg = if crate::ui::is_en_global() {
            "Paste a link from Apple Music, Spotify, YouTube Music, Deezer, Tidal, SoundCloud, Bandcamp, Amazon Music, or Yandex Music"
        } else {
            "Вставьте ссылку из Apple Music, Spotify, YouTube Music, Deezer, Tidal, SoundCloud, Bandcamp, Amazon Music или Яндекс Музыки"
        };
        Err(msg.to_string())
    }
}

pub fn spawn_fetch_import_playlist(
    import_id: u64,
    url: String,
    library_dir: PathBuf,
    tx: Sender<OnlineEvent>,
    hwnd_raw: usize,
    msg_id: u32,
) {
    thread::spawn(move || {
        let trimmed = url.trim().to_string();
        let res = match classify_import_platform(&trimmed) {
            Ok(ImportPlatform::Spotify) => fetch_spotify_import(&trimmed, &library_dir),
            Ok(ImportPlatform::AppleMusic) => fetch_apple_music_import(&trimmed, &library_dir),
            Ok(ImportPlatform::Deezer) => fetch_deezer_import(&trimmed, &library_dir),
            Ok(ImportPlatform::YouTubeMusic) => {
                fetch_ytdlp_import(&trimmed, ImportPlatform::YouTubeMusic, &library_dir, hwnd_raw)
            }
            Ok(ImportPlatform::Tidal) => fetch_tidal_import(&trimmed, &library_dir),
            Ok(ImportPlatform::Bandcamp) => {
                fetch_ytdlp_import(&trimmed, ImportPlatform::Bandcamp, &library_dir, hwnd_raw)
            }
            Ok(ImportPlatform::AmazonMusic) => fetch_amazon_music_import(&trimmed, &library_dir),
            Ok(ImportPlatform::SoundCloud) => {
                fetch_ytdlp_import(&trimmed, ImportPlatform::SoundCloud, &library_dir, hwnd_raw)
            }
            Ok(ImportPlatform::YandexMusic) => {
                fetch_ytdlp_import(&trimmed, ImportPlatform::YandexMusic, &library_dir, hwnd_raw)
            }
            Err(e) => Err(e),
        };
        send_and_wake(
            &tx,
            OnlineEvent::ImportListReady {
                import_id,
                result: res,
            },
            hwnd_raw,
            msg_id,
        );
    });
}

fn download_import_track_sync(
    track: &ImportTrack,
    library_dir: &Path,
    cancel: &AtomicBool,
    hwnd_raw: usize,
) -> Result<PathBuf, YtdlpRunError> {
    let en = crate::ui::is_en_global();
    std::fs::create_dir_all(library_dir).map_err(|e| {
        YtdlpRunError::Failed(if en {
            format!("Cannot create library folder: {e}")
        } else {
            format!("Не удалось создать папку медиатеки: {e}")
        })
    })?;
    let stem = if track.file_stem.is_empty() {
        sanitize_filename_for_dir(&track.full_title, library_dir)
    } else {
        sanitize_filename_for_dir(&track.file_stem, library_dir)
    };
    let out_mp3 = library_dir.join(format!("{stem}.mp3"));
    if is_valid_audio_file(&out_mp3) {
        return Ok(out_mp3);
    }
    if !track.download_url.is_empty() {
        match download_with_ytdlp_target(&track.download_url, &stem, library_dir, Some(cancel), hwnd_raw) {
            Ok(path) => return Ok(path),
            Err(e @ YtdlpRunError::Cancelled) | Err(e @ YtdlpRunError::NotFound(_)) => {
                return Err(e);
            }
            Err(_) => {
                // Падаем на fallback_search ниже
            }
        }
    }
    if track.fallback_search.is_empty() {
        return Err(YtdlpRunError::Failed(if en {
            "No search query for track".to_string()
        } else {
            "Нет поискового запроса для трека".to_string()
        }));
    }
    let res = download_with_ytdlp_target(&track.fallback_search, &stem, library_dir, Some(cancel), hwnd_raw);
    if res.is_ok() || matches!(res, Err(YtdlpRunError::Cancelled) | Err(YtdlpRunError::NotFound(_))) {
        return res;
    }
    if track.fallback_search.starts_with("ytsearch") {
        if let Some(sc_url) = find_best_soundcloud_full_url(&track.full_title, hwnd_raw) {
            if let Ok(path) = download_with_ytdlp_target(&sc_url, &stem, library_dir, Some(cancel), hwnd_raw) {
                return Ok(path);
            }
        }
    }
    res
}

pub fn spawn_import_download(
    batch_id: u64,
    tracks: Vec<ImportTrack>,
    library_dir: PathBuf,
    cancel: Arc<AtomicBool>,
    tx: Sender<OnlineEvent>,
    hwnd_raw: usize,
    msg_id: u32,
) {
    thread::spawn(move || {
        for tr in tracks {
            if cancel.load(Ordering::Relaxed) || !is_hwnd_alive(hwnd_raw) {
                break;
            }
            if matches!(
                tr.status,
                ImportItemStatus::AlreadyExists | ImportItemStatus::Done
            ) {
                continue;
            }
            if !send_and_wake(
                &tx,
                OnlineEvent::ImportTrackUpdate {
                    batch_id,
                    idx: tr.idx,
                    status: ImportItemStatus::Downloading,
                    error: None,
                    saved_path: None,
                },
                hwnd_raw,
                msg_id,
            ) {
                return;
            }

            match download_import_track_sync(&tr, &library_dir, &cancel, hwnd_raw) {
                Ok(path) => {
                    if !send_and_wake(
                        &tx,
                        OnlineEvent::ImportTrackUpdate {
                            batch_id,
                            idx: tr.idx,
                            status: ImportItemStatus::Done,
                            error: None,
                            saved_path: Some(path),
                        },
                        hwnd_raw,
                        msg_id,
                    ) {
                        return;
                    }
                }
                Err(YtdlpRunError::Cancelled) => {
                    // Возвращаем трек в Pending при отмене, чтобы юзер мог скачать позже
                    let _ = send_and_wake(
                        &tx,
                        OnlineEvent::ImportTrackUpdate {
                            batch_id,
                            idx: tr.idx,
                            status: ImportItemStatus::Pending,
                            error: None,
                            saved_path: None,
                        },
                        hwnd_raw,
                        msg_id,
                    );
                    break;
                }
                Err(err) => {
                    if !send_and_wake(
                        &tx,
                        OnlineEvent::ImportTrackUpdate {
                            batch_id,
                            idx: tr.idx,
                            status: ImportItemStatus::Failed,
                            error: Some(err.into_string()),
                            saved_path: None,
                        },
                        hwnd_raw,
                        msg_id,
                    ) {
                        return;
                    }
                }
            }
        }

        let _ = send_and_wake(
            &tx,
            OnlineEvent::ImportBatchFinished { batch_id },
            hwnd_raw,
            msg_id,
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_handles_reserved_and_invisible_chars() {
        assert_eq!(sanitize_filename("CON"), "_CON");
        assert_eq!(sanitize_filename("aux.txt"), "_aux.txt");
        assert_eq!(sanitize_filename("  ...  "), "track");
        assert_eq!(sanitize_filename("A\u{200B}B:C/D."), "AB_C_D");
        let long = format!("{}...", "a".repeat(99));
        let cleaned = sanitize_filename(&long);
        assert!(!cleaned.ends_with('.'));
        assert!(!cleaned.ends_with(' '));
    }

    #[test]
    fn host_validation_blocks_spoofing_and_flags() {
        assert!(parse_http_url_host("--exec=calc.exe").is_err());
        assert!(parse_http_url_host("https://evil.com/spotify.com/playlist/123").is_ok());
        assert!(classify_import_platform("https://evil.com/spotify.com/playlist/123").is_err());
        assert!(classify_import_platform("https://notspotify.com/playlist/123").is_err());
        assert_eq!(
            classify_import_platform("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M").ok(),
            Some(ImportPlatform::Spotify)
        );
        assert_eq!(
            classify_import_platform("https://music.apple.com/ru/album/test/123456").ok(),
            Some(ImportPlatform::AppleMusic)
        );
        assert_eq!(
            classify_import_platform("https://link.deezer.com/s/12345").ok(),
            Some(ImportPlatform::Deezer)
        );
    }

    #[test]
    fn apple_id_and_country_parsing() {
        assert_eq!(
            extract_apple_numeric_id("https://itunes.apple.com/us/album/test/id12345678"),
            Some((false, "12345678".to_string()))
        );
        assert_eq!(
            extract_apple_numeric_id("https://music.apple.com/ru/album/x/12345?i=998877"),
            Some((true, "998877".to_string()))
        );
        assert_eq!(
            extract_apple_country("https://music.apple.com/ru/album/x/12345"),
            Some("ru".to_string())
        );
    }

    #[test]
    fn iso8601_and_html_entities() {
        assert!((parse_iso8601_duration_secs("PT3M25,5S") - 205.5).abs() < 0.01);
        assert!((parse_iso8601_duration_secs("pt1h2m3s") - 3723.0).abs() < 0.01);
        assert_eq!(parse_iso8601_duration_secs("NaN"), 0.0);
        assert_eq!(
            decode_html_entities("Rock &amp; Roll &#x27;99 &quot;Live&quot;"),
            "Rock & Roll '99 \"Live\""
        );
    }

    #[test]
    fn strips_empty_deezer_id3v2_header() {
        let mut data = vec![b'I', b'D', b'3', 4, 0, 0, 0, 0, 0, 0, 0xFF, 0xFB, 0x92, 0x44];
        assert_eq!(strip_broken_empty_id3v2(&data), &[0xFF, 0xFB, 0x92, 0x44]);
        // Non-empty ID3v2 header must remain untouched
        data[9] = 16;
        assert_eq!(strip_broken_empty_id3v2(&data).len(), data.len());
        assert!(is_remix_or_variant_title("Pixies - Where Is My Mind (Slowed + Reverb)"));
        assert!(!is_remix_or_variant_title("Pixies - Where Is My Mind? (Official Lyric Video)"));
        assert_eq!(
            clean_catalog_preview_query("Pixies - Where Is My Mind? (Official Lyric Video)"),
            "Pixies - Where Is My Mind?"
        );
    }
}
