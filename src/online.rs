use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::metadata;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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

    pub fn title(self) -> &'static str {
        match self {
            OnlineSource::Mp3Catalog => {
                if crate::ui::is_en_global() {
                    "MP3 Catalog (Deezer)"
                } else {
                    "MP3-Каталог (Deezer)"
                }
            }
            OnlineSource::YouTube => "YouTube",
            OnlineSource::SoundCloud => "SoundCloud",
        }
    }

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
        uid: String,
        bgra: Option<(u32, u32, Vec<u8>)>,
    },
    PreviewReady {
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
        result: Result<ImportPlaylist, String>,
    },
    ImportTrackUpdate {
        idx: usize,
        status: ImportItemStatus,
        error: Option<String>,
        saved_path: Option<PathBuf>,
    },
    ImportBatchFinished,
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
    pub artist: String,
    pub full_title: String,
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

fn wake_ui(hwnd_raw: usize, msg_id: u32) {
    unsafe {
        PostMessageW(hwnd_raw as HWND, msg_id, 0, 0);
    }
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

fn sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_matches('.');
    if trimmed.is_empty() {
        "track".to_string()
    } else {
        trimmed.chars().take(100).collect()
    }
}

pub fn spawn_search_all(
    query: String,
    search_id: u64,
    tx: Sender<OnlineEvent>,
    hwnd_raw: usize,
    msg_id: u32,
) {
    {
        let q = query.clone();
        let tx_l = tx.clone();
        thread::spawn(move || {
            let items = crate::lyrics::search_lyrics_candidates(&q);
            let _ = tx_l.send(OnlineEvent::LyricsResults { search_id, items });
            wake_ui(hwnd_raw, msg_id);
        });
    }
    for source in OnlineSource::ALL {
        let q = query.clone();
        let tx_c = tx.clone();
        thread::spawn(move || {
            let res = match source {
                OnlineSource::Mp3Catalog => search_deezer(&q),
                OnlineSource::YouTube => search_yt_dlp(&q, OnlineSource::YouTube),
                OnlineSource::SoundCloud => search_yt_dlp(&q, OnlineSource::SoundCloud),
            };
            if let Ok(ref list) = res {
                for t in list {
                    if !t.cover_url.is_empty() {
                        let url = t.cover_url.clone();
                        let uid = t.uid.clone();
                        let tx_img = tx_c.clone();
                        thread::spawn(move || {
                            let bgra = fetch_cover_bgra(&url);
                            let _ = tx_img.send(OnlineEvent::CoverLoaded { uid, bgra });
                            wake_ui(hwnd_raw, msg_id);
                        });
                    }
                }
            }
            let _ = tx_c.send(OnlineEvent::SearchResults {
                search_id,
                source,
                tracks: res,
            });
            wake_ui(hwnd_raw, msg_id);
        });
    }
}

fn search_deezer(query: &str) -> Result<Vec<OnlineTrack>, String> {
    let en = crate::ui::is_en_global();
    let url = format!("https://api.deezer.com/search?q={}&limit=6", urlencode(query));
    let resp = ureq::get(&url)
        .timeout(std::time::Duration::from_secs(8))
        .call()
        .map_err(|e| if en { format!("Network error: {e}") } else { format!("Ошибка сети: {e}") })?;
    let val: serde_json::Value = resp
        .into_json()
        .map_err(|e| if en { format!("JSON error: {e}") } else { format!("Ошибка JSON: {e}") })?;
    let arr = val
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or_else(|| if en { "Empty response from Deezer".to_string() } else { "Пустой ответ Deezer".to_string() })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let id = item
            .get("id")
            .and_then(|v| v.as_u64())
            .map(|n| n.to_string())
            .unwrap_or_default();
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or(if en { "Untitled" } else { "Без названия" })
            .to_string();
        let artist = item
            .get("artist")
            .and_then(|a| a.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let dur = item
            .get("duration")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as f32;
        let cover_url = item
            .get("album")
            .and_then(|a| a.get("cover_medium").or_else(|| a.get("cover")))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let preview_url = item
            .get("preview")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let full_title = if artist.is_empty() {
            title.clone()
        } else {
            format!("{artist} — {title}")
        };
        let search_dl = if artist.is_empty() {
            format!("ytsearch1:{title} audio")
        } else {
            format!("ytsearch1:{artist} - {title} audio")
        };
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

fn search_yt_dlp(query: &str, source: OnlineSource) -> Result<Vec<OnlineTrack>, String> {
    let en = crate::ui::is_en_global();
    let prefix = match source {
        OnlineSource::YouTube => format!("ytsearch6:{query}"),
        OnlineSource::SoundCloud => format!("scsearch6:{query}"),
        OnlineSource::Mp3Catalog => return Ok(Vec::new()),
    };
    let mut cmd = Command::new("yt-dlp");
    cmd.args(["--dump-json", "--flat-playlist", "--no-warnings", &prefix])
        .creation_flags(CREATE_NO_WINDOW);
    let output = cmd
        .output()
        .map_err(|e| if en { format!("Failed to start yt-dlp: {e}") } else { format!("Не удалось запустить yt-dlp: {e}") })?;
    if !output.status.success() && output.stdout.is_empty() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(err
            .lines()
            .next()
            .unwrap_or(if en { "yt-dlp search error" } else { "Ошибка поиска yt-dlp" })
            .to_string());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let id = v
            .get("id")
            .and_then(|x| x.as_str().map(|s| s.to_string()).or_else(|| x.as_u64().map(|n| n.to_string())))
            .unwrap_or_else(|| format!("{}", out.len()));
        let title = v
            .get("title")
            .and_then(|x| x.as_str())
            .unwrap_or(if en { "Untitled" } else { "Без названия" })
            .to_string();
        let artist = v
            .get("uploader")
            .or_else(|| v.get("channel"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let dur = v.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
        let page_url = v
            .get("webpage_url")
            .or_else(|| v.get("url"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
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
        if cover_url.is_empty() && source == OnlineSource::YouTube && !id.is_empty() {
            cover_url = format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg");
        }
        let full_title = if artist.is_empty() || title.contains(&artist) {
            title.clone()
        } else {
            format!("{artist} — {title}")
        };
        if !page_url.is_empty() {
            out.push(OnlineTrack {
                uid: format!("{}_{}", source.short_tag(), id),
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
    }
    Ok(out)
}

fn fetch_cover_bgra(url: &str) -> Option<(u32, u32, Vec<u8>)> {
    let resp = ureq::get(url)
        .timeout(std::time::Duration::from_secs(7))
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    use std::io::Read;
    resp.into_reader().take(2 * 1024 * 1024).read_to_end(&mut bytes).ok()?;
    metadata::decode_cover_bgra(&bytes, 128)
}

pub fn spawn_prepare_preview(
    track: OnlineTrack,
    tx: Sender<OnlineEvent>,
    hwnd_raw: usize,
    msg_id: u32,
) {
    thread::spawn(move || {
        let res = prepare_preview_sync(&track);
        let _ = tx.send(OnlineEvent::PreviewReady {
            uid: track.uid,
            path: res,
            auto_play: true,
        });
        wake_ui(hwnd_raw, msg_id);
    });
}

fn prepare_preview_sync(track: &OnlineTrack) -> Result<PathBuf, String> {
    let en = crate::ui::is_en_global();
    let dir = std::env::temp_dir().join("derzan_previews");
    let _ = std::fs::create_dir_all(&dir);
    let safe = sanitize_filename(&track.uid);
    let mp3_path = dir.join(format!("{safe}.mp3"));
    if mp3_path.exists() && std::fs::metadata(&mp3_path).map(|m| m.len() > 2048).unwrap_or(false) {
        return Ok(mp3_path);
    }
    if let Some(ref p_url) = track.preview_url {
        let resp = ureq::get(p_url)
            .timeout(std::time::Duration::from_secs(10))
            .call()
            .map_err(|e| if en { format!("Preview download error: {e}") } else { format!("Ошибка загрузки превью: {e}") })?;
        let mut bytes = Vec::new();
        use std::io::Read;
        resp.into_reader()
            .take(8 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .map_err(|e| if en { format!("Preview read error: {e}") } else { format!("Ошибка чтения превью: {e}") })?;
        std::fs::write(&mp3_path, &bytes)
            .map_err(|e| if en { format!("Write error: {e}") } else { format!("Ошибка записи: {e}") })?;
        return Ok(mp3_path);
    }

    let tpl = dir.join(format!("{safe}.%(ext)s"));
    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "-x",
        "--audio-format",
        "mp3",
        "--audio-quality",
        "5",
        "--no-playlist",
        "--no-warnings",
        "-o",
        &tpl.to_string_lossy(),
        &track.page_url,
    ])
    .creation_flags(CREATE_NO_WINDOW);
    let output = cmd
        .output()
        .map_err(|e| if en { format!("yt-dlp preview: {e}") } else { format!("yt-dlp превью: {e}") })?;
    if mp3_path.exists() {
        Ok(mp3_path)
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        Err(err
            .lines()
            .next()
            .unwrap_or(if en { "Failed to prepare preview" } else { "Не удалось подготовить превью" })
            .to_string())
    }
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
        let res = download_track_sync(&track, &library_dir);
        if let (Ok(ref mp3_path), Some(ref lrc_raw)) = (&res, &attached_lrc) {
            let _ = crate::lyrics::save_lyrics_lrc(mp3_path, lrc_raw);
        }
        let _ = tx.send(OnlineEvent::Downloaded {
            uid: track.uid,
            result: res,
        });
        wake_ui(hwnd_raw, msg_id);
    });
}

fn download_track_sync(track: &OnlineTrack, library_dir: &Path) -> Result<PathBuf, String> {
    let _ = std::fs::create_dir_all(library_dir);
    let base_name = sanitize_filename(&track.full_title);
    let out_mp3 = library_dir.join(format!("{base_name}.mp3"));
    let tpl = library_dir.join(format!("{base_name}.%(ext)s"));

    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "-x",
        "--audio-format",
        "mp3",
        "--audio-quality",
        "0",
        "--embed-thumbnail",
        "--add-metadata",
        "--no-playlist",
        "--no-warnings",
        "-o",
        &tpl.to_string_lossy(),
        &track.page_url,
    ])
    .creation_flags(CREATE_NO_WINDOW);
    let en = crate::ui::is_en_global();
    let output = cmd
        .output()
        .map_err(|e| if en { format!("Failed to start yt-dlp: {e}") } else { format!("Не удалось запустить yt-dlp: {e}") })?;
    if out_mp3.exists() {
        Ok(out_mp3)
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        Err(err
            .lines()
            .next()
            .unwrap_or(if en { "Failed to download track" } else { "Не удалось скачать трек" })
            .to_string())
    }
}

fn check_exists_in_library(library_dir: &Path, full_title: &str) -> bool {
    let base_name = sanitize_filename(full_title);
    library_dir.join(format!("{base_name}.mp3")).exists()
}

fn parse_spotify_kind_id(url: &str) -> Option<(&'static str, String)> {
    for kind in ["playlist", "album", "track"] {
        let pat = format!("/{kind}/");
        if let Some(pos) = url.find(&pat) {
            let rest = &url[pos + pat.len()..];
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
    let (kind, id) = parse_spotify_kind_id(url).ok_or_else(|| {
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
        .timeout(std::time::Duration::from_secs(15))
        .call()
        .map_err(|e| if en { format!("Spotify load error: {e}") } else { format!("Ошибка загрузки Spotify: {e}") })?;
    let html = resp
        .into_string()
        .map_err(|e| if en { format!("Spotify response read error: {e}") } else { format!("Ошибка чтения ответа Spotify: {e}") })?;

    let marker = "id=\"__NEXT_DATA__\"";
    let start_pos = html.find(marker).ok_or_else(|| {
        if en {
            "Spotify returned no track data (playlist may be private)".to_string()
        } else {
            "Spotify не вернул данные треков (возможно приватный)".to_string()
        }
    })?;
    let gt_pos = html[start_pos..]
        .find('>')
        .map(|o| start_pos + o + 1)
        .ok_or_else(|| if en { "Invalid Spotify HTML".to_string() } else { "Некорректный HTML Spotify".to_string() })?;
    let end_pos = html[gt_pos..]
        .find("</script>")
        .map(|o| gt_pos + o)
        .ok_or_else(|| if en { "__NEXT_DATA__ closing tag not found".to_string() } else { "Не найден конец __NEXT_DATA__".to_string() })?;

    let v: serde_json::Value = serde_json::from_str(&html[gt_pos..end_pos])
        .map_err(|e| if en { format!("Spotify JSON error: {e}") } else { format!("Ошибка JSON Spotify: {e}") })?;
    let entity = &v["props"]["pageProps"]["state"]["data"]["entity"];
    if entity.is_null() {
        return Err(if en {
            "Spotify playlist or track not found".to_string()
        } else {
            "Плейлист или трек Spotify не найден".to_string()
        });
    }

    let pl_name = entity
        .get("name")
        .or_else(|| entity.get("title"))
        .and_then(|x| x.as_str())
        .unwrap_or("Spotify")
        .replace('\u{00A0}', " ");

    let mut tracks = Vec::new();
    if let Some(arr) = entity.get("trackList").and_then(|x| x.as_array()) {
        for (idx, item) in arr.iter().enumerate() {
            let title = item
                .get("title")
                .and_then(|x| x.as_str())
                .unwrap_or(if en { "Untitled" } else { "Без названия" })
                .replace('\u{00A0}', " ")
                .trim()
                .to_string();
            let artist = item
                .get("subtitle")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .replace('\u{00A0}', " ")
                .trim()
                .to_string();
            let dur = item
                .get("duration")
                .and_then(|x| x.as_f64())
                .map(|ms| (ms / 1000.0) as f32)
                .unwrap_or(0.0);
            let full_title = if artist.is_empty() {
                title.clone()
            } else {
                format!("{artist} — {title}")
            };
            let fallback_search = if artist.is_empty() {
                format!("ytsearch1:{title} audio")
            } else {
                format!("ytsearch1:{artist} - {title} audio")
            };
            let status = if check_exists_in_library(library_dir, &full_title) {
                ImportItemStatus::AlreadyExists
            } else {
                ImportItemStatus::Pending
            };
            tracks.push(ImportTrack {
                idx,
                title,
                artist,
                full_title,
                duration_secs: dur,
                download_url: String::new(),
                fallback_search,
                status,
                error: None,
            });
        }
    } else if kind == "track" {
        let title = entity
            .get("name")
            .or_else(|| entity.get("title"))
            .and_then(|x| x.as_str())
            .unwrap_or(if en { "Untitled" } else { "Без названия" })
            .replace('\u{00A0}', " ")
            .trim()
            .to_string();
        let artist = if let Some(arr) = entity.get("artists").and_then(|x| x.as_array()) {
            arr.iter()
                .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
                .collect::<Vec<_>>()
                .join(", ")
                .replace('\u{00A0}', " ")
        } else {
            entity
                .get("subtitle")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .replace('\u{00A0}', " ")
        };
        let dur = entity
            .get("duration")
            .and_then(|x| x.as_f64())
            .map(|ms| (ms / 1000.0) as f32)
            .unwrap_or(0.0);
        let full_title = if artist.is_empty() {
            title.clone()
        } else {
            format!("{artist} — {title}")
        };
        let fallback_search = if artist.is_empty() {
            format!("ytsearch1:{title} audio")
        } else {
            format!("ytsearch1:{artist} - {title} audio")
        };
        let status = if check_exists_in_library(library_dir, &full_title) {
            ImportItemStatus::AlreadyExists
        } else {
            ImportItemStatus::Pending
        };
        tracks.push(ImportTrack {
            idx: 0,
            title,
            artist,
            full_title,
            duration_secs: dur,
            download_url: String::new(),
            fallback_search,
            status,
            error: None,
        });
    }

    if tracks.is_empty() {
        return Err(if en {
            "No tracks found in this Spotify link".to_string()
        } else {
            "В Spotify-ссылке не найдено ни одного трека".to_string()
        });
    }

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
) -> Result<ImportPlaylist, String> {
    let en = crate::ui::is_en_global();
    let mut cmd = Command::new("yt-dlp");
    cmd.args(["--flat-playlist", "--dump-json", "--no-warnings", url])
        .creation_flags(CREATE_NO_WINDOW);
    let output = cmd
        .output()
        .map_err(|e| if en { format!("Failed to start yt-dlp: {e}") } else { format!("Не удалось запустить yt-dlp: {e}") })?;

    let text = String::from_utf8_lossy(&output.stdout);
    let mut tracks = Vec::new();
    let mut playlist_name = String::new();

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
            .unwrap_or(if en { "Untitled" } else { "Без названия" })
            .trim()
            .to_string();
        let artist = v
            .get("artist")
            .or_else(|| v.get("uploader"))
            .or_else(|| v.get("channel"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let dur = v.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
        let webpage_url = v
            .get("webpage_url")
            .or_else(|| v.get("url"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();

        let full_title = if artist.is_empty() || title.contains(&artist) {
            title.clone()
        } else {
            format!("{artist} — {title}")
        };

        let fallback_search = match platform {
            ImportPlatform::SoundCloud => format!("scsearch1:{full_title}"),
            _ => {
                if artist.is_empty() {
                    format!("ytsearch1:{title} audio")
                } else {
                    format!("ytsearch1:{artist} - {title} audio")
                }
            }
        };

        let status = if check_exists_in_library(library_dir, &full_title) {
            ImportItemStatus::AlreadyExists
        } else {
            ImportItemStatus::Pending
        };

        tracks.push(ImportTrack {
            idx: tracks.len(),
            title,
            artist,
            full_title,
            duration_secs: dur,
            download_url: webpage_url,
            fallback_search,
            status,
            error: None,
        });
    }

    if tracks.is_empty() {
        let err_raw = String::from_utf8_lossy(&output.stderr);
        if platform == ImportPlatform::YandexMusic {
            return Err(if en {
                format!(
                    "Yandex Music rejected the request or playlist is private ({})",
                    err_raw.lines().next().unwrap_or("access denied / 451")
                )
            } else {
                format!(
                    "Яндекс Музыка отклонила запрос или плейлист приватный ({})",
                    err_raw.lines().next().unwrap_or("ошибка доступа / 451")
                )
            });
        }
        return Err(err_raw
            .lines()
            .next()
            .unwrap_or(if en {
                "Failed to fetch tracks from link"
            } else {
                "Не удалось получить треки по ссылке"
            })
            .to_string());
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
            ImportPlatform::YandexMusic => if en { "Yandex Music".to_string() } else { "Яндекс Музыка".to_string() },
        };
    }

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
    library_dir: &Path,
) -> ImportTrack {
    let full_title = if artist.is_empty() || title.contains(&artist) {
        title.clone()
    } else {
        format!("{artist} — {title}")
    };
    let fallback_search = if artist.is_empty() {
        format!("ytsearch1:{title} audio")
    } else {
        format!("ytsearch1:{artist} - {title} audio")
    };
    let status = if check_exists_in_library(library_dir, &full_title) {
        ImportItemStatus::AlreadyExists
    } else {
        ImportItemStatus::Pending
    };
    ImportTrack {
        idx,
        title,
        artist,
        full_title,
        duration_secs,
        download_url,
        fallback_search,
        status,
        error: None,
    }
}

fn parse_iso8601_duration_secs(s: &str) -> f32 {
    let s = s.trim();
    if !s.starts_with('P') {
        return s.parse::<f32>().unwrap_or(0.0).max(0.0);
    }
    let Some(t_pos) = s.find('T') else {
        return 0.0;
    };
    let mut total = 0.0f32;
    let mut num = String::new();
    for ch in s[t_pos + 1..].chars() {
        if ch.is_ascii_digit() || ch == '.' {
            num.push(ch);
        } else {
            let val = num.parse::<f32>().unwrap_or(0.0);
            num.clear();
            match ch {
                'H' => total += val * 3600.0,
                'M' => total += val * 60.0,
                'S' => total += val,
                _ => {}
            }
        }
    }
    total.max(0.0)
}

fn fetch_html_page(url: &str) -> Result<String, String> {
    let en = crate::ui::is_en_global();
    let resp = ureq::get(url)
        .set(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36",
        )
        .set("Accept-Language", "en-US,en;q=0.9")
        .timeout(std::time::Duration::from_secs(15))
        .call()
        .map_err(|e| {
            if en {
                format!("Network error: {e}")
            } else {
                format!("Ошибка сети: {e}")
            }
        })?;
    resp.into_string().map_err(|e| {
        if en {
            format!("Response read error: {e}")
        } else {
            format!("Ошибка чтения ответа: {e}")
        }
    })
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
    let pat1 = format!("id=\"{id_name}\"");
    let pat2 = format!("id='{id_name}'");
    let pos = html.find(&pat1).or_else(|| html.find(&pat2))?;
    let gt = html[pos..].find('>')? + pos + 1;
    let end = html[gt..].find("</script>")? + gt;
    serde_json::from_str(html[gt..end].trim()).ok()
}

fn json_ld_artist_name(v: &serde_json::Value) -> String {
    if let Some(a) = v.get("byArtist").or_else(|| v.get("artist")) {
        if let Some(s) = a.as_str() {
            return s.trim().to_string();
        }
        if let Some(s) = a.get("name").and_then(|x| x.as_str()) {
            return s.trim().to_string();
        }
        if let Some(arr) = a.as_array() {
            let names: Vec<&str> = arr
                .iter()
                .filter_map(|x| x.as_str().or_else(|| x.get("name").and_then(|n| n.as_str())))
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
    seen: &mut std::collections::HashSet<(String, String)>,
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
    let ty = obj
        .get("@type")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if (ty.contains("playlist") || ty.contains("album")) && pl_name.is_empty() {
        if let Some(n) = obj.get("name").and_then(|x| x.as_str()) {
            let tr = n.trim();
            if !tr.is_empty() {
                *pl_name = tr.to_string();
            }
        }
    }
    let album_artist = json_ld_artist_name(node);
    if let Some(list) = obj
        .get("track")
        .or_else(|| obj.get("tracks"))
        .and_then(|x| x.as_array())
    {
        for item in list {
            let inner = item.get("item").unwrap_or(item);
            let title = inner
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if title.is_empty() {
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
                        .or_else(|| x.as_f64().map(|n| n as f32))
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
                    library_dir,
                ));
            }
        }
    } else if ty.contains("musicrecording") {
        let title = obj
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if !title.is_empty() {
            if pl_name.is_empty() {
                *pl_name = title.clone();
            }
            let dur = obj
                .get("duration")
                .and_then(|x| {
                    x.as_str()
                        .map(parse_iso8601_duration_secs)
                        .or_else(|| x.as_f64().map(|n| n as f32))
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
    let mut seen = std::collections::HashSet::new();
    for b in blocks {
        collect_json_ld_node(b, &mut pl_name, &mut tracks, &mut seen, library_dir);
    }
    if tracks.is_empty() {
        return None;
    }
    if pl_name.is_empty() {
        pl_name = default_name.to_string();
    }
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

fn extract_apple_numeric_id(url: &str) -> Option<(bool, String)> {
    if let Some(i_param) = extract_query_param(url, "i") {
        let digits: String = i_param.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return Some((true, digits));
        }
    }
    let path_only = url.split('?').next().unwrap_or(url).split('#').next().unwrap_or(url);
    let last_seg = path_only.trim_end_matches('/').rsplit('/').next()?;
    let digits: String = last_seg.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 4 && digits.len() == last_seg.len() {
        let is_song = url.to_ascii_lowercase().contains("/song/");
        Some((is_song, digits))
    } else {
        None
    }
}

fn collect_apple_server_tracks(
    v: &serde_json::Value,
    pl_name: &mut String,
    tracks: &mut Vec<ImportTrack>,
    seen: &mut std::collections::HashSet<(String, String)>,
    library_dir: &Path,
) {
    match v {
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_apple_server_tracks(item, pl_name, tracks, seen, library_dir);
            }
        }
        serde_json::Value::Object(obj) => {
            if pl_name.is_empty() {
                if let Some(seo) = obj.get("seoData").and_then(|s| s.get("title").or_else(|| s.get("name"))).and_then(|x| x.as_str()) {
                    if !seo.trim().is_empty() {
                        *pl_name = seo.trim().to_string();
                    }
                }
            }
            if let Some(attrs) = obj.get("attributes").and_then(|a| a.as_object()) {
                let kind = obj.get("type").and_then(|t| t.as_str()).unwrap_or("");
                let name = attrs.get("name").and_then(|n| n.as_str()).unwrap_or("").trim();
                let artist = attrs.get("artistName").and_then(|n| n.as_str()).unwrap_or("").trim();
                let dur = attrs
                    .get("durationInMillis")
                    .and_then(|d| d.as_f64())
                    .map(|ms| (ms / 1000.0) as f32)
                    .unwrap_or(0.0);
                if !name.is_empty() && !artist.is_empty() && (kind == "songs" || kind == "library-songs" || attrs.contains_key("durationInMillis")) {
                    let key = (artist.to_lowercase(), name.to_lowercase());
                    if seen.insert(key) {
                        tracks.push(make_import_track(
                            tracks.len(),
                            name.to_string(),
                            artist.to_string(),
                            dur,
                            String::new(),
                            library_dir,
                        ));
                    }
                }
            }
            let title_opt = obj.get("title").and_then(|x| x.as_str()).map(|s| s.trim());
            let artist_opt = obj
                .get("artistName")
                .and_then(|x| x.as_str())
                .map(|s| s.trim())
                .or_else(|| {
                    obj.get("subtitleLinks")
                        .and_then(|x| x.as_array())
                        .and_then(|a| a.first())
                        .and_then(|item| item.get("title"))
                        .and_then(|t| t.as_str())
                        .map(|s| s.trim())
                });
            if let (Some(title), Some(artist)) = (title_opt, artist_opt) {
                if !title.is_empty() && !artist.is_empty() && (obj.contains_key("duration") || obj.contains_key("trackNumber") || obj.contains_key("contentDescriptor")) {
                    let dur = obj
                        .get("duration")
                        .and_then(|x| x.as_f64())
                        .map(|d| if d > 2000.0 { (d / 1000.0) as f32 } else { d as f32 })
                        .unwrap_or(0.0);
                    let key = (artist.to_lowercase(), title.to_lowercase());
                    if seen.insert(key) {
                        tracks.push(make_import_track(
                            tracks.len(),
                            title.to_string(),
                            artist.to_string(),
                            dur,
                            String::new(),
                            library_dir,
                        ));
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
        if let Some((_is_song, id)) = extract_apple_numeric_id(url) {
            let api_url = format!("https://itunes.apple.com/lookup?id={id}&entity=song&limit=200");
            if let Ok(resp) = ureq::get(&api_url).timeout(std::time::Duration::from_secs(12)).call() {
                if let Ok(val) = resp.into_json::<serde_json::Value>() {
                    if let Some(arr) = val.get("results").and_then(|x| x.as_array()) {
                        let mut pl_name = String::new();
                        let mut tracks = Vec::new();
                        for item in arr {
                            let wt = item.get("wrapperType").and_then(|x| x.as_str()).unwrap_or("");
                            if wt == "collection" && pl_name.is_empty() {
                                if let Some(cn) = item.get("collectionName").and_then(|x| x.as_str()) {
                                    pl_name = cn.trim().to_string();
                                }
                            } else if wt == "track" || item.get("kind").and_then(|x| x.as_str()) == Some("song") {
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
                                    .map(|ms| (ms / 1000.0) as f32)
                                    .unwrap_or(0.0);
                                tracks.push(make_import_track(
                                    tracks.len(),
                                    title,
                                    artist,
                                    dur,
                                    String::new(),
                                    library_dir,
                                ));
                            }
                        }
                        if !tracks.is_empty() {
                            if pl_name.is_empty() {
                                pl_name = tracks[0].title.clone();
                            }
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
    if let Some(pl) = parse_json_ld_tracks(&blocks, ImportPlatform::AppleMusic, "Apple Music", library_dir) {
        return Ok(pl);
    }

    if let Some(server_data) = extract_script_json_by_id(&html, "serialized-server-data") {
        let mut pl_name = String::new();
        let mut tracks = Vec::new();
        let mut seen = std::collections::HashSet::new();
        collect_apple_server_tracks(&server_data, &mut pl_name, &mut tracks, &mut seen, library_dir);
        if !tracks.is_empty() {
            if pl_name.is_empty() {
                pl_name = "Apple Music".to_string();
            }
            return Ok(ImportPlaylist {
                platform: ImportPlatform::AppleMusic,
                name: pl_name,
                tracks,
            });
        }
    }

    Err(if en {
        "Could not extract tracks from Apple Music (playlist may be private or region-locked)".to_string()
    } else {
        "Не удалось извлечь треки из Apple Music (возможно, плейлист приватный или недоступен)".to_string()
    })
}

fn parse_deezer_kind_id(url: &str) -> Option<(&'static str, String)> {
    for kind in ["playlist", "album", "track"] {
        let pat = format!("/{kind}/");
        if let Some(pos) = url.find(&pat) {
            let rest = &url[pos + pat.len()..];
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
    let low = url.to_ascii_lowercase();
    if low.contains("deezer.page.link") || low.contains("dzr.page.link") {
        if let Ok(resp) = ureq::get(url)
            .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .timeout(std::time::Duration::from_secs(10))
            .call()
        {
            resolved = resp.get_url().to_string();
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
        .timeout(std::time::Duration::from_secs(12))
        .call()
        .map_err(|e| if en { format!("Deezer network error: {e}") } else { format!("Ошибка сети Deezer: {e}") })?;
    let val: serde_json::Value = resp
        .into_json()
        .map_err(|e| if en { format!("Deezer JSON error: {e}") } else { format!("Ошибка JSON Deezer: {e}") })?;
    if let Some(err_msg) = val.get("error").and_then(|e| e.get("message")).and_then(|m| m.as_str()) {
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
        let dur = val.get("duration").and_then(|d| d.as_f64()).unwrap_or(0.0) as f32;
        if !pl_name.is_empty() {
            tracks.push(make_import_track(
                0,
                pl_name.clone(),
                fallback_artist,
                dur,
                String::new(),
                library_dir,
            ));
        }
    } else {
        let mut items = val
            .get("tracks")
            .and_then(|t| t.get("data"))
            .and_then(|d| d.as_array())
            .cloned()
            .unwrap_or_default();
        if kind == "playlist" {
            let nb = val.get("nb_tracks").and_then(|n| n.as_u64()).unwrap_or(0) as usize;
            if items.is_empty() || (nb > items.len() && items.len() < 200) {
                let tr_url = format!("https://api.deezer.com/playlist/{id}/tracks?limit=200");
                if let Ok(r2) = ureq::get(&tr_url).timeout(std::time::Duration::from_secs(12)).call() {
                    if let Ok(v2) = r2.into_json::<serde_json::Value>() {
                        if let Some(arr2) = v2.get("data").and_then(|d| d.as_array()) {
                            if arr2.len() > items.len() {
                                items = arr2.clone();
                            }
                        }
                    }
                }
            }
        }
        for item in items {
            let title = item.get("title").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            if title.is_empty() {
                continue;
            }
            let artist = item
                .get("artist")
                .and_then(|a| a.get("name"))
                .and_then(|x| x.as_str())
                .unwrap_or(&fallback_artist)
                .trim()
                .to_string();
            let dur = item.get("duration").and_then(|d| d.as_f64()).unwrap_or(0.0) as f32;
            tracks.push(make_import_track(
                tracks.len(),
                title,
                artist,
                dur,
                String::new(),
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
    Ok(ImportPlaylist {
        platform: ImportPlatform::Deezer,
        name: pl_name,
        tracks,
    })
}

fn fetch_tidal_import(url: &str, library_dir: &Path) -> Result<ImportPlaylist, String> {
    if let Ok(html) = fetch_html_page(url) {
        let blocks = extract_json_ld_blocks(&html);
        if let Some(pl) = parse_json_ld_tracks(&blocks, ImportPlatform::Tidal, "Tidal", library_dir) {
            return Ok(pl);
        }
    }
    for kind in ["playlist", "album", "track"] {
        let pat = format!("/{kind}/");
        if let Some(pos) = url.find(&pat) {
            let rest = &url[pos + pat.len()..];
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            if !id.is_empty() {
                let embed = format!("https://embed.tidal.com/{kind}s/{id}");
                if let Ok(html) = fetch_html_page(&embed) {
                    let blocks = extract_json_ld_blocks(&html);
                    if let Some(pl) = parse_json_ld_tracks(&blocks, ImportPlatform::Tidal, "Tidal", library_dir) {
                        return Ok(pl);
                    }
                }
            }
        }
    }
    fetch_ytdlp_import(url, ImportPlatform::Tidal, library_dir)
}

fn fetch_amazon_music_import(url: &str, library_dir: &Path) -> Result<ImportPlaylist, String> {
    let en = crate::ui::is_en_global();
    let html = fetch_html_page(url)?;
    let blocks = extract_json_ld_blocks(&html);
    if let Some(pl) = parse_json_ld_tracks(&blocks, ImportPlatform::AmazonMusic, "Amazon Music", library_dir) {
        return Ok(pl);
    }
    Err(if en {
        "Could not load Amazon Music tracks (playlist may be private or region-locked)".to_string()
    } else {
        "Не удалось загрузить треки из Amazon Music (возможно, плейлист приватный или недоступен)".to_string()
    })
}

pub fn spawn_fetch_import_playlist(
    url: String,
    library_dir: PathBuf,
    tx: Sender<OnlineEvent>,
    hwnd_raw: usize,
    msg_id: u32,
) {
    thread::spawn(move || {
        let trimmed = url.trim().to_string();
        let low = trimmed.to_ascii_lowercase();
        let res = if low.contains("spotify.com") {
            fetch_spotify_import(&trimmed, &library_dir)
        } else if low.contains("music.apple.com") || low.contains("itunes.apple.com") {
            fetch_apple_music_import(&trimmed, &library_dir)
        } else if low.contains("deezer.com") || low.contains("deezer.page.link") || low.contains("dzr.page.link") {
            fetch_deezer_import(&trimmed, &library_dir)
        } else if low.contains("music.youtube.com") || low.contains("youtube.com") || low.contains("youtu.be") {
            fetch_ytdlp_import(&trimmed, ImportPlatform::YouTubeMusic, &library_dir)
        } else if low.contains("tidal.com") {
            fetch_tidal_import(&trimmed, &library_dir)
        } else if low.contains("bandcamp.com") {
            fetch_ytdlp_import(&trimmed, ImportPlatform::Bandcamp, &library_dir)
        } else if low.contains("music.amazon.") {
            fetch_amazon_music_import(&trimmed, &library_dir)
        } else if low.contains("soundcloud.com") {
            fetch_ytdlp_import(&trimmed, ImportPlatform::SoundCloud, &library_dir)
        } else if low.contains("music.yandex.") {
            fetch_ytdlp_import(&trimmed, ImportPlatform::YandexMusic, &library_dir)
        } else {
            let msg = if crate::ui::is_en_global() {
                "Paste a link from Apple Music, Spotify, YouTube Music, Deezer, Tidal, SoundCloud, Bandcamp, Amazon Music, or Yandex Music"
            } else {
                "Вставьте ссылку из Apple Music, Spotify, YouTube Music, Deezer, Tidal, SoundCloud, Bandcamp, Amazon Music или Яндекс Музыки"
            };
            Err(msg.to_string())
        };
        let _ = tx.send(OnlineEvent::ImportListReady { result: res });
        wake_ui(hwnd_raw, msg_id);
    });
}

fn download_with_ytdlp_target(
    target: &str,
    base_name: &str,
    library_dir: &Path,
) -> Result<PathBuf, String> {
    let out_mp3 = library_dir.join(format!("{base_name}.mp3"));
    let tpl = library_dir.join(format!("{base_name}.%(ext)s"));

    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "-x",
        "--audio-format",
        "mp3",
        "--audio-quality",
        "0",
        "--embed-thumbnail",
        "--add-metadata",
        "--no-playlist",
        "--no-warnings",
        "-o",
        &tpl.to_string_lossy(),
        target,
    ])
    .creation_flags(CREATE_NO_WINDOW);
    let en = crate::ui::is_en_global();
    let output = cmd
        .output()
        .map_err(|e| if en { format!("yt-dlp error: {e}") } else { format!("Ошибка yt-dlp: {e}") })?;
    if out_mp3.exists() {
        Ok(out_mp3)
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        Err(err
            .lines()
            .next()
            .unwrap_or(if en { "Failed to download" } else { "Не удалось скачать" })
            .to_string())
    }
}

fn download_import_track_sync(track: &ImportTrack, library_dir: &Path) -> Result<PathBuf, String> {
    let _ = std::fs::create_dir_all(library_dir);
    let base_name = sanitize_filename(&track.full_title);
    let out_mp3 = library_dir.join(format!("{base_name}.mp3"));
    if out_mp3.exists() {
        return Ok(out_mp3);
    }
    if !track.download_url.is_empty() {
        if let Ok(path) = download_with_ytdlp_target(&track.download_url, &base_name, library_dir) {
            return Ok(path);
        }
    }
    download_with_ytdlp_target(&track.fallback_search, &base_name, library_dir)
}

pub fn spawn_import_download(
    tracks: Vec<ImportTrack>,
    library_dir: PathBuf,
    cancel: Arc<AtomicBool>,
    tx: Sender<OnlineEvent>,
    hwnd_raw: usize,
    msg_id: u32,
) {
    thread::spawn(move || {
        for tr in tracks {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if matches!(
                tr.status,
                ImportItemStatus::AlreadyExists | ImportItemStatus::Done
            ) {
                continue;
            }
            let _ = tx.send(OnlineEvent::ImportTrackUpdate {
                idx: tr.idx,
                status: ImportItemStatus::Downloading,
                error: None,
                saved_path: None,
            });
            wake_ui(hwnd_raw, msg_id);

            match download_import_track_sync(&tr, &library_dir) {
                Ok(path) => {
                    let _ = tx.send(OnlineEvent::ImportTrackUpdate {
                        idx: tr.idx,
                        status: ImportItemStatus::Done,
                        error: None,
                        saved_path: Some(path),
                    });
                }
                Err(err) => {
                    let _ = tx.send(OnlineEvent::ImportTrackUpdate {
                        idx: tr.idx,
                        status: ImportItemStatus::Failed,
                        error: Some(err),
                        saved_path: None,
                    });
                }
            }
            wake_ui(hwnd_raw, msg_id);
        }

        let _ = tx.send(OnlineEvent::ImportBatchFinished);
        wake_ui(hwnd_raw, msg_id);
    });
}
