use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const MARKER_INSTRUMENTAL: &str = "[derzan:instrumental]";
const MARKER_NONE: &str = "[derzan:none]";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_secs: Option<f32>,
    #[serde(default)]
    pub end_secs: Option<f32>,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LyricsData {
    pub synced: bool,
    #[serde(default)]
    pub instrumental: bool,
    #[serde(default)]
    pub hold_secs: Option<f32>,
    pub lines: Vec<LyricLine>,
}

#[derive(Clone, Debug)]
pub struct LyricsCandidate {
    #[allow(dead_code)]
    pub id: u64,
    pub track_name: String,
    pub artist_name: String,
    pub duration_secs: f32,
    pub synced: bool,
    pub raw_lrc: String,
    pub preview: String,
}

#[derive(Deserialize)]
struct LrcLibItem {
    id: Option<u64>,
    #[serde(rename = "trackName")]
    track_name: Option<String>,
    #[serde(rename = "artistName")]
    artist_name: Option<String>,
    duration: Option<f32>,
    instrumental: Option<bool>,
    #[serde(rename = "syncedLyrics")]
    synced_lyrics: Option<String>,
    #[serde(rename = "plainLyrics")]
    plain_lyrics: Option<String>,
}

#[derive(Deserialize)]
struct LyricsOvhResp {
    lyrics: Option<String>,
}

#[derive(Deserialize)]
struct NetEaseArtist {
    name: Option<String>,
}

#[derive(Deserialize)]
struct NetEaseSong {
    id: Option<u64>,
    name: Option<String>,
    duration: Option<f32>,
    artists: Option<Vec<NetEaseArtist>>,
}

#[derive(Deserialize)]
struct NetEaseSearchResult {
    songs: Option<Vec<NetEaseSong>>,
}

#[derive(Deserialize)]
struct NetEaseSearchResp {
    result: Option<NetEaseSearchResult>,
}

#[derive(Deserialize)]
struct NetEaseLyricInner {
    lyric: Option<String>,
}

#[derive(Deserialize)]
struct NetEaseLyricResp {
    #[serde(rename = "pureMusic")]
    pure_music: Option<bool>,
    lrc: Option<NetEaseLyricInner>,
}

#[derive(Deserialize)]
struct QqSinger {
    name: Option<String>,
}

#[derive(Deserialize)]
struct QqSong {
    songmid: Option<String>,
    songname: Option<String>,
    interval: Option<f32>,
    singer: Option<Vec<QqSinger>>,
}

#[derive(Deserialize)]
struct QqSongList {
    list: Option<Vec<QqSong>>,
}

#[derive(Deserialize)]
struct QqSearchData {
    song: Option<QqSongList>,
}

#[derive(Deserialize)]
struct QqSearchResp {
    data: Option<QqSearchData>,
}

#[derive(Deserialize)]
struct QqLyricResp {
    lyric: Option<String>,
}

enum AutoLyricsResult {
    Found(String, LyricsData),
    Instrumental,
    NotFound,
    NetworkError,
}

fn is_placeholder_lyric_text(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    let low = t
        .trim_matches(|c: char| matches!(c, '[' | ']' | '(' | ')' | '♪' | '♫' | '-' | '.' | ' '))
        .to_lowercase();
    low.is_empty()
        || matches!(
            low.as_str(),
            "music"
                | "instrumental"
                | "applause"
                | "laughter"
                | "cheering"
                | "инструментал"
                | "музыка"
        )
}

fn has_meaningful_lyrics(data: &LyricsData) -> bool {
    let meaningful = data
        .lines
        .iter()
        .filter(|l| !is_placeholder_lyric_text(&l.text))
        .count();
    meaningful >= 2
}

fn has_any_meaningful_lyrics(data: &LyricsData) -> bool {
    data.lines
        .iter()
        .any(|l| !is_placeholder_lyric_text(&l.text))
}

fn decode_cp1251(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| {
            if b < 0x80 {
                b as char
            } else if (0xC0..=0xFF).contains(&b) {
                char::from_u32(0x0410 + (b - 0xC0) as u32).unwrap_or('?')
            } else {
                match b {
                    0xA8 => 'Ё',
                    0xB8 => 'ё',
                    0xAB => '«',
                    0xBB => '»',
                    0x96 => '–',
                    0x97 => '—',
                    0x85 => '…',
                    0xB9 => '№',
                    0xA0 => ' ',
                    0xAA => 'Є',
                    0xAF => 'Ї',
                    0xB2 => 'І',
                    0xB3 => 'і',
                    0xBA => 'є',
                    0xBF => 'ї',
                    _ => b as char,
                }
            }
        })
        .collect()
}

fn read_lrc_text(path: &Path) -> Result<String, std::io::Error> {
    let bytes = fs::read(path)?;
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return Ok(String::from_utf16_lossy(&u16s));
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return Ok(String::from_utf16_lossy(&u16s));
    }
    match String::from_utf8(bytes) {
        Ok(s) => Ok(s),
        Err(e) => Ok(decode_cp1251(e.as_bytes())),
    }
}

pub fn load_lyrics(
    track_path: &Path,
    artist: &str,
    title: &str,
    duration_secs: f32,
) -> Option<LyricsData> {
    let lrc_path = track_path.with_extension("lrc");
    if lrc_path.exists() {
        let Ok(raw) = read_lrc_text(&lrc_path) else {
            // Не перезаписываем существующий локальный файл при ошибке чтения/блокировке!
            return None;
        };
        let clean_raw = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
        let trimmed = clean_raw.trim();
        if trimmed.starts_with(MARKER_INSTRUMENTAL) {
            return Some(LyricsData {
                synced: false,
                instrumental: true,
                hold_secs: None,
                lines: Vec::new(),
            });
        }
        if trimmed.starts_with(MARKER_NONE) {
            return None;
        }
        let parsed = parse_lrc(clean_raw);
        if has_any_meaningful_lyrics(&parsed) {
            return Some(parsed);
        }
        // Если локальный файл пустой или содержит только заглушки вроде [MUSIC], пробуем найти заново
    }

    match auto_fetch_lyrics(artist, title, duration_secs) {
        AutoLyricsResult::Found(raw_text, data) => {
            let _ = save_lyrics_lrc(track_path, &raw_text);
            Some(data)
        }
        AutoLyricsResult::Instrumental => {
            let _ = save_lyrics_lrc(track_path, &format!("{MARKER_INSTRUMENTAL}\n"));
            Some(LyricsData {
                synced: false,
                instrumental: true,
                hold_secs: None,
                lines: Vec::new(),
            })
        }
        AutoLyricsResult::NotFound => {
            let _ = save_lyrics_lrc(track_path, &format!("{MARKER_NONE}\n"));
            None
        }
        AutoLyricsResult::NetworkError => None,
    }
}

pub fn save_lyrics_lrc(track_path: &Path, raw: &str) -> Result<(), String> {
    let lrc_path = track_path.with_extension("lrc");
    let pid = std::process::id();
    let tmp_name = format!(
        ".{}.tmp.{pid}",
        lrc_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("lyrics.lrc")
    );
    let tmp_path = lrc_path.with_file_name(tmp_name);
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp_path)?;
        use std::io::Write;
        f.write_all(raw.as_bytes())?;
        f.sync_all()?;
        drop(f);
        if lrc_path.exists() {
            let _ = fs::remove_file(&lrc_path);
        }
        fs::rename(&tmp_path, &lrc_path)
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        // Fallback на прямую запись, если rename не удался (например, из-за ограничений ФС)
        fs::write(&lrc_path, raw).map_err(|_| {
            if crate::ui::is_en_global() {
                format!("Failed to save .lrc: {e}")
            } else {
                format!("Не удалось сохранить .lrc: {e}")
            }
        })?;
    }
    Ok(())
}

pub fn delete_lyrics_lrc(track_path: &Path) {
    let lrc_path = track_path.with_extension("lrc");
    let _ = fs::write(&lrc_path, format!("{MARKER_NONE}\n"));
}

pub fn reset_lyrics_lrc(track_path: &Path) {
    let lrc_path = track_path.with_extension("lrc");
    if lrc_path.exists() {
        let _ = fs::remove_file(&lrc_path);
    }
}

fn strip_lrc_tags(line: &str) -> String {
    let mut rest = line.trim();
    while rest.starts_with('[') {
        if let Some(end) = rest.find(']') {
            rest = rest[end + 1..].trim_start();
        } else {
            break;
        }
    }
    rest.trim().to_string()
}

pub fn search_lyrics_candidates(query: &str) -> Result<Vec<LyricsCandidate>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(6))
        .build();
    let mut out = Vec::new();
    let mut next_id = 1_000_000_000u64;
    let mut any_net_ok = false;

    // 1. LRCLIB
    let lrclib_url = format!("https://lrclib.net/api/search?q={}", percent_encode(q));
    if let Ok(resp) = agent
        .get(&lrclib_url)
        .set("User-Agent", "DerzanSound/1.0")
        .call()
    {
        any_net_ok = true;
        if let Ok(items) = resp.into_json::<Vec<LrcLibItem>>() {
            for (idx, item) in items.into_iter().enumerate() {
                let mut chosen: Option<(String, LyricsData)> = None;
                if let Some(s) = item.synced_lyrics.filter(|s| !s.trim().is_empty()) {
                    let p = parse_lrc(&s);
                    if has_meaningful_lyrics(&p) {
                        chosen = Some((s, p));
                    }
                }
                if chosen.is_none() {
                    if let Some(pl) = item.plain_lyrics.filter(|s| !s.trim().is_empty()) {
                        let p = parse_lrc(&pl);
                        if has_meaningful_lyrics(&p) {
                            chosen = Some((pl, p));
                        }
                    }
                }
                let Some((raw_lrc, parsed)) = chosen else {
                    continue;
                };
                let preview_lines: Vec<String> = raw_lrc
                    .lines()
                    .map(strip_lrc_tags)
                    .filter(|l| !l.is_empty() && !is_placeholder_lyric_text(l))
                    .take(3)
                    .collect();
                if preview_lines.is_empty() {
                    continue;
                }
                let en = crate::ui::is_en_global();
                out.push(LyricsCandidate {
                    id: item.id.unwrap_or(idx as u64 + 1),
                    track_name: item.track_name.unwrap_or_else(|| {
                        if en { "Untitled".to_string() } else { "Без названия".to_string() }
                    }),
                    artist_name: format!(
                        "{} • LRCLIB",
                        item.artist_name.unwrap_or_else(|| {
                            if en { "Unknown".to_string() } else { "Неизвестный".to_string() }
                        })
                    ),
                    duration_secs: item
                        .duration
                        .filter(|d| d.is_finite())
                        .unwrap_or(0.0)
                        .max(0.0),
                    synced: parsed.synced,
                    raw_lrc,
                    preview: preview_lines.join(" / "),
                });
            }
        }
    }

    // 2. NetEase Cloud Music
    let ne_items = search_netease_candidates(&agent, q, 4);
    if !ne_items.is_empty() {
        any_net_ok = true;
    }
    for (title, artist, dur, raw_lrc) in ne_items {
        let parsed = parse_lrc(&raw_lrc);
        if !has_meaningful_lyrics(&parsed) {
            continue;
        }
        let preview_lines: Vec<String> = raw_lrc
            .lines()
            .map(strip_lrc_tags)
            .filter(|l| !l.is_empty() && !is_placeholder_lyric_text(l))
            .take(3)
            .collect();
        if preview_lines.is_empty() {
            continue;
        }
        next_id += 1;
        out.push(LyricsCandidate {
            id: next_id,
            track_name: title,
            artist_name: format!("{artist} • NetEase"),
            duration_secs: dur,
            synced: parsed.synced,
            raw_lrc,
            preview: preview_lines.join(" / "),
        });
    }

    // 3. QQ Music
    let qq_items = search_qq_candidates(&agent, q, 4);
    if !qq_items.is_empty() {
        any_net_ok = true;
    }
    for (title, artist, dur, raw_lrc) in qq_items {
        let parsed = parse_lrc(&raw_lrc);
        if !has_meaningful_lyrics(&parsed) {
            continue;
        }
        let preview_lines: Vec<String> = raw_lrc
            .lines()
            .map(strip_lrc_tags)
            .filter(|l| !l.is_empty() && !is_placeholder_lyric_text(l))
            .take(3)
            .collect();
        if preview_lines.is_empty() {
            continue;
        }
        next_id += 1;
        out.push(LyricsCandidate {
            id: next_id,
            track_name: title,
            artist_name: format!("{artist} • QQ Music"),
            duration_secs: dur,
            synced: parsed.synced,
            raw_lrc,
            preview: preview_lines.join(" / "),
        });
    }

    if out.is_empty() && !any_net_ok {
        return Err(if crate::ui::is_en_global() {
            "Network error while searching lyrics".to_string()
        } else {
            "Ошибка сети при поиске текстов".to_string()
        });
    }
    out.sort_by_key(|c| !c.synced);
    out.truncate(15);
    Ok(out)
}

fn normalize_unicode_compat(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let u = ch as u32;
        if ('\u{FF01}'..='\u{FF5E}').contains(&ch) {
            if let Some(mapped) = char::from_u32(u - 0xFEE0) {
                out.push(mapped);
            }
        } else if ch == '\u{3000}' {
            out.push(' ');
        } else if matches!(ch, '‐' | '‑' | '‒' | '―' | '﹣') {
            out.push('-');
        } else if matches!(ch, '‘' | '’' | '＇') {
            out.push('\'');
        } else if matches!(ch, '“' | '”' | '＂') {
            out.push('"');
        } else {
            let math_ranges = [
                0x1D400u32,
                0x1D468,
                0x1D5A0,
                0x1D5D4,
                0x1D608,
                0x1D63C,
                0x1D670,
            ];
            let mut pushed = false;
            for base in math_ranges {
                if u >= base && u < base + 52 {
                    let off = (u - base) as u8;
                    let ascii = if off < 26 { b'A' + off } else { b'a' + (off - 26) };
                    out.push(ascii as char);
                    pushed = true;
                    break;
                }
            }
            if !pushed {
                out.push(ch);
            }
        }
    }
    out
}

fn first_artist(raw_norm: &str) -> String {
    let mut best_end = raw_norm.len();
    let lower = raw_norm.to_ascii_lowercase();
    for sep in [",", "&", " feat", " ft.", " ft ", " x "] {
        if let Some(idx) = lower.find(sep) {
            if idx < best_end {
                best_end = idx;
            }
        }
    }
    clean_single_field(&raw_norm[..best_end])
}

fn primary_title(raw_norm: &str) -> String {
    let mut best_end = raw_norm.len();
    for sep in ['⧸', '/', '|'] {
        if let Some(idx) = raw_norm.find(sep) {
            if idx < best_end {
                best_end = idx;
            }
        }
    }
    clean_single_field(&raw_norm[..best_end])
}

fn split_artist_title_from_title(title: &str) -> Option<(String, String)> {
    let norm = normalize_unicode_compat(title);
    for sep in [" - ", " — ", " – ", " ⧸ ", "- ", " -"] {
        if let Some((a, t)) = norm.split_once(sep) {
            let ta = a.trim();
            let tt = t.trim();
            if ta.chars().count() < 2 || tt.chars().count() < 2 {
                continue;
            }
            let ca = clean_single_field(ta);
            let ct = clean_single_field(tt);
            if !ca.is_empty() && !ct.is_empty() {
                return Some((ta.to_string(), tt.to_string()));
            }
        }
    }
    None
}

fn clean_single_field(raw: &str) -> String {
    let norm = normalize_unicode_compat(raw);
    let mut out = String::with_capacity(norm.len());
    let mut paren_depth: i32 = 0;
    let mut bracket_depth: i32 = 0;
    let mut brace_depth: i32 = 0;

    for ch in norm.chars() {
        match ch {
            '(' => paren_depth += 1,
            ')' => {
                if paren_depth > 0 {
                    paren_depth -= 1;
                }
            }
            '[' => bracket_depth += 1,
            ']' => {
                if bracket_depth > 0 {
                    bracket_depth -= 1;
                }
            }
            '{' => brace_depth += 1,
            '}' => {
                if brace_depth > 0 {
                    brace_depth -= 1;
                }
            }
            '❀' | '★' | '☆' | '♪' | '♫' | '"' | '«' | '»' | '|' => {}
            '⧸' | '/' | '—' | '–' | '-' | '_' => out.push(' '),
            _ if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                if ch == '+' {
                    break;
                } else if ch.is_alphanumeric() || ch.is_whitespace() || ch == '\'' || ch == '’' {
                    out.push(ch);
                } else {
                    out.push(' ');
                }
            }
            _ => {}
        }
    }

    let collapsed = collapse_spaced_letters(&out);

    let words: Vec<&str> = collapsed
        .split_whitespace()
        .filter(|w| {
            let low = w.to_lowercase();
            !matches!(
                low.as_str(),
                "official"
                    | "audio"
                    | "video"
                    | "slowed"
                    | "reverb"
                    | "sped"
                    | "spedup"
                    | "speed"
                    | "up"
                    | "клип"
                    | "ft"
                    | "feat"
                    | "featuring"
                    | "prod"
                    | "original"
                    | "remix"
                    | "edit"
                    | "mix"
                    | "nightcore"
                    | "bass"
                    | "boosted"
                    | "lyrics"
                    | "lyric"
                    | "hd"
                    | "hq"
                    | "4k"
                    | "explicit"
                    | "clean"
                    | "instrumental"
                    | "hard"
                    | "version"
                    | "ver"
                    | "super"
                    | "tiktok"
                    | "mashup"
                    | "cover"
                    | "live"
                    | "acoustic"
                    | "visualizer"
                    | "mv"
                    | "clip"
                    | "музыка"
                    | "текст"
                    | "free"
                    | "type"
                    | "beat"
                    | "snippet"
                    | "leak"
                    | "unreleased"
                    | "archive"
                    | "reupload"
                    | "full"
                    | "extended"
                    | "outro"
                    | "intro"
                    | "slow"
                    | "flip"
                    | "bootleg"
                    | "vip"
            )
        })
        .collect();

    words.join(" ")
}

fn collapse_spaced_letters(input: &str) -> String {
    let mut segments_out: Vec<String> = Vec::new();
    for segment in input.split("  ") {
        let tokens: Vec<&str> = segment.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        let mut res: Vec<String> = Vec::new();
        let mut i = 0;
        while i < tokens.len() {
            let is_single_alpha = |t: &str| {
                let mut chars = t.chars();
                matches!((chars.next(), chars.next()), (Some(c), None) if c.is_alphabetic())
            };
            if is_single_alpha(tokens[i]) {
                let mut j = i;
                while j < tokens.len() && is_single_alpha(tokens[j]) {
                    j += 1;
                }
                if j - i >= 3 {
                    let joined: String = tokens[i..j].concat();
                    res.push(joined);
                } else {
                    for tok in &tokens[i..j] {
                        res.push((*tok).to_string());
                    }
                }
                i = j;
            } else {
                res.push(tokens[i].to_string());
                i += 1;
            }
        }
        if !res.is_empty() {
            segments_out.push(res.join(" "));
        }
    }
    segments_out.join(" ")
}

#[allow(dead_code)]
pub fn clean_query(artist: &str, title: &str) -> String {
    let tr = artist.trim();
    let ca = if tr.is_empty() || tr == "Неизвестный исполнитель" || tr == "Unknown Artist" {
        String::new()
    } else {
        clean_single_field(artist)
    };
    let ct = clean_single_field(title);
    if ca.is_empty() || ct.to_lowercase().contains(&ca.to_lowercase()) {
        ct
    } else {
        format!("{} {}", ca, ct)
    }
}

fn is_likely_instrumental_title(title: &str) -> bool {
    let low = normalize_unicode_compat(title).to_lowercase();
    if low.contains("instrumental") || low.contains("type beat") || low.contains("beat)") {
        return true;
    }
    low.split(|c: char| !c.is_alphanumeric())
        .any(|w| matches!(w, "minus" | "минус" | "инструментал"))
}

fn is_speed_modified_title(title: &str) -> bool {
    let low = normalize_unicode_compat(title).to_lowercase();
    low.contains("slowed")
        || low.contains("sped up")
        || low.contains("speed up")
        || low.contains("nightcore")
        || low.contains("reverb")
}

fn build_artist_title_pairs(artist: &str, title: &str) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut push_pair = |a: String, t: String| {
        let ta = a.trim().to_string();
        let tt = t.trim().to_string();
        if ta.is_empty() || tt.is_empty() {
            return;
        }
        let ta_low = ta.to_lowercase();
        let tt_low = tt.to_lowercase();
        if !pairs
            .iter()
            .any(|(ea, et)| ea.to_lowercase() == ta_low && et.to_lowercase() == tt_low)
        {
            pairs.push((ta, tt));
        }
    };

    let tr_a = artist.trim();
    let norm_a = if tr_a.is_empty() || tr_a == "Неизвестный исполнитель" || tr_a == "Unknown Artist" {
        String::new()
    } else {
        normalize_unicode_compat(artist)
    };
    let norm_t = normalize_unicode_compat(title);

    if let Some((ra, rt)) = split_artist_title_from_title(&norm_t) {
        push_pair(clean_single_field(&ra), clean_single_field(&rt));
        push_pair(first_artist(&ra), primary_title(&rt));
        // На случай обратного формата "Название - Артист"
        push_pair(clean_single_field(&rt), clean_single_field(&ra));
        push_pair(first_artist(&rt), primary_title(&ra));
    }

    if !norm_a.is_empty() {
        let ca = clean_single_field(&norm_a);
        let ct = clean_single_field(&norm_t);
        push_pair(ca.clone(), ct.clone());
        push_pair(first_artist(&norm_a), primary_title(&norm_t));
    }

    pairs
}

fn tokens(s: &str) -> Vec<String> {
    let norm = clean_single_field(s).to_lowercase();
    let mut out = Vec::new();
    for raw in norm.split(|c: char| !c.is_alphanumeric()) {
        if raw.is_empty() {
            continue;
        }
        if matches!(
            raw,
            "the" | "a" | "an" | "feat" | "ft" | "featuring" | "x" | "and" | "prod" | "by"
        ) {
            continue;
        }
        let s = raw.to_string();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

fn token_overlap(target: &[String], cand: &[String]) -> f32 {
    if target.is_empty() || cand.is_empty() {
        return 0.0;
    }
    let hits = target.iter().filter(|t| cand.contains(t)).count();
    if hits == 0 {
        return 0.0;
    }
    let recall = hits as f32 / target.len() as f32;
    let prec = hits as f32 / cand.len() as f32;
    (2.0 * recall * prec) / (recall + prec)
}

fn dice_bigram_similarity(a: &str, b: &str) -> f32 {
    let ca: Vec<char> = a.chars().filter(|c| c.is_alphanumeric()).collect();
    let cb: Vec<char> = b.chars().filter(|c| c.is_alphanumeric()).collect();
    if ca.len() < 2 || cb.len() < 2 {
        return if ca == cb && !ca.is_empty() { 1.0 } else { 0.0 };
    }
    let mut bigrams_a: Vec<(char, char)> = ca.windows(2).map(|w| (w[0], w[1])).collect();
    let mut hits = 0usize;
    let total_b = cb.len() - 1;
    let total_a = bigrams_a.len();
    for w in cb.windows(2) {
        let bg = (w[0], w[1]);
        if let Some(pos) = bigrams_a.iter().position(|x| *x == bg) {
            bigrams_a.swap_remove(pos);
            hits += 1;
        }
    }
    (2.0 * hits as f32) / (total_a + total_b) as f32
}

fn score_title_match(target: &str, cand: &str) -> f32 {
    let t_norm = clean_single_field(target).to_lowercase();
    let c_norm = clean_single_field(cand).to_lowercase();
    if !t_norm.is_empty() && t_norm == c_norm {
        return 1.0;
    }
    let tt = tokens(target);
    let ct = tokens(cand);
    let mut score = token_overlap(&tt, &ct);
    if t_norm.chars().count() >= 4 && c_norm.chars().count() >= 4 {
        let dice = dice_bigram_similarity(&t_norm, &c_norm);
        score = score.max(dice * 0.94);
    }
    score
}

fn score_artist_match(target: &str, cand: &str) -> f32 {
    let t_norm = clean_single_field(target).to_lowercase();
    let c_norm = clean_single_field(cand).to_lowercase();
    if !t_norm.is_empty() && t_norm == c_norm {
        return 1.0;
    }
    let tt = tokens(target);
    let ct = tokens(cand);
    let mut score = token_overlap(&tt, &ct);
    if score < 0.85 && t_norm.chars().count() >= 3 && c_norm.chars().count() >= 3 {
        if c_norm.contains(&t_norm) || t_norm.contains(&c_norm) {
            score = score.max(0.85);
        } else {
            let dice = dice_bigram_similarity(&t_norm, &c_norm);
            score = score.max(dice * 0.90);
        }
    }
    score
}

fn decode_basic_entities(s: &str) -> String {
    s.replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn clean_synced_lrc(raw: &str) -> Option<(String, LyricsData)> {
    let decoded = decode_basic_entities(raw);
    let mut filtered_lines = Vec::new();
    for line in decoded.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let low_tag = trimmed.to_ascii_lowercase();
        if low_tag.starts_with("[ti:")
            || low_tag.starts_with("[ar:")
            || low_tag.starts_with("[al:")
            || low_tag.starts_with("[by:")
        {
            continue;
        }
        if low_tag.starts_with("[offset:") {
            filtered_lines.push(trimmed.to_string());
            continue;
        }
        let body = strip_lrc_tags(trimmed);
        if body.is_empty() {
            // Сохраняем одиночные пустые таймкоды (маркеры паузы/окончания строки)
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                let inner = &trimmed[1..trimmed.len() - 1];
                if parse_lrc_timestamp(inner).is_some() {
                    filtered_lines.push(trimmed.to_string());
                }
            }
            continue;
        }
        let low_body = body.to_lowercase();
        if low_body.starts_with("作词")
            || low_body.starts_with("作曲")
            || low_body.starts_with("编曲")
            || low_body.starts_with("制作人")
            || low_body.starts_with("lyrics by")
            || low_body.starts_with("composed by")
            || low_body.starts_with("produced by")
            || low_body.starts_with("written by")
            || is_placeholder_lyric_text(&body)
        {
            continue;
        }
        filtered_lines.push(trimmed.to_string());
    }
    let cleaned = filtered_lines.join("\n");
    let parsed = parse_lrc(&cleaned);
    if has_meaningful_lyrics(&parsed) {
        Some((cleaned, parsed))
    } else {
        None
    }
}

fn extract_lrclib_item_result(item: LrcLibItem) -> Option<AutoLyricsResult> {
    if item.instrumental == Some(true) {
        let has_sync = item
            .synced_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_plain = item
            .plain_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if !has_sync && !has_plain {
            return Some(AutoLyricsResult::Instrumental);
        }
    }
    if let Some(synced) = item.synced_lyrics {
        if !synced.trim().is_empty() {
            let parsed = parse_lrc(&synced);
            if has_meaningful_lyrics(&parsed) {
                return Some(AutoLyricsResult::Found(synced, parsed));
            }
        }
    }
    if let Some(plain) = item.plain_lyrics {
        if !plain.trim().is_empty() {
            let parsed = parse_lrc(&plain);
            if has_meaningful_lyrics(&parsed) {
                return Some(AutoLyricsResult::Found(plain, parsed));
            }
        }
    }
    if item.instrumental == Some(true) {
        return Some(AutoLyricsResult::Instrumental);
    }
    None
}

fn fetch_lrclib_get(
    agent: &ureq::Agent,
    artist: &str,
    title: &str,
    duration_secs: f32,
    is_speed_mod: bool,
) -> Option<AutoLyricsResult> {
    let mut url = format!(
        "https://lrclib.net/api/get?artist_name={}&track_name={}",
        percent_encode(artist),
        percent_encode(title)
    );
    if !is_speed_mod && duration_secs > 10.0 {
        url.push_str(&format!("&duration={}", duration_secs.round() as u32));
    }
    let resp = agent
        .get(&url)
        .set("User-Agent", "DerzanSound/1.0")
        .call()
        .ok()?;
    let item: LrcLibItem = resp.into_json().ok()?;
    extract_lrclib_item_result(item)
}

fn fetch_lrclib_search_strict(
    agent: &ureq::Agent,
    artist: &str,
    title: &str,
    duration_secs: f32,
    is_speed_mod: bool,
) -> Option<AutoLyricsResult> {
    let q = format!("{artist} {title}");
    let url = format!("https://lrclib.net/api/search?q={}", percent_encode(&q));
    let resp = agent
        .get(&url)
        .set("User-Agent", "DerzanSound/1.0")
        .call()
        .ok()?;
    let items: Vec<LrcLibItem> = resp.into_json().ok()?;

    let mut best_score = 0.0f32;
    let mut best_item: Option<LrcLibItem> = None;

    for item in items {
        let cand_title = item.track_name.as_deref().unwrap_or("");
        let cand_artist = item.artist_name.as_deref().unwrap_or("");
        let title_score = score_title_match(title, cand_title);
        if title_score < 0.75 {
            continue;
        }
        let artist_score = score_artist_match(artist, cand_artist);
        if artist_score < 0.5 {
            continue;
        }
        if !is_speed_mod && duration_secs > 10.0 {
            if let Some(cdur) = item.duration {
                if cdur > 1.0 && (cdur - duration_secs).abs() > 30.0 {
                    continue;
                }
            }
        }
        let has_sync = item
            .synced_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_plain = item
            .plain_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if !has_sync && !has_plain && item.instrumental != Some(true) {
            continue;
        }
        let total = title_score + artist_score + if has_sync { 0.15 } else { 0.0 };
        if total > best_score {
            best_score = total;
            best_item = Some(item);
        }
    }

    best_item.and_then(extract_lrclib_item_result)
}

fn fetch_from_lyrics_ovh(
    agent: &ureq::Agent,
    artist: &str,
    title: &str,
) -> Option<AutoLyricsResult> {
    let url = format!(
        "https://api.lyrics.ovh/v1/{}/{}",
        percent_encode(artist),
        percent_encode(title)
    );
    let resp = agent
        .get(&url)
        .timeout(Duration::from_secs(5))
        .set("User-Agent", "DerzanSound/1.0")
        .call()
        .ok()?;
    let body: LyricsOvhResp = resp.into_json().ok()?;
    let raw = body.lyrics?;

    let mut lines: Vec<&str> = raw.lines().collect();
    if let Some(first) = lines.first() {
        let low = first.trim().to_lowercase();
        if low.starts_with("paroles de la chanson") {
            lines.remove(0);
        }
    }
    let cleaned = lines.join("\n").trim().to_string();
    let non_empty_count = cleaned.lines().filter(|l| !l.trim().is_empty()).count();
    if cleaned.chars().count() < 20 || non_empty_count < 2 {
        return None;
    }
    let parsed = parse_lrc(&cleaned);
    if !has_meaningful_lyrics(&parsed) {
        return None;
    }
    Some(AutoLyricsResult::Found(cleaned, parsed))
}

fn fetch_lrclib_title_fallback(
    agent: &ureq::Agent,
    title: &str,
    duration_secs: f32,
    is_speed_mod: bool,
) -> Option<AutoLyricsResult> {
    if is_speed_mod || duration_secs <= 15.0 || clean_single_field(title).chars().count() < 4 {
        return None;
    }
    let url = format!("https://lrclib.net/api/search?track_name={}", percent_encode(title));
    let resp = agent
        .get(&url)
        .set("User-Agent", "DerzanSound/1.0")
        .call()
        .ok()?;
    let items: Vec<LrcLibItem> = resp.into_json().ok()?;
    let mut best_score = 0.0f32;
    let mut best_item: Option<LrcLibItem> = None;
    for item in items {
        let cand_title = item.track_name.as_deref().unwrap_or("");
        let t_score = score_title_match(title, cand_title);
        if t_score < 0.90 {
            continue;
        }
        let Some(cdur) = item.duration else {
            continue;
        };
        if (cdur - duration_secs).abs() > 7.0 {
            continue;
        }
        let has_sync = item.synced_lyrics.as_deref().is_some_and(|s| !s.trim().is_empty());
        let has_plain = item.plain_lyrics.as_deref().is_some_and(|s| !s.trim().is_empty());
        if !has_sync && !has_plain {
            continue;
        }
        let sc = t_score + if has_sync { 0.2 } else { 0.0 } - (cdur - duration_secs).abs() * 0.01;
        if sc > best_score {
            best_score = sc;
            best_item = Some(item);
        }
    }
    best_item.and_then(extract_lrclib_item_result)
}

fn search_netease_candidates(
    agent: &ureq::Agent,
    query: &str,
    max_items: usize,
) -> Vec<(String, String, f32, String)> {
    let url = format!(
        "https://music.163.com/api/search/get?s={}&type=1&limit=8",
        percent_encode(query)
    );
    let Ok(resp) = agent
        .post(&url)
        .set("Referer", "https://music.163.com/")
        .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
        .send_string("")
    else {
        return Vec::new();
    };
    let Ok(body) = resp.into_json::<NetEaseSearchResp>() else {
        return Vec::new();
    };
    let songs = body
        .result
        .and_then(|r| r.songs)
        .unwrap_or_default();
    let mut out = Vec::new();
    for s in songs {
        if out.len() >= max_items {
            break;
        }
        let Some(id) = s.id else { continue };
        let title = s.name.unwrap_or_default();
        if title.to_ascii_lowercase().contains("instrumental") {
            continue;
        }
        let artist = s
            .artists
            .unwrap_or_default()
            .into_iter()
            .filter_map(|a| a.name)
            .collect::<Vec<_>>()
            .join(", ");
        let dur = s.duration.unwrap_or(0.0) / 1000.0;
        let lrc_url = format!("https://music.163.com/api/song/lyric?id={id}&lv=1&kv=1&tv=-1");
        let Ok(lresp) = agent
            .get(&lrc_url)
            .set("Referer", "https://music.163.com/")
            .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .call()
        else {
            continue;
        };
        let Ok(lbody) = lresp.into_json::<NetEaseLyricResp>() else {
            continue;
        };
        if lbody.pure_music == Some(true) {
            continue;
        }
        if let Some(raw) = lbody.lrc.and_then(|l| l.lyric) {
            if let Some((cleaned, _)) = clean_synced_lrc(&raw) {
                out.push((title, artist, dur, cleaned));
            }
        }
    }
    out
}

fn fetch_netease_lyrics(
    agent: &ureq::Agent,
    artist: &str,
    title: &str,
    duration_secs: f32,
    is_speed_mod: bool,
) -> Option<AutoLyricsResult> {
    let q = format!("{artist} {title}");
    let url = format!(
        "https://music.163.com/api/search/get?s={}&type=1&limit=6",
        percent_encode(&q)
    );
    let resp = agent
        .post(&url)
        .set("Referer", "https://music.163.com/")
        .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
        .send_string("")
        .ok()?;
    let body: NetEaseSearchResp = resp.into_json().ok()?;
    let songs = body.result?.songs?;

    let mut ranked: Vec<(f32, u64)> = Vec::new();
    for s in songs {
        let Some(id) = s.id else { continue };
        let cand_title = s.name.as_deref().unwrap_or("");
        let cand_artist = s
            .artists
            .unwrap_or_default()
            .into_iter()
            .filter_map(|a| a.name)
            .collect::<Vec<_>>()
            .join(", ");
        let ts = score_title_match(title, cand_title);
        let ars = score_artist_match(artist, &cand_artist);
        if ts < 0.72 || ars < 0.48 {
            continue;
        }
        let cdur = s.duration.unwrap_or(0.0) / 1000.0;
        if !is_speed_mod && duration_secs > 10.0 && cdur > 1.0 && (cdur - duration_secs).abs() > 25.0 {
            continue;
        }
        ranked.push((ts + ars, id));
    }
    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    for (_, id) in ranked.into_iter().take(3) {
        let lrc_url = format!("https://music.163.com/api/song/lyric?id={id}&lv=1&kv=1&tv=-1");
        if let Ok(lresp) = agent
            .get(&lrc_url)
            .set("Referer", "https://music.163.com/")
            .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .call()
        {
            if let Ok(lbody) = lresp.into_json::<NetEaseLyricResp>() {
                if lbody.pure_music == Some(true) {
                    continue;
                }
                if let Some(raw) = lbody.lrc.and_then(|l| l.lyric) {
                    if let Some((cleaned, parsed)) = clean_synced_lrc(&raw) {
                        return Some(AutoLyricsResult::Found(cleaned, parsed));
                    }
                }
            }
        }
    }
    None
}

fn search_qq_candidates(
    agent: &ureq::Agent,
    query: &str,
    max_items: usize,
) -> Vec<(String, String, f32, String)> {
    let url = format!(
        "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w={}&format=json&n=6",
        percent_encode(query)
    );
    let Ok(resp) = agent
        .get(&url)
        .set("Referer", "https://y.qq.com/")
        .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
        .call()
    else {
        return Vec::new();
    };
    let Ok(body) = resp.into_json::<QqSearchResp>() else {
        return Vec::new();
    };
    let songs = body
        .data
        .and_then(|d| d.song)
        .and_then(|s| s.list)
        .unwrap_or_default();
    let mut out = Vec::new();
    for s in songs {
        if out.len() >= max_items {
            break;
        }
        let Some(mid) = s.songmid else { continue };
        let title = s.songname.unwrap_or_default();
        if title.to_ascii_lowercase().contains("instrumental") {
            continue;
        }
        let artist = s
            .singer
            .unwrap_or_default()
            .into_iter()
            .filter_map(|sg| sg.name)
            .collect::<Vec<_>>()
            .join(", ");
        let dur = s.interval.unwrap_or(0.0);
        let lrc_url = format!(
            "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={mid}&format=json&nobase64=1"
        );
        let Ok(lresp) = agent
            .get(&lrc_url)
            .set("Referer", "https://y.qq.com/")
            .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .call()
        else {
            continue;
        };
        let Ok(lbody) = lresp.into_json::<QqLyricResp>() else {
            continue;
        };
        if let Some(raw) = lbody.lyric {
            if let Some((cleaned, _)) = clean_synced_lrc(&raw) {
                out.push((title, artist, dur, cleaned));
            }
        }
    }
    out
}

fn fetch_qq_lyrics(
    agent: &ureq::Agent,
    artist: &str,
    title: &str,
    duration_secs: f32,
    is_speed_mod: bool,
) -> Option<AutoLyricsResult> {
    let q = format!("{artist} {title}");
    let url = format!(
        "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w={}&format=json&n=6",
        percent_encode(&q)
    );
    let resp = agent
        .get(&url)
        .set("Referer", "https://y.qq.com/")
        .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
        .call()
        .ok()?;
    let body: QqSearchResp = resp.into_json().ok()?;
    let songs = body.data?.song?.list?;

    let mut ranked: Vec<(f32, String)> = Vec::new();
    for s in songs {
        let Some(mid) = s.songmid else { continue };
        let cand_title = s.songname.as_deref().unwrap_or("");
        let cand_artist = s
            .singer
            .unwrap_or_default()
            .into_iter()
            .filter_map(|sg| sg.name)
            .collect::<Vec<_>>()
            .join(", ");
        let ts = score_title_match(title, cand_title);
        let ars = score_artist_match(artist, &cand_artist);
        if ts < 0.72 || ars < 0.48 {
            continue;
        }
        let cdur = s.interval.unwrap_or(0.0);
        if !is_speed_mod && duration_secs > 10.0 && cdur > 1.0 && (cdur - duration_secs).abs() > 25.0 {
            continue;
        }
        ranked.push((ts + ars, mid));
    }
    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    for (_, mid) in ranked.into_iter().take(2) {
        let lrc_url = format!(
            "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={mid}&format=json&nobase64=1"
        );
        if let Ok(lresp) = agent
            .get(&lrc_url)
            .set("Referer", "https://y.qq.com/")
            .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .call()
        {
            if let Ok(lbody) = lresp.into_json::<QqLyricResp>() {
                if let Some(raw) = lbody.lyric {
                    if let Some((cleaned, parsed)) = clean_synced_lrc(&raw) {
                        return Some(AutoLyricsResult::Found(cleaned, parsed));
                    }
                }
            }
        }
    }
    None
}

fn auto_fetch_lyrics(artist: &str, title: &str, duration_secs: f32) -> AutoLyricsResult {
    if is_likely_instrumental_title(title) {
        return AutoLyricsResult::Instrumental;
    }
    let is_speed_mod = is_speed_modified_title(title);
    let pairs = build_artist_title_pairs(artist, title);

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(5))
        .build();

    // 1. Точный запрос LRCLIB /api/get
    for (a, t) in &pairs {
        if let Some(res) = fetch_lrclib_get(&agent, a, t, duration_secs, is_speed_mod) {
            return res;
        }
    }

    // 2. Строгий поиск LRCLIB /api/search
    for (a, t) in &pairs {
        if let Some(res) = fetch_lrclib_search_strict(&agent, a, t, duration_secs, is_speed_mod) {
            return res;
        }
    }

    // 3. NetEase Cloud Music (полный синхронизированный LRC)
    for (a, t) in pairs.iter().take(3) {
        if let Some(res) = fetch_netease_lyrics(&agent, a, t, duration_secs, is_speed_mod) {
            return res;
        }
    }

    // 4. QQ Music (синхронизированный LRC)
    for (a, t) in pairs.iter().take(2) {
        if let Some(res) = fetch_qq_lyrics(&agent, a, t, duration_secs, is_speed_mod) {
            return res;
        }
    }

    // 5. Fallback LRCLIB по чистому названию + точной длительности (часто спасает резаплоады SoundCloud)
    let clean_t = clean_single_field(title);
    if !clean_t.is_empty() {
        if let Some(res) = fetch_lrclib_title_fallback(&agent, &clean_t, duration_secs, is_speed_mod) {
            return res;
        }
    }

    // 6. Fallback: api.lyrics.ovh
    for (a, t) in pairs.iter().take(3) {
        if let Some(res) = fetch_from_lyrics_ovh(&agent, a, t) {
            return res;
        }
    }

    // Не кэшируем [derzan:none], если вообще нет соединения с lrclib.net (оффлайн / сбой DNS)
    let online_ok = match agent
        .get("https://lrclib.net/api/search?q=test")
        .set("User-Agent", "DerzanSound/1.0")
        .call()
    {
        Ok(_) => true,
        Err(ureq::Error::Status(_, _)) => true,
        Err(ureq::Error::Transport(_)) => false,
    };
    if !online_ok {
        return AutoLyricsResult::NetworkError;
    }

    AutoLyricsResult::NotFound
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else if *b == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn is_known_lrc_meta_tag(tag: &str) -> bool {
    let low = tag.trim().to_ascii_lowercase();
    low.starts_with("ti:")
        || low.starts_with("ar:")
        || low.starts_with("al:")
        || low.starts_with("au:")
        || low.starts_with("by:")
        || low.starts_with("re:")
        || low.starts_with("ve:")
        || low.starts_with("length:")
        || low.starts_with("offset:")
        || low.starts_with("derzan:")
}

pub fn parse_lrc(raw: &str) -> LyricsData {
    let raw = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let mut lines: Vec<LyricLine> = Vec::new();
    let mut hold_secs: Option<f32> = None;
    let mut offset_secs: f32 = 0.0;

    for raw_line in raw.lines() {
        let mut rest = raw_line.trim();
        let mut stamps = Vec::new();

        while rest.starts_with('[') {
            if let Some(end) = rest.find(']') {
                let tag = &rest[1..end];
                if let Some(val_str) = tag.strip_prefix("derzan:hold=") {
                    if let Ok(v) = val_str.trim().parse::<f32>() {
                        if v.is_finite() {
                            hold_secs = Some(v.clamp(0.5, 30.0));
                        }
                    }
                    rest = rest[end + 1..].trim_start();
                } else if tag.to_ascii_lowercase().starts_with("offset:") {
                    if let Some((_, val_s)) = tag.split_once(':') {
                        if let Ok(ms) = val_s.trim().parse::<f32>() {
                            if ms.is_finite() {
                                offset_secs = (ms / 1000.0).clamp(-300.0, 300.0);
                            }
                        }
                    }
                    rest = rest[end + 1..].trim_start();
                } else if let Some(t) = parse_lrc_timestamp(tag) {
                    stamps.push(t);
                    rest = rest[end + 1..].trim_start();
                } else if is_known_lrc_meta_tag(tag) {
                    rest = rest[end + 1..].trim_start();
                } else {
                    // Обычный текст в квадратных скобках вроде [Припев] или [Chorus] — не съедаем!
                    break;
                }
            } else {
                break;
            }
        }

        let text = rest.trim().to_string();
        if text.is_empty() {
            if stamps.len() == 1 {
                if let Some(prev) = lines.last_mut() {
                    if let Some(t_prev) = prev.time_secs {
                        let t_end = stamps[0];
                        if t_end > t_prev + 0.05 && prev.end_secs.is_none() {
                            prev.end_secs = Some(t_end);
                        }
                    }
                }
            }
            continue;
        }
        if stamps.is_empty() {
            lines.push(LyricLine {
                time_secs: None,
                end_secs: None,
                text,
            });
        } else {
            for t in stamps {
                lines.push(LyricLine {
                    time_secs: Some(t),
                    end_secs: None,
                    text: text.clone(),
                });
            }
        }
    }

    if offset_secs.abs() > 0.001 {
        for line in &mut lines {
            if let Some(t) = line.time_secs.as_mut() {
                *t = (*t + offset_secs).max(0.0);
            }
            if let Some(e) = line.end_secs.as_mut() {
                *e = (*e + offset_secs).max(0.0);
            }
        }
    }

    let synced = lines.iter().any(|l| l.time_secs.is_some());
    if synced {
        lines.sort_by(|a, b| {
            a.time_secs
                .unwrap_or(f32::MAX)
                .total_cmp(&b.time_secs.unwrap_or(f32::MAX))
        });
    }

    LyricsData {
        synced,
        instrumental: false,
        hold_secs,
        lines,
    }
}

fn parse_lrc_timestamp(tag: &str) -> Option<f32> {
    let t = tag.trim();
    if t.is_empty() || t.starts_with('-') || t.starts_with('+') {
        return None;
    }
    let mut parts = t.split(':');
    let m_str = parts.next()?.trim();
    let s_part = parts.next()?.trim();
    if m_str.is_empty() || !m_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mins: f32 = m_str.parse().ok()?;
    let secs: f32 = if let Some(cs_part) = parts.next() {
        // Формат [mm:ss:xx] (часто в NetEase/QQ)
        if parts.next().is_some() {
            return None;
        }
        let s_clean = s_part.trim();
        let cs_clean = cs_part.trim();
        if s_clean.is_empty()
            || cs_clean.is_empty()
            || !s_clean.bytes().all(|b| b.is_ascii_digit())
            || !cs_clean.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let whole: f32 = s_clean.parse().ok()?;
        let frac_denom = 10f32.powi(cs_clean.len().min(6) as i32);
        let frac: f32 = cs_clean.parse::<f32>().ok()? / frac_denom;
        whole + frac
    } else {
        let s_norm = s_part.replace(',', ".");
        if s_norm.is_empty()
            || !s_norm
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'.')
            || s_norm.bytes().filter(|&b| b == b'.').count() > 1
        {
            return None;
        }
        s_norm.parse().ok()?
    };
    let total = mins * 60.0 + secs;
    if mins.is_finite() && secs.is_finite() && total.is_finite() && mins >= 0.0 && secs >= 0.0 {
        Some(total)
    } else {
        None
    }
}

pub fn find_active_line(data: &LyricsData, pos_secs: f32, dur_secs: f32) -> Option<usize> {
    if data.lines.is_empty() || !pos_secs.is_finite() {
        return None;
    }
    if data.synced {
        let target = pos_secs + 0.14;
        let mut active: Option<(usize, f32)> = None;
        for (i, line) in data.lines.iter().enumerate() {
            if let Some(t) = line.time_secs {
                if t.is_finite() && t <= target {
                    if active.map(|(_, best_t)| t >= best_t).unwrap_or(true) {
                        active = Some((i, t));
                    }
                }
            }
        }
        if let Some((i, t_start)) = active {
            if let Some(line) = data.lines.get(i) {
                let eff_end = line
                    .end_secs
                    .filter(|e| e.is_finite())
                    .or_else(|| data.hold_secs.filter(|h| h.is_finite()).map(|h| t_start + h));
                if let Some(e) = eff_end {
                    if pos_secs > e {
                        return None;
                    }
                }
            }
            Some(i)
        } else {
            None
        }
    } else if dur_secs.is_finite() && dur_secs > 1.0 {
        let frac = (pos_secs / dur_secs).clamp(0.0, 0.999);
        Some((frac * data.lines.len() as f32) as usize)
    } else {
        Some(0)
    }
}

pub fn format_lrc_timestamp(secs: f32) -> String {
    let s = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
    let total_cs = (s * 100.0).round() as u64;
    let mm = total_cs / 6000;
    let ss = (total_cs / 100) % 60;
    let cc = total_cs % 100;
    format!("[{mm:02}:{ss:02}.{cc:02}]")
}

pub fn serialize_lrc(data: &LyricsData) -> String {
    let mut out = String::new();
    if let Some(h) = data.hold_secs {
        if h.is_finite() {
            out.push_str(&format!("[derzan:hold={:.1}]\n", h.clamp(0.5, 30.0)));
        }
    }
    for line in &data.lines {
        if let Some(t) = line.time_secs.filter(|v| v.is_finite()) {
            out.push_str(&format_lrc_timestamp(t));
            out.push(' ');
        }
        let clean_text = line.text.replace(['\r', '\n'], " ");
        out.push_str(clean_text.trim());
        out.push('\n');
        if let (Some(t), Some(e)) = (
            line.time_secs.filter(|v| v.is_finite()),
            line.end_secs.filter(|v| v.is_finite()),
        ) {
            if e > t + 0.05 {
                out.push_str(&format_lrc_timestamp(e));
                out.push('\n');
            }
        }
    }
    out
}

pub fn shift_lyrics(data: &mut LyricsData, delta_secs: f32) {
    if !delta_secs.is_finite() {
        return;
    }
    for line in &mut data.lines {
        if let Some(t) = line.time_secs.as_mut() {
            if !t.is_finite() {
                *t = 0.0;
            }
            let new_t = (*t + delta_secs).max(0.0);
            let actual_d = new_t - *t;
            *t = new_t;
            if let Some(e) = line.end_secs.as_mut() {
                if e.is_finite() {
                    *e = (*e + actual_d).max(new_t + 0.15);
                } else {
                    *e = new_t + 0.15;
                }
            }
        }
    }
}

pub fn align_lyrics_to_line(data: &mut LyricsData, line_idx: usize, current_pos: f32) -> bool {
    if !current_pos.is_finite() {
        return false;
    }
    if let Some(Some(t)) = data.lines.get(line_idx).map(|l| l.time_secs) {
        if t.is_finite() {
            shift_lyrics(data, current_pos - t);
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bom_brackets_offset_and_rejects_nan() {
        let raw = "\u{FEFF}[offset:500]\n[00:01.00] [Припев]\n[00:02:50] Line two\n[NaN:00] Bad\n[-01:10.00] Neg\n[00:04,25] Comma\n";
        let data = parse_lrc(raw);
        assert!(data.synced);
        assert_eq!(data.lines.len(), 5);
        assert_eq!(data.lines[0].text, "[Припев]");
        assert!((data.lines[0].time_secs.unwrap() - 1.5).abs() < 0.01);
        assert!((data.lines[1].time_secs.unwrap() - 3.0).abs() < 0.01);
        assert!((data.lines[2].time_secs.unwrap() - 4.75).abs() < 0.01);
        assert!(data.lines[3].time_secs.is_none());
        assert!(data.lines[4].time_secs.is_none());
        assert_eq!(find_active_line(&data, 0.2, 60.0), None);
        assert_eq!(find_active_line(&data, 1.5, 60.0), Some(0));
    }
}
