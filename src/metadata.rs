use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct TrackMeta {
    pub path: PathBuf,
    pub file_name: String,
    pub title: String,
    pub artist: String,
    pub file_size: u64,
    pub duration_secs: f32,
}

const SUPPORTED_EXTS: &[&str] = &["mp3", "flac", "wav", "ogg"];

pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let low = e.to_ascii_lowercase();
            SUPPORTED_EXTS.contains(&low.as_str())
        })
        .unwrap_or(false)
}

/// Быстро сканирует папку с треками. Картинки обложек в память НЕ грузятся!
pub fn scan_directory(dir: &Path) -> Vec<TrackMeta> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut tracks = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || !is_audio_file(&path) {
            continue;
        }
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let file_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let (fallback_artist, fallback_title) = parse_filename(&file_name);

        let mut title = fallback_title;
        let mut artist = fallback_artist;
        let mut duration_secs = 0.0;

        if let Ok(mut f) = File::open(&path) {
            let (id3_title, id3_artist, audio_offset) = read_id3v2_text_tags(&mut f);
            if let Some(t) = id3_title {
                if !t.is_empty() {
                    title = t;
                }
            }
            if let Some(a) = id3_artist {
                if !a.is_empty() {
                    artist = a;
                }
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == "mp3" {
                duration_secs = estimate_mp3_duration(&mut f, audio_offset, file_size);
            }
        }

        tracks.push(TrackMeta {
            path,
            file_name,
            title,
            artist,
            file_size,
            duration_secs,
        });
    }

    tracks.sort_by_key(|t| t.file_name.to_lowercase());
    tracks
}

pub fn parse_filename(file_name: &str) -> (String, String) {
    let stem = file_name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(file_name)
        .replace('⧸', "/");

    if let Some((a, t)) = stem.split_once(" - ") {
        let a = a.trim().to_string();
        let t = t.trim().to_string();
        if !a.is_empty() && !t.is_empty() {
            return (a, t);
        }
    }
    ("Неизвестный исполнитель".to_string(), stem.trim().to_string())
}

fn syncsafe_u32(b: &[u8]) -> u32 {
    ((b[0] as u32 & 0x7F) << 21)
        | ((b[1] as u32 & 0x7F) << 14)
        | ((b[2] as u32 & 0x7F) << 7)
        | (b[3] as u32 & 0x7F)
}

fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn bgra_len_checked(w: u32, h: u32) -> Option<usize> {
    (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
}

fn cp1251_byte_to_char(b: u8) -> char {
    if b < 0x80 {
        return b as char;
    }
    if (0xC0..=0xFF).contains(&b) {
        return char::from_u32(0x0410 + (b - 0xC0) as u32).unwrap_or('?');
    }
    match b {
        0xA8 => 'Ё',
        0xB8 => 'ё',
        0xAB => '«',
        0xBB => '»',
        0x96 => '–',
        0x97 => '—',
        0x85 => '…',
        0xB9 => '№',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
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

fn decode_latin1_or_cp1251(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let slice = &bytes[..end];
    let has_cyrillic_range = slice.iter().any(|&b| (0xC0..=0xFF).contains(&b) || b == 0xA8 || b == 0xB8);
    if has_cyrillic_range {
        slice.iter().map(|&b| cp1251_byte_to_char(b)).collect()
    } else {
        slice.iter().map(|&b| b as char).collect()
    }
}

fn decode_id3_text(payload: &[u8]) -> Option<String> {
    if payload.is_empty() {
        return None;
    }
    let enc = payload[0];
    let data = &payload[1..];
    let s = match enc {
        0 => decode_latin1_or_cp1251(data),
        1 => {
            if data.len() < 2 {
                return None;
            }
            let (le, body) = if data[0] == 0xFF && data[1] == 0xFE {
                (true, &data[2..])
            } else if data[0] == 0xFE && data[1] == 0xFF {
                (false, &data[2..])
            } else {
                (true, data)
            };
            let u16s: Vec<u16> = body
                .chunks_exact(2)
                .map(|c| {
                    if le {
                        u16::from_le_bytes([c[0], c[1]])
                    } else {
                        u16::from_be_bytes([c[0], c[1]])
                    }
                })
                .take_while(|&v| v != 0)
                .collect();
            String::from_utf16_lossy(&u16s)
        }
        2 => {
            let u16s: Vec<u16> = data
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .take_while(|&v| v != 0)
                .collect();
            String::from_utf16_lossy(&u16s)
        }
        3 => {
            let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
            String::from_utf8_lossy(&data[..end]).into_owned()
        }
        _ => {
            let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
            String::from_utf8_lossy(&data[..end]).into_owned()
        }
    };
    let trimmed = s.trim_matches('\0').trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn id3v2_frame_size(ver: u8, raw_sz: &[u8]) -> u64 {
    if ver == 4 {
        let non_syncsafe = (raw_sz[0] | raw_sz[1] | raw_sz[2] | raw_sz[3]) & 0x80 != 0;
        if non_syncsafe {
            be_u32(raw_sz) as u64
        } else {
            syncsafe_u32(raw_sz) as u64
        }
    } else {
        be_u32(raw_sz) as u64
    }
}

fn strip_id3_frame_extra<'a>(ver: u8, fhdr: &[u8; 10], payload: &'a [u8]) -> &'a [u8] {
    let mut p = payload;
    if ver == 4 {
        if (fhdr[9] & 0x40) != 0 && !p.is_empty() {
            p = &p[1..]; // grouping identity
        }
        if (fhdr[9] & 0x01) != 0 && p.len() >= 4 {
            p = &p[4..]; // data length indicator
        }
    } else if ver == 3 && (fhdr[9] & 0x20) != 0 && !p.is_empty() {
        p = &p[1..]; // grouping identity
    }
    p
}

/// Читает только TIT2 и TPE1, пропуская APIC без загрузки обложки в RAM.
fn read_id3v2_text_tags(f: &mut File) -> (Option<String>, Option<String>, u64) {
    let mut hdr = [0u8; 10];
    if f.seek(SeekFrom::Start(0)).is_err() || f.read_exact(&mut hdr).is_err() {
        return (None, None, 0);
    }
    if &hdr[0..3] != b"ID3" {
        return (None, None, 0);
    }
    let ver = hdr[3];
    let flags = hdr[5];
    let tag_unsync = (flags & 0x80) != 0;
    let tag_size = syncsafe_u32(&hdr[6..10]) as u64;
    let audio_offset = 10 + tag_size + if flags & 0x10 != 0 { 10 } else { 0 };

    if ver < 3 {
        return (None, None, audio_offset);
    }

    // Для ID3v2.3 с флагом tag_unsync разэкранируем тело тега целиком (если оно разумного размера)
    if ver == 3 && tag_unsync && tag_size <= 8 * 1024 * 1024 {
        let mut raw_body = vec![0u8; tag_size as usize];
        if f.read_exact(&mut raw_body).is_ok() {
            let body = unescape_unsync(&raw_body);
            let mut pos = 0usize;
            if flags & 0x40 != 0 && pos + 4 <= body.len() {
                let ext_sz = be_u32(&body[pos..pos + 4]) as usize + 4;
                pos = pos.saturating_add(ext_sz);
            }
            let mut title = None;
            let mut artist = None;
            while pos + 10 <= body.len() {
                let fhdr: [u8; 10] = body[pos..pos + 10].try_into().unwrap();
                if fhdr[0] == 0 {
                    break;
                }
                let size = be_u32(&fhdr[4..8]) as usize;
                if size == 0 || pos + 10 + size > body.len() {
                    break;
                }
                let id = &fhdr[0..4];
                if (id == b"TIT2" || id == b"TPE1") && size <= 8192 {
                    let payload = strip_id3_frame_extra(ver, &fhdr, &body[pos + 10..pos + 10 + size]);
                    if id == b"TIT2" {
                        title = decode_id3_text(payload);
                    } else {
                        artist = decode_id3_text(payload);
                    }
                }
                pos += 10 + size;
                if title.is_some() && artist.is_some() {
                    break;
                }
            }
            return (title, artist, audio_offset);
        }
    }

    let mut pos: u64 = 10;
    if flags & 0x40 != 0 {
        let mut ext = [0u8; 4];
        if f.read_exact(&mut ext).is_ok() {
            let ext_sz = if ver == 4 {
                syncsafe_u32(&ext) as u64
            } else {
                be_u32(&ext) as u64 + 4
            };
            pos = pos.saturating_add(ext_sz);
            let _ = f.seek(SeekFrom::Start(pos));
        }
    }

    let end = 10 + tag_size;
    let mut title = None;
    let mut artist = None;
    let mut fhdr = [0u8; 10];

    while pos + 10 <= end {
        if f.seek(SeekFrom::Start(pos)).is_err() || f.read_exact(&mut fhdr).is_err() {
            break;
        }
        if fhdr[0] == 0 {
            break;
        }
        let id = &fhdr[0..4];
        let size = id3v2_frame_size(ver, &fhdr[4..8]);
        if size == 0 || pos + 10 + size > end {
            break;
        }
        if (id == b"TIT2" || id == b"TPE1") && size <= 8192 {
            let mut buf = vec![0u8; size as usize];
            if f.read_exact(&mut buf).is_ok() {
                let frame_unsync = ver == 4 && (fhdr[9] & 0x02) != 0;
                let mut payload: &[u8] = strip_id3_frame_extra(ver, &fhdr, &buf);
                let unescaped;
                if tag_unsync || frame_unsync {
                    unescaped = unescape_unsync(payload);
                    payload = &unescaped;
                }
                if id == b"TIT2" {
                    title = decode_id3_text(payload);
                } else {
                    artist = decode_id3_text(payload);
                }
            }
        }
        pos += 10 + size;
        if title.is_some() && artist.is_some() {
            break;
        }
    }

    (title, artist, audio_offset)
}

/// Извлекает сырые байты обложки (ID3 APIC / PIC, FLAC METADATA_BLOCK_PICTURE, либо sidecar-файл рядом с треком).
pub fn extract_apic_cover(path: &Path) -> Option<Vec<u8>> {
    extract_id3_cover(path)
        .or_else(|| extract_flac_cover(path))
        .or_else(|| extract_sidecar_cover(path))
}

fn extract_sidecar_cover(path: &Path) -> Option<Vec<u8>> {
    let parent = path.parent()?;
    let stem = path.file_stem()?.to_str()?;
    for ext in ["jpg", "jpeg", "png", "webp"] {
        let candidate = parent.join(format!("{stem}.{ext}"));
        if candidate.is_file() {
            if let Ok(bytes) = fs::read(&candidate) {
                if !bytes.is_empty() {
                    return Some(bytes);
                }
            }
        }
    }
    None
}

fn unescape_unsync(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        out.push(data[i]);
        if data[i] == 0xFF && i + 1 < data.len() && data[i + 1] == 0x00 {
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn find_image_magic(buf: &[u8]) -> Option<usize> {
    for i in 0..buf.len() {
        if i + 3 <= buf.len() && buf[i] == 0xFF && buf[i + 1] == 0xD8 && buf[i + 2] == 0xFF {
            return Some(i);
        }
        if i + 4 <= buf.len() && &buf[i..i + 4] == b"\x89PNG" {
            return Some(i);
        }
        if i + 12 <= buf.len() && &buf[i..i + 4] == b"RIFF" && &buf[i + 8..i + 12] == b"WEBP" {
            return Some(i);
        }
    }
    None
}

fn starts_with_image_magic(buf: &[u8]) -> bool {
    (buf.len() >= 3 && buf[0] == 0xFF && buf[1] == 0xD8 && buf[2] == 0xFF)
        || (buf.len() >= 4 && &buf[0..4] == b"\x89PNG")
        || (buf.len() >= 12 && &buf[0..4] == b"RIFF" && &buf[8..12] == b"WEBP")
}

fn extract_id3_cover(path: &Path) -> Option<Vec<u8>> {
    let mut f = File::open(path).ok()?;
    let mut hdr = [0u8; 10];
    f.read_exact(&mut hdr).ok()?;
    if &hdr[0..3] != b"ID3" {
        return None;
    }
    let ver = hdr[3];
    if ver < 3 {
        return None;
    }
    let tag_flags = hdr[5];
    let tag_unsync = (tag_flags & 0x80) != 0;
    let tag_size = syncsafe_u32(&hdr[6..10]) as u64;

    // ID3v2.3 с tag_unsync требует разэкранирования всего тега до парсинга фреймов
    if ver == 3 && tag_unsync && tag_size <= 24 * 1024 * 1024 {
        let mut raw_body = vec![0u8; tag_size as usize];
        f.read_exact(&mut raw_body).ok()?;
        let body = unescape_unsync(&raw_body);
        let mut pos = 0usize;
        if tag_flags & 0x40 != 0 && pos + 4 <= body.len() {
            let ext_sz = be_u32(&body[pos..pos + 4]) as usize + 4;
            pos = pos.saturating_add(ext_sz);
        }
        let mut fallback_img: Option<Vec<u8>> = None;
        while pos + 10 <= body.len() {
            let fhdr: [u8; 10] = body[pos..pos + 10].try_into().ok()?;
            if fhdr[0] == 0 {
                break;
            }
            let size = be_u32(&fhdr[4..8]) as usize;
            if size == 0 || pos + 10 + size > body.len() {
                break;
            }
            if &fhdr[0..4] == b"APIC" && size <= 16 * 1024 * 1024 {
                let payload = strip_id3_frame_extra(ver, &fhdr, &body[pos + 10..pos + 10 + size]);
                if let Some((pic_type, img)) = parse_apic_payload(payload) {
                    if pic_type == 3 {
                        return Some(img);
                    }
                    if fallback_img.is_none() {
                        fallback_img = Some(img);
                    }
                }
            }
            pos += 10 + size;
        }
        return fallback_img;
    }

    let mut pos: u64 = 10;
    if tag_flags & 0x40 != 0 {
        let mut ext = [0u8; 4];
        if f.read_exact(&mut ext).is_ok() {
            let ext_sz = if ver == 4 {
                syncsafe_u32(&ext) as u64
            } else {
                be_u32(&ext) as u64 + 4
            };
            pos = pos.saturating_add(ext_sz);
        }
    }

    let end = 10 + tag_size;
    let mut fhdr = [0u8; 10];
    let mut fallback_img: Option<Vec<u8>> = None;
    while pos + 10 <= end {
        f.seek(SeekFrom::Start(pos)).ok()?;
        f.read_exact(&mut fhdr).ok()?;
        if fhdr[0] == 0 {
            break;
        }
        let id = &fhdr[0..4];
        let size = id3v2_frame_size(ver, &fhdr[4..8]);
        if size == 0 || pos + 10 + size > end {
            break;
        }
        if id == b"APIC" && size <= 16 * 1024 * 1024 {
            let mut buf = vec![0u8; size as usize];
            f.read_exact(&mut buf).ok()?;
            let frame_unsync = ver == 4 && (fhdr[9] & 0x02) != 0;
            let mut payload: &[u8] = strip_id3_frame_extra(ver, &fhdr, &buf);
            let unescaped;
            if tag_unsync || frame_unsync {
                unescaped = unescape_unsync(payload);
                payload = &unescaped;
            }
            if let Some((pic_type, img)) = parse_apic_payload(payload) {
                if pic_type == 3 {
                    return Some(img);
                }
                if fallback_img.is_none() {
                    fallback_img = Some(img);
                }
            }
        }
        pos += 10 + size;
    }
    fallback_img
}

fn parse_flac_picture_block(buf: &[u8]) -> Option<(u32, Vec<u8>)> {
    if buf.len() < 32 {
        return None;
    }
    let pic_type = be_u32(&buf[0..4]);
    let mut off = 4usize;
    let mime_len = be_u32(buf.get(off..off + 4)?) as usize;
    off = off.checked_add(4)?.checked_add(mime_len)?;
    let desc_len = be_u32(buf.get(off..off + 4)?) as usize;
    off = off.checked_add(4)?.checked_add(desc_len)?.checked_add(16)?;
    let data_len = be_u32(buf.get(off..off + 4)?) as usize;
    off = off.checked_add(4)?;
    let end = off.checked_add(data_len)?;
    if data_len > 0 && end <= buf.len() && starts_with_image_magic(&buf[off..end]) {
        return Some((pic_type, buf[off..end].to_vec()));
    }
    if let Some(magic_pos) = find_image_magic(buf) {
        return Some((pic_type, buf[magic_pos..].to_vec()));
    }
    None
}

fn extract_flac_cover(path: &Path) -> Option<Vec<u8>> {
    let mut f = File::open(path).ok()?;
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).ok()?;
    if &magic != b"fLaC" {
        return None;
    }
    let mut fallback_img: Option<Vec<u8>> = None;
    loop {
        let mut bhdr = [0u8; 4];
        f.read_exact(&mut bhdr).ok()?;
        let is_last = (bhdr[0] & 0x80) != 0;
        let btype = bhdr[0] & 0x7F;
        let len = ((bhdr[1] as u32) << 16) | ((bhdr[2] as u32) << 8) | (bhdr[3] as u32);
        if btype == 6 && len <= 16 * 1024 * 1024 && len >= 32 {
            let mut buf = vec![0u8; len as usize];
            f.read_exact(&mut buf).ok()?;
            if let Some((pic_type, img)) = parse_flac_picture_block(&buf) {
                if pic_type == 3 {
                    return Some(img);
                }
                if fallback_img.is_none() {
                    fallback_img = Some(img);
                }
            }
        } else {
            f.seek(SeekFrom::Current(len as i64)).ok()?;
        }
        if is_last {
            break;
        }
    }
    fallback_img
}

fn parse_apic_payload(buf: &[u8]) -> Option<(u8, Vec<u8>)> {
    if buf.len() < 4 {
        return None;
    }
    let enc = buf[0];
    let mut idx = 1;
    // MIME type (null-terminated ASCII)
    while idx < buf.len() && buf[idx] != 0 {
        idx += 1;
    }
    idx += 1; // skip null
    let mut pic_type = 0u8;
    if idx < buf.len() {
        pic_type = buf[idx];
        idx += 1;
    }
    if idx < buf.len() {
        // Description (null-terminated, encoding-dependent)
        if enc == 1 || enc == 2 {
            while idx + 1 < buf.len() {
                if buf[idx] == 0 && buf[idx + 1] == 0 {
                    idx += 2;
                    break;
                }
                idx += 2;
            }
        } else {
            while idx < buf.len() && buf[idx] != 0 {
                idx += 1;
            }
            idx += 1;
        }
    }
    if idx < buf.len() && starts_with_image_magic(&buf[idx..]) {
        return Some((pic_type, buf[idx..].to_vec()));
    }
    if let Some(magic_pos) = find_image_magic(buf) {
        return Some((pic_type, buf[magic_pos..].to_vec()));
    }
    None
}

/// Быстрая оценка длительности MP3 по первому фрейму и заголовку Xing/Info.
fn estimate_mp3_duration(f: &mut File, audio_offset: u64, file_size: u64) -> f32 {
    if f.seek(SeekFrom::Start(audio_offset)).is_err() {
        return 0.0;
    }
    let mut buf = vec![0u8; 16384];
    let n = f.read(&mut buf).unwrap_or(0);
    if n < 4 {
        return 0.0;
    }
    let buf = &buf[..n];

    let mut i = 0;
    while i + 4 <= buf.len() {
        if buf[i] == 0xFF && (buf[i + 1] & 0xE0) == 0xE0 {
            let b1 = buf[i + 1];
            let b2 = buf[i + 2];
            let b3 = buf[i + 3];

            let version_bits = (b1 >> 3) & 0x03;
            let layer_bits = (b1 >> 1) & 0x03;
            let bitrate_idx = (b2 >> 4) & 0x0F;
            let sr_idx = (b2 >> 2) & 0x03;
            let channel_mode = (b3 >> 6) & 0x03;

            if version_bits != 1 && layer_bits == 1 && bitrate_idx > 0 && bitrate_idx < 15 && sr_idx < 3 {
                let sample_rate: u32 = match version_bits {
                    3 => [44100, 48000, 32000][sr_idx as usize],
                    2 => [22050, 24000, 16000][sr_idx as usize],
                    0 => [11025, 12000, 8000][sr_idx as usize],
                    _ => 44100,
                };
                let samples_per_frame: f32 = if version_bits == 3 { 1152.0 } else { 576.0 };

                // Проверяем Xing / Info
                let side_info = if version_bits == 3 {
                    if channel_mode == 3 { 17 } else { 32 }
                } else if channel_mode == 3 {
                    9
                } else {
                    17
                };
                let xing_pos = i + 4 + side_info;
                if xing_pos + 12 <= buf.len() {
                    let tag = &buf[xing_pos..xing_pos + 4];
                    if tag == b"Xing" || tag == b"Info" {
                        let xflags = be_u32(&buf[xing_pos + 4..xing_pos + 8]);
                        if xflags & 0x01 != 0 {
                            let frames = be_u32(&buf[xing_pos + 8..xing_pos + 12]);
                            if frames > 0 {
                                return (frames as f32 * samples_per_frame) / sample_rate as f32;
                            }
                        }
                    }
                }

                // Проверяем Fraunhofer VBRI (всегда по смещению +32 от заголовка фрейма)
                let vbri_pos = i + 4 + 32;
                if vbri_pos + 18 <= buf.len() && &buf[vbri_pos..vbri_pos + 4] == b"VBRI" {
                    let frames = be_u32(&buf[vbri_pos + 14..vbri_pos + 18]);
                    if frames > 0 {
                        return (frames as f32 * samples_per_frame) / sample_rate as f32;
                    }
                }

                // Fallback по CBR битрейту с подтверждением второго валидного MP3-фрейма
                let kbps: u32 = if version_bits == 3 {
                    [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0][bitrate_idx as usize]
                } else {
                    [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0][bitrate_idx as usize]
                };
                if kbps > 0 && file_size > audio_offset {
                    let padding = ((b2 >> 1) & 0x01) as u32;
                    let coeff: u32 = if version_bits == 3 { 144_000 } else { 72_000 };
                    let frame_len = ((coeff * kbps) / sample_rate + padding) as usize;
                    let next_ok = if frame_len >= 4 && i + frame_len + 4 <= buf.len() {
                        let nb0 = buf[i + frame_len];
                        let nb1 = buf[i + frame_len + 1];
                        let nb2 = buf[i + frame_len + 2];
                        let n_ver = (nb1 >> 3) & 0x03;
                        let n_lay = (nb1 >> 1) & 0x03;
                        let n_br = (nb2 >> 4) & 0x0F;
                        let n_sr = (nb2 >> 2) & 0x03;
                        nb0 == 0xFF
                            && (nb1 & 0xE0) == 0xE0
                            && n_ver == version_bits
                            && n_lay == 1
                            && n_br > 0
                            && n_br < 15
                            && n_sr == sr_idx
                    } else {
                        true
                    };
                    if next_ok {
                        let audio_bytes = (file_size - audio_offset) as f32;
                        return (audio_bytes * 8.0) / (kbps as f32 * 1000.0);
                    }
                }
            }
        }
        i += 1;
    }
    0.0
}

fn decode_cover_straight_bgra(bytes: &[u8], max_dim: u32) -> Option<(u32, u32, Vec<u8>)> {
    if max_dim == 0 {
        return None;
    }
    let img = image::load_from_memory(bytes).ok()?;
    let w = img.width();
    let h = img.height();
    if w == 0 || h == 0 {
        return None;
    }
    let side = w.min(h);
    let x = (w - side) / 2;
    let y = (h - side) / 2;
    let cropped = img.crop_imm(x, y, side, side);
    let resized = cropped.resize_exact(max_dim, max_dim, image::imageops::FilterType::Triangle);
    let rgba = resized.to_rgba8();
    let mut bgra = rgba.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2); // RGBA -> BGRA
    }
    Some((max_dim, max_dim, bgra))
}

/// Декодирует байты обложки (JPEG/PNG/WebP) и уменьшает до квадрата max_dim x max_dim в формате
/// premultiplied BGRA для прямой передачи в ID2D1HwndRenderTarget::CreateBitmap.
pub fn decode_cover_bgra(bytes: &[u8], max_dim: u32) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h, mut bgra) = decode_cover_straight_bgra(bytes, max_dim)?;
    for px in bgra.chunks_exact_mut(4) {
        let a = px[3];
        if a < 255 {
            let af = a as f32 / 255.0;
            px[0] = (px[0] as f32 * af).round() as u8;
            px[1] = (px[1] as f32 * af).round() as u8;
            px[2] = (px[2] as f32 * af).round() as u8;
        }
    }
    Some((w, h, bgra))
}

/// Декодирует изображение в пред-скруглённый квадрат BGRA с premultiplied alpha
/// для сверхбыстрой отрисовки через DrawBitmap без создания GPU-кистей.
pub fn decode_cover_rounded_bgra(
    bytes: &[u8],
    size: u32,
    radius: f32,
) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h, mut bgra) = decode_cover_straight_bgra(bytes, size)?;
    let half = size as f32 * 0.5;
    let r = if radius.is_finite() {
        radius.clamp(0.0, half)
    } else {
        0.0
    };
    for py_i in 0..h {
        let fy = (py_i as f32 + 0.5 - half).abs() - (half - r);
        for px_i in 0..w {
            let fx = (px_i as f32 + 0.5 - half).abs() - (half - r);
            let dist = fx.max(0.0).hypot(fy.max(0.0)) + fx.max(fy).min(0.0) - r;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            let idx = ((py_i * w + px_i) * 4) as usize;
            if cov <= 0.0 {
                bgra[idx] = 0;
                bgra[idx + 1] = 0;
                bgra[idx + 2] = 0;
                bgra[idx + 3] = 0;
            } else {
                let a = (bgra[idx + 3] as f32 / 255.0) * cov;
                bgra[idx] = (bgra[idx] as f32 * a).round() as u8;
                bgra[idx + 1] = (bgra[idx + 1] as f32 * a).round() as u8;
                bgra[idx + 2] = (bgra[idx + 2] as f32 * a).round() as u8;
                bgra[idx + 3] = (a * 255.0).round() as u8;
            }
        }
    }
    Some((w, h, bgra))
}

/// Извлекает доминирующий цвет по внешней рамке обложки (BGRA, 0 аллокаций).
/// Учитывает насыщенность и отсекает около-чёрные пиксели, чтобы при красной
/// середине и синих краях корректно брался именно синий цвет краёв.
pub fn extract_border_color_bgra(w: u32, h: u32, bgra: &[u8]) -> [u8; 3] {
    let Some(needed) = bgra_len_checked(w, h) else {
        return [230, 232, 245];
    };
    if w < 4 || h < 4 || bgra.len() < needed {
        return [230, 232, 245];
    }
    let border = (w.min(h) / 10).max(2);
    let mut sum_r = 0.0_f32;
    let mut sum_g = 0.0_f32;
    let mut sum_b = 0.0_f32;
    let mut sum_w = 0.0_f32;

    let mut raw_r = 0.0_f32;
    let mut raw_g = 0.0_f32;
    let mut raw_b = 0.0_f32;
    let mut raw_cnt = 0.0_f32;

    let mut y = 0;
    while y < h {
        let row_edge = y < border || y >= h - border;
        let mut x = 0;
        while x < w {
            if row_edge || x < border || x >= w - border {
                let idx = ((y * w + x) * 4) as usize;
                let b = bgra[idx] as f32;
                let g = bgra[idx + 1] as f32;
                let r = bgra[idx + 2] as f32;

                raw_r += r;
                raw_g += g;
                raw_b += b;
                raw_cnt += 1.0;

                let max_c = r.max(g).max(b);
                let min_c = r.min(g).min(b);
                let sat = (max_c - min_c) / 255.0;
                let lum = (0.299 * r + 0.587 * g + 0.114 * b) / 255.0;
                let w_px = (sat * sat * 3.2 + 0.14) * if lum < 0.08 { 0.10 } else { 1.0 };

                sum_r += r * w_px;
                sum_g += g * w_px;
                sum_b += b * w_px;
                sum_w += w_px;
            }
            x += 3;
        }
        y += 3;
    }

    let (mut r, mut g, mut b) = if sum_w > 0.01 {
        (sum_r / sum_w, sum_g / sum_w, sum_b / sum_w)
    } else if raw_cnt > 0.0 {
        (raw_r / raw_cnt, raw_g / raw_cnt, raw_b / raw_cnt)
    } else {
        return [230, 232, 245];
    };

    let max_v = r.max(g).max(b);
    if max_v <= 6.0 {
        return [195, 200, 218];
    }
    if max_v < 96.0 {
        let scale = 110.0 / max_v;
        r *= scale;
        g *= scale;
        b *= scale;
    }

    [
        r.round().clamp(0.0, 255.0) as u8,
        g.round().clamp(0.0, 255.0) as u8,
        b.round().clamp(0.0, 255.0) as u8,
    ]
}

/// Извлекает палитру из `bands` цветов слева направо по обложке для эквалайзера (без фиолетовых подмен).
pub fn extract_cover_eq_palette_bgra(w: u32, h: u32, bgra: &[u8], bands: usize) -> Vec<[u8; 3]> {
    let Some(needed) = bgra_len_checked(w, h) else {
        return vec![[215, 220, 232]; bands];
    };
    if w < 4 || h < 4 || bgra.len() < needed || bands == 0 {
        return vec![[215, 220, 232]; bands];
    }

    let step_x = (w / 120).clamp(1, 4);
    let step_y = (h / 120).clamp(1, 4);
    let mut cols: Vec<[f32; 3]> = Vec::with_capacity(bands);

    for i in 0..bands {
        let x0 = ((i as f32 / bands as f32) * w as f32).floor() as u32;
        let x1 = (((i + 1) as f32 / bands as f32) * w as f32).ceil() as u32;
        let x_start = x0.min(w - 1);
        let x_end = x1.max(x_start + 1).min(w);

        let mut sum_r = 0.0_f32;
        let mut sum_g = 0.0_f32;
        let mut sum_b = 0.0_f32;
        let mut sum_w = 0.0_f32;

        let mut raw_r = 0.0_f32;
        let mut raw_g = 0.0_f32;
        let mut raw_b = 0.0_f32;
        let mut raw_cnt = 0.0_f32;

        let mut y = 0;
        while y < h {
            let mut x = x_start;
            while x < x_end {
                let idx = ((y * w + x) * 4) as usize;
                let b = bgra[idx] as f32;
                let g = bgra[idx + 1] as f32;
                let r = bgra[idx + 2] as f32;

                raw_r += r;
                raw_g += g;
                raw_b += b;
                raw_cnt += 1.0;

                let max_c = r.max(g).max(b);
                let min_c = r.min(g).min(b);
                let sat = (max_c - min_c) / 255.0;
                let lum = (0.299 * r + 0.587 * g + 0.114 * b) / 255.0;
                let lum_w = if lum < 0.08 {
                    0.08
                } else if lum < 0.18 {
                    0.45
                } else {
                    1.0
                };
                let w_px = (0.35 + sat * 1.8) * lum_w;

                sum_r += r * w_px;
                sum_g += g * w_px;
                sum_b += b * w_px;
                sum_w += w_px;

                x += step_x;
            }
            y += step_y;
        }

        let col = if sum_w > 1e-3 {
            [sum_r / sum_w, sum_g / sum_w, sum_b / sum_w]
        } else if raw_cnt > 0.0 {
            [raw_r / raw_cnt, raw_g / raw_cnt, raw_b / raw_cnt]
        } else {
            [215.0, 220.0, 232.0]
        };
        cols.push(col);
    }

    // 2 прохода горизонтального сглаживания [0.25, 0.5, 0.25] для плавного перетекания полос
    for _ in 0..2 {
        let prev = cols.clone();
        for i in 0..bands {
            let l = if i == 0 { prev[0] } else { prev[i - 1] };
            let c = prev[i];
            let r = if i + 1 >= bands { prev[bands - 1] } else { prev[i + 1] };
            cols[i] = [
                l[0] * 0.25 + c[0] * 0.5 + r[0] * 0.25,
                l[1] * 0.25 + c[1] * 0.5 + r[1] * 0.25,
                l[2] * 0.25 + c[2] * 0.5 + r[2] * 0.25,
            ];
        }
    }

    // Аккуратная подтяжка насыщенности (1.18x) и читаемости на тёмном фоне без искажения тона
    let mut out = Vec::with_capacity(bands);
    for [r0, g0, b0] in cols {
        let luma = 0.299 * r0 + 0.587 * g0 + 0.114 * b0;
        let mut r = (luma + (r0 - luma) * 1.18).max(0.0);
        let mut g = (luma + (g0 - luma) * 1.18).max(0.0);
        let mut b = (luma + (b0 - luma) * 1.18).max(0.0);

        let max_c = r.max(g).max(b);
        if max_c < 4.0 {
            out.push([185, 190, 200]);
            continue;
        }
        if max_c < 125.0 {
            let scale = 125.0 / max_c;
            r *= scale;
            g *= scale;
            b *= scale;
        }
        if max_c < 18.0 {
            let t = (max_c / 18.0).clamp(0.0, 1.0);
            r = 185.0 * (1.0 - t) + r * t;
            g = 190.0 * (1.0 - t) + g * t;
            b = 200.0 * (1.0 - t) + b * t;
        }
        out.push([
            r.round().clamp(0.0, 255.0) as u8,
            g.round().clamp(0.0, 255.0) as u8,
            b.round().clamp(0.0, 255.0) as u8,
        ]);
    }
    out
}

pub const RADIAL_BARS: usize = 24;

/// Снимает 24 цвета по окружности обложки (от 12 часов по часовой стрелке) для радиального эквалайзера.
pub fn extract_ring_colors_bgra(w: u32, h: u32, bgra: &[u8]) -> [[u8; 3]; RADIAL_BARS] {
    let mut out = [[230, 232, 245]; RADIAL_BARS];
    let Some(needed) = bgra_len_checked(w, h) else {
        return out;
    };
    if w < 4 || h < 4 || bgra.len() < needed {
        return out;
    }
    let base_edge = extract_border_color_bgra(w, h, bgra);
    let edge_r = base_edge[0] as f32 / 255.0;
    let edge_g = base_edge[1] as f32 / 255.0;
    let edge_b = base_edge[2] as f32 / 255.0;

    for (i, slot) in out.iter_mut().enumerate() {
        let theta = (i as f32 / RADIAL_BARS as f32) * std::f32::consts::TAU
            - std::f32::consts::FRAC_PI_2;
        let mut sum_r = 0.0_f32;
        let mut sum_g = 0.0_f32;
        let mut sum_b = 0.0_f32;
        let mut count = 0.0_f32;

        for &dt in &[-0.08_f32, 0.0, 0.08] {
            let a = theta + dt;
            let (ca, sa) = (a.cos(), a.sin());
            for &rad in &[0.78_f32, 0.88, 0.96] {
                let u = ca * rad;
                let v = sa * rad;
                let sx = ((0.5 + 0.5 * u) * (w as f32 - 1.0))
                    .round()
                    .clamp(0.0, (w - 1) as f32) as u32;
                let sy = ((0.5 + 0.5 * v) * (h as f32 - 1.0))
                    .round()
                    .clamp(0.0, (h - 1) as f32) as u32;
                let idx = ((sy * w + sx) * 4) as usize;
                sum_b += bgra[idx] as f32 / 255.0;
                sum_g += bgra[idx + 1] as f32 / 255.0;
                sum_r += bgra[idx + 2] as f32 / 255.0;
                count += 1.0;
            }
        }

        let inv = 1.0 / count.max(1.0);
        let r0 = sum_r * inv;
        let g0 = sum_g * inv;
        let b0 = sum_b * inv;
        let luma0 = 0.299 * r0 + 0.587 * g0 + 0.114 * b0;
        let mut r = (luma0 + (r0 - luma0) * 1.28).clamp(0.0, 1.0);
        let mut g = (luma0 + (g0 - luma0) * 1.28).clamp(0.0, 1.0);
        let mut b = (luma0 + (b0 - luma0) * 1.28).clamp(0.0, 1.0);

        let luma = 0.299 * r + 0.587 * g + 0.114 * b;
        if luma < 0.12 {
            r = (r * 0.65 + edge_r * 0.35).clamp(0.0, 1.0);
            g = (g * 0.65 + edge_g * 0.35).clamp(0.0, 1.0);
            b = (b * 0.65 + edge_b * 0.35).clamp(0.0, 1.0);
        }
        let luma_after = 0.299 * r + 0.587 * g + 0.114 * b;
        if luma_after < 0.18 {
            let lift = (0.18 - luma_after) * 0.85;
            r = (r + lift).clamp(0.0, 1.0);
            g = (g + lift).clamp(0.0, 1.0);
            b = (b + lift).clamp(0.0, 1.0);
        }

        *slot = [
            (r * 255.0).round().clamp(0.0, 255.0) as u8,
            (g * 255.0).round().clamp(0.0, 255.0) as u8,
            (b * 255.0).round().clamp(0.0, 255.0) as u8,
        ];
    }

    out
}

/// Строит направленную многоцветную ауру 64×64 (BGRA premultiplied) по внешним краям обложки:
/// верх обложки светится вверх своим цветом, низ — вниз, левый край — влево, правый — вправо.
pub fn build_directional_aura_bgra(
    w: u32,
    h: u32,
    bgra: &[u8],
    circular: bool,
) -> Option<(u32, u32, Vec<u8>)> {
    let needed = bgra_len_checked(w, h)?;
    if w < 4 || h < 4 || bgra.len() < needed {
        return None;
    }
    const SZ: usize = 64;
    const PAD: usize = 16;
    const INNER_END: usize = SZ - PAD; // 48

    let mut buf = vec![[0.0_f32; 4]; SZ * SZ];
    for oy in PAD..INNER_END {
        let v = ((oy - PAD) as f32 + 0.5) / 16.0 - 1.0;
        for ox in PAD..INNER_END {
            let u = ((ox - PAD) as f32 + 0.5) / 16.0 - 1.0;
            let r = if circular {
                let d = (u * u + v * v).sqrt();
                if d > 1.0 {
                    continue;
                }
                d
            } else {
                u.abs().max(v.abs())
            };
            if r < 0.45 {
                continue;
            }
            let target_r = 0.78 + ((r - 0.45) / 0.55) * 0.20;
            let scale = target_r / r.max(0.001);
            let sx = ((0.5 + 0.5 * u * scale) * (w as f32 - 1.0))
                .round()
                .clamp(0.0, (w - 1) as f32) as u32;
            let sy = ((0.5 + 0.5 * v * scale) * (h as f32 - 1.0))
                .round()
                .clamp(0.0, (h - 1) as f32) as u32;
            let idx = ((sy * w + sx) * 4) as usize;
            let b_c = bgra[idx] as f32 / 255.0;
            let g_c = bgra[idx + 1] as f32 / 255.0;
            let r_c = bgra[idx + 2] as f32 / 255.0;

            let luma = 0.299 * r_c + 0.587 * g_c + 0.114 * b_c;
            let r_sat = (luma + (r_c - luma) * 1.22).clamp(0.0, 1.0);
            let g_sat = (luma + (g_c - luma) * 1.22).clamp(0.0, 1.0);
            let b_sat = (luma + (b_c - luma) * 1.22).clamp(0.0, 1.0);

            let a = ((r - 0.45) / 0.13).clamp(0.0, 1.0);
            buf[oy * SZ + ox] = [r_sat * a, g_sat * a, b_sat * a, a];
        }
    }

    let mut tmp = vec![[0.0_f32; 4]; SZ * SZ];
    for &rad in &[5_isize, 5_isize, 4_isize] {
        // Горизонтальный проход
        for y in 0..SZ {
            let row = y * SZ;
            for x in 0..SZ {
                let x0 = (x as isize - rad).max(0) as usize;
                let x1 = (x as isize + rad).min((SZ - 1) as isize) as usize;
                let inv = 1.0 / (x1 - x0 + 1) as f32;
                let mut acc = [0.0_f32; 4];
                for xx in x0..=x1 {
                    let p = buf[row + xx];
                    acc[0] += p[0];
                    acc[1] += p[1];
                    acc[2] += p[2];
                    acc[3] += p[3];
                }
                tmp[row + x] = [acc[0] * inv, acc[1] * inv, acc[2] * inv, acc[3] * inv];
            }
        }
        // Вертикальный проход
        for x in 0..SZ {
            for y in 0..SZ {
                let y0 = (y as isize - rad).max(0) as usize;
                let y1 = (y as isize + rad).min((SZ - 1) as isize) as usize;
                let inv = 1.0 / (y1 - y0 + 1) as f32;
                let mut acc = [0.0_f32; 4];
                for yy in y0..=y1 {
                    let p = tmp[yy * SZ + x];
                    acc[0] += p[0];
                    acc[1] += p[1];
                    acc[2] += p[2];
                    acc[3] += p[3];
                }
                buf[y * SZ + x] = [acc[0] * inv, acc[1] * inv, acc[2] * inv, acc[3] * inv];
            }
        }
    }

    let mut out = vec![0_u8; SZ * SZ * 4];
    let boost = 1.48_f32;
    for (i, p) in buf.iter().enumerate() {
        let a = (p[3] * boost).clamp(0.0, 1.0);
        let r = (p[0] * boost).clamp(0.0, a);
        let g = (p[1] * boost).clamp(0.0, a);
        let b = (p[2] * boost).clamp(0.0, a);
        let o = i * 4;
        out[o] = (b * 255.0).round() as u8;
        out[o + 1] = (g * 255.0).round() as u8;
        out[o + 2] = (r * 255.0).round() as u8;
        out[o + 3] = (a * 255.0).round() as u8;
    }
    Some((SZ as u32, SZ as u32, out))
}

/// Загружает картинку из файла и готовит пред-скруглённую аватарку BGRA.
pub fn decode_image_file_rounded_bgra(
    path: &Path,
    size: u32,
    radius: f32,
) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = fs::read(path).ok()?;
    decode_cover_rounded_bgra(&bytes, size, radius)
}

/// Загружает фоновое фото с сохранением пропорций (ограничение по большей стороне) и premultiplied BGRA.
pub fn decode_image_file_bgra_max(
    path: &Path,
    max_dim: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    if max_dim == 0 {
        return None;
    }
    let img = image::open(path).ok()?;
    let w = img.width();
    let h = img.height();
    if w == 0 || h == 0 {
        return None;
    }
    let img = if w > max_dim || h > max_dim {
        img.resize(max_dim, max_dim, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rw = img.width().max(1);
    let rh = img.height().max(1);
    let mut bgra = img.to_rgba8().into_raw();
    for px in bgra.chunks_exact_mut(4) {
        let r = px[0];
        let g = px[1];
        let b = px[2];
        let a = px[3];
        if a == 255 {
            px[0] = b;
            px[1] = g;
            px[2] = r;
        } else {
            let af = a as f32 / 255.0;
            px[0] = (b as f32 * af).round() as u8;
            px[1] = (g as f32 * af).round() as u8;
            px[2] = (r as f32 * af).round() as u8;
        }
    }
    Some((rw, rh, bgra))
}

/// Быстрое двухпроходное размытие (separable sliding-window box blur) для premultiplied BGRA.
/// Сложность O(w * h), не зависит от радиуса.
pub fn blur_bgra(w: u32, h: u32, src: &[u8], radius: u32) -> Vec<u8> {
    let wu = w as usize;
    let hu = h as usize;
    let Some(needed) = bgra_len_checked(w, h) else {
        return src.to_vec();
    };
    if radius == 0 || wu == 0 || hu == 0 || src.len() < needed {
        return src.to_vec();
    }
    let r = (radius as usize).min(wu.max(hu));
    let mut pass = vec![0u8; wu * hu * 4];
    let mut dst = vec![0u8; wu * hu * 4];

    // Горизонтальный проход
    for y in 0..hu {
        let row_off = y * wu * 4;
        let mut sb = 0u32;
        let mut sg = 0u32;
        let mut sr = 0u32;
        let mut sa = 0u32;
        let init_r = r.min(wu - 1);
        for x in 0..=init_r {
            let p = row_off + x * 4;
            sb += src[p] as u32;
            sg += src[p + 1] as u32;
            sr += src[p + 2] as u32;
            sa += src[p + 3] as u32;
        }
        // Добираем левую границу зеркально/по краю, чтобы не темнело
        for _ in 0..r {
            sb += src[row_off] as u32;
            sg += src[row_off + 1] as u32;
            sr += src[row_off + 2] as u32;
            sa += src[row_off + 3] as u32;
        }
        for _ in (init_r + 1)..=r {
            let p = row_off + (wu - 1) * 4;
            sb += src[p] as u32;
            sg += src[p + 1] as u32;
            sr += src[p + 2] as u32;
            sa += src[p + 3] as u32;
        }
        let win = (r * 2 + 1) as u32;
        for x in 0..wu {
            let dp = row_off + x * 4;
            pass[dp] = (sb / win).min(255) as u8;
            pass[dp + 1] = (sg / win).min(255) as u8;
            pass[dp + 2] = (sr / win).min(255) as u8;
            pass[dp + 3] = (sa / win).min(255) as u8;

            let left_x = if x >= r { x - r } else { 0 };
            let right_x = (x + r + 1).min(wu - 1);
            let lp = row_off + left_x * 4;
            let rp = row_off + right_x * 4;
            sb = sb + src[rp] as u32 - src[lp] as u32;
            sg = sg + src[rp + 1] as u32 - src[lp + 1] as u32;
            sr = sr + src[rp + 2] as u32 - src[lp + 2] as u32;
            sa = sa + src[rp + 3] as u32 - src[lp + 3] as u32;
        }
    }

    // Вертикальный проход
    for x in 0..wu {
        let mut sb = 0u32;
        let mut sg = 0u32;
        let mut sr = 0u32;
        let mut sa = 0u32;
        let init_r = r.min(hu - 1);
        for y in 0..=init_r {
            let p = (y * wu + x) * 4;
            sb += pass[p] as u32;
            sg += pass[p + 1] as u32;
            sr += pass[p + 2] as u32;
            sa += pass[p + 3] as u32;
        }
        for _ in 0..r {
            let p = x * 4;
            sb += pass[p] as u32;
            sg += pass[p + 1] as u32;
            sr += pass[p + 2] as u32;
            sa += pass[p + 3] as u32;
        }
        for _ in (init_r + 1)..=r {
            let p = ((hu - 1) * wu + x) * 4;
            sb += pass[p] as u32;
            sg += pass[p + 1] as u32;
            sr += pass[p + 2] as u32;
            sa += pass[p + 3] as u32;
        }
        let win = (r * 2 + 1) as u32;
        for y in 0..hu {
            let dp = (y * wu + x) * 4;
            dst[dp] = (sb / win).min(255) as u8;
            dst[dp + 1] = (sg / win).min(255) as u8;
            dst[dp + 2] = (sr / win).min(255) as u8;
            dst[dp + 3] = (sa / win).min(255) as u8;

            let top_y = if y >= r { y - r } else { 0 };
            let bot_y = (y + r + 1).min(hu - 1);
            let tp = (top_y * wu + x) * 4;
            let bp = (bot_y * wu + x) * 4;
            sb = sb + pass[bp] as u32 - pass[tp] as u32;
            sg = sg + pass[bp + 1] as u32 - pass[tp + 1] as u32;
            sr = sr + pass[bp + 2] as u32 - pass[tp + 2] as u32;
            sa = sa + pass[bp + 3] as u32 - pass[tp + 3] as u32;
        }
    }

    dst
}

pub fn format_time(secs: f32) -> String {
    let clean = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
    let s = clean.round() as u32;
    let m = s / 60;
    let r = s % 60;
    format!("{m:02}:{r:02}")
}

pub fn format_mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 100.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}
