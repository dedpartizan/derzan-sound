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
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};

use crate::lyrics::{LyricLine, LyricsData};

const WHISPER_ZIP_URL: &str =
    "https://github.com/ggml-org/whisper.cpp/releases/download/v1.8.3/whisper-bin-x64.zip";
const WHISPER_MODEL_NAME: &str = "ggml-small-q5_1.bin";
const WHISPER_MODEL_URLS: &[&str] = &[
    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin",
    "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin",
];
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static WHISPER_SETUP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static TMP_NONCE: AtomicU64 = AtomicU64::new(1);

#[link(name = "kernel32")]
extern "system" {
    fn GetShortPathNameW(lpsz_short_path: *const u16, lpsz_long_path: *mut u16, cch_buffer: u32) -> u32;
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

/// Пытается получить короткий ASCII 8.3-путь для ANSI-бинарников вроде whisper-cli.exe,
/// если путь содержит не-ASCII символы (например, кириллицу в имени пользователя Windows).
fn to_ansi_safe_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s.is_ascii() {
        return s.into_owned();
    }
    let wide: Vec<u16> = OsStr::new(path).encode_wide().chain(std::iter::once(0)).collect();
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
    // ggml-small-q5_1.bin весит ~190 МБ; фильтруем как обрезанные (<120 МБ), так и битые склейки (>260 МБ)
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
    // Магические байты ggml ("lmgg" / 0x67676d6c в little-endian или "ggml")
    &magic == b"lmgg" || &magic == b"ggml" || &magic == b"tfgg" || &magic == b"ggjt"
}

fn ensure_whisper_ready(
    dir: &Path,
    hwnd_raw: usize,
    report: &dyn Fn(&str),
) -> Result<(PathBuf, PathBuf), String> {
    let lock = WHISPER_SETUP_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let en = crate::ui::is_en_global();
    fs::create_dir_all(dir).map_err(|e| {
        if en {
            format!("Failed to create whisper folder: {e}")
        } else {
            format!("Не удалось создать папку whisper: {e}")
        }
    })?;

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
            .set("User-Agent", "DerzanSound/1.0")
            .call()
            .map_err(|e| {
                if en {
                    format!("Failed to download whisper.cpp: {e}")
                } else {
                    format!("Не удалось скачать whisper.cpp: {e}")
                }
            })?;

        let mut reader = resp.into_reader();
        let mut f = File::create(&zip_path).map_err(|e| {
            if en {
                format!("Failed to create zip: {e}")
            } else {
                format!("Ошибка создания zip: {e}")
            }
        })?;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buf).map_err(|e| {
                if en {
                    format!("Error downloading whisper.cpp: {e}")
                } else {
                    format!("Ошибка загрузки whisper.cpp: {e}")
                }
            })?;
            if n == 0 {
                break;
            }
            f.write_all(&buf[..n]).map_err(|e| {
                if en {
                    format!("Error writing whisper.zip: {e}")
                } else {
                    format!("Ошибка записи whisper.zip: {e}")
                }
            })?;
        }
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
        let out = run_command_with_timeout(&mut ps, Duration::from_secs(90), hwnd_raw).map_err(
            |e| {
                let _ = fs::remove_file(&zip_path);
                if en {
                    format!("Failed to unpack whisper.zip: {e}")
                } else {
                    format!("Не удалось распаковать whisper.zip: {e}")
                }
            },
        )?;
        let _ = fs::remove_file(&zip_path);
        if !out.success {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(if en {
                format!(
                    "Failed to unpack whisper.cpp: {}",
                    err.lines().next().unwrap_or("unknown")
                )
            } else {
                format!(
                    "Ошибка распаковки whisper.cpp: {}",
                    err.lines().next().unwrap_or("неизвестно")
                )
            });
        }

        find_whisper_cli(dir).ok_or_else(|| {
            if en {
                "whisper-cli.exe not found after unpacking".to_string()
            } else {
                "whisper-cli.exe не найден после распаковки".to_string()
            }
        })?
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

fn probe_model_url() -> Option<(&'static str, u64, bool)> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .build();
    for &url in WHISPER_MODEL_URLS {
        if let Ok(resp) = agent
            .head(url)
            .set("User-Agent", "DerzanSound/1.0")
            .call()
        {
            let len = resp
                .header("content-length")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            let ranges = resp
                .header("accept-ranges")
                .map(|v| v.to_ascii_lowercase().contains("bytes"))
                .unwrap_or(false);
            if (100_000_000..=260_000_000).contains(&len) {
                return Some((url, len, ranges));
            }
        }
    }
    None
}

fn download_range_part(
    url: &str,
    part_path: &Path,
    start: u64,
    end: u64,
    counter: &Arc<AtomicU64>,
) -> Result<(), String> {
    let expected = end - start + 1;
    let mut last_err = String::new();
    for _attempt in 0..3 {
        let mut resume_from = fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
        if resume_from == expected {
            return Ok(());
        }
        if resume_from > expected {
            let _ = counter.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(resume_from))
            });
            let _ = fs::remove_file(part_path);
            resume_from = 0;
        }
        let req_start = start + resume_from;
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(12))
            .timeout_read(Duration::from_secs(60))
            .build();
        let resp = match agent
            .get(url)
            .set("User-Agent", "DerzanSound/1.0")
            .set("Range", &format!("bytes={req_start}-{end}"))
            .call()
        {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("{e}");
                continue;
            }
        };

        // Строго требуем HTTP 206 Partial Content: если прокси/CDN отдал 200 OK целиком,
        // прерываем многопоточную загрузку и переходим на чистый однопоточный fallback!
        if resp.status() != 206 {
            return Err(format!(
                "Range requests unsupported by server (HTTP {})",
                resp.status()
            ));
        }

        let en = crate::ui::is_en_global();
        let mut f = if resume_from > 0 {
            fs::OpenOptions::new()
                .append(true)
                .open(part_path)
                .map_err(|e| {
                    if en {
                        format!("Error resuming part: {e}")
                    } else {
                        format!("Ошибка дозаписи части: {e}")
                    }
                })?
        } else {
            File::create(part_path).map_err(|e| {
                if en {
                    format!("Error creating part: {e}")
                } else {
                    format!("Ошибка создания части: {e}")
                }
            })?
        };

        let mut reader = resp.into_reader();
        let mut buf = vec![0u8; 256 * 1024];
        let mut written_total = resume_from;
        let mut ok = true;
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    written_total = written_total.saturating_add(n as u64);
                    if written_total > expected {
                        ok = false;
                        last_err = "Server returned more bytes than requested range".to_string();
                        break;
                    }
                    f.write_all(&buf[..n]).map_err(|e| {
                        if en {
                            format!("Error writing model part: {e}")
                        } else {
                            format!("Ошибка записи части модели: {e}")
                        }
                    })?;
                    counter.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(e) => {
                    last_err = format!("{e}");
                    ok = false;
                    break;
                }
            }
        }
        let _ = f.flush();
        drop(f);
        let actual_len = fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
        if ok && actual_len == expected {
            return Ok(());
        }
        if actual_len > expected {
            let _ = counter.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(actual_len))
            });
            let _ = fs::remove_file(part_path);
        }
    }
    Err(if last_err.is_empty() {
        if crate::ui::is_en_global() {
            "Failed to finish downloading model chunk".to_string()
        } else {
            "Не удалось докачать фрагмент модели".to_string()
        }
    } else {
        last_err
    })
}

fn download_whisper_model(
    dir: &Path,
    model_path: &Path,
    report: &dyn Fn(&str),
) -> Result<(), String> {
    let en = crate::ui::is_en_global();
    let mut part_paths_to_clean: Vec<PathBuf> = Vec::new();
    if let Some((url, total_size, true)) = probe_model_url() {
        let workers: u64 = 4;
        let chunk_sz = total_size / workers;
        let counter = Arc::new(AtomicU64::new(0));
        let start_time = Instant::now();
        let total_mb = (total_size as f64) / (1024.0 * 1024.0);
        report(&if en {
            format!("Downloading model (small): 0 / {:.0} MB…", total_mb)
        } else {
            format!("Скачиваем модель (small): 0 / {:.0} МБ…", total_mb)
        });

        let mut handles = Vec::with_capacity(workers as usize);
        let mut part_paths = Vec::with_capacity(workers as usize);
        for wi in 0..workers {
            let s = wi * chunk_sz;
            let e = if wi + 1 == workers {
                total_size - 1
            } else {
                (wi + 1) * chunk_sz - 1
            };
            let part_p = dir.join(format!("{WHISPER_MODEL_NAME}.part{wi}"));
            if let Ok(m) = fs::metadata(&part_p) {
                if m.len() <= (e - s + 1) {
                    counter.fetch_add(m.len(), Ordering::Relaxed);
                } else {
                    let _ = fs::remove_file(&part_p);
                }
            }
            part_paths.push(part_p.clone());
            part_paths_to_clean.push(part_p.clone());
            let url_s = url.to_string();
            let c_cl = counter.clone();
            handles.push(thread::spawn(move || {
                download_range_part(&url_s, &part_p, s, e, &c_cl)
            }));
        }

        let mut last_reported_bytes = 0u64;
        while handles.iter().any(|h| !h.is_finished()) {
            thread::sleep(Duration::from_millis(250));
            let done_bytes = counter.load(Ordering::Relaxed);
            if done_bytes >= last_reported_bytes.saturating_add(2 * 1024 * 1024)
                || done_bytes == 0
            {
                last_reported_bytes = done_bytes;
                let done_mb = (done_bytes as f64) / (1024.0 * 1024.0);
                let elapsed = start_time.elapsed().as_secs_f64().max(0.2);
                let speed = done_mb / elapsed;
                report(&if en {
                    format!(
                        "Downloading model (small): {:.0} / {:.0} MB ({:.1} MB/s)…",
                        done_mb, total_mb, speed
                    )
                } else {
                    format!(
                        "Скачиваем модель (small): {:.0} / {:.0} МБ ({:.1} МБ/с)…",
                        done_mb, total_mb, speed
                    )
                });
            }
        }

        let mut all_ok = true;
        for h in handles {
            match h.join() {
                Ok(Ok(())) => {}
                _ => {
                    all_ok = false;
                }
            }
        }

        if all_ok {
            report(if en {
                "Assembling model…"
            } else {
                "Собираем модель…"
            });
            let combined_part = dir.join(format!("{WHISPER_MODEL_NAME}.part"));
            let mut out_f = File::create(&combined_part).map_err(|e| {
                if en {
                    format!("Error assembling model: {e}")
                } else {
                    format!("Ошибка сборки модели: {e}")
                }
            })?;
            let mut copy_buf = vec![0u8; 512 * 1024];
            for pp in &part_paths {
                let mut pf = File::open(pp).map_err(|e| {
                    if en {
                        format!("Error reading part: {e}")
                    } else {
                        format!("Ошибка чтения части: {e}")
                    }
                })?;
                loop {
                    let n = pf.read(&mut copy_buf).map_err(|e| format!("{e}"))?;
                    if n == 0 {
                        break;
                    }
                    out_f.write_all(&copy_buf[..n]).map_err(|e| format!("{e}"))?;
                }
            }
            out_f.flush().map_err(|e| {
                if en {
                    format!("Error saving model: {e}")
                } else {
                    format!("Ошибка сохранения модели: {e}")
                }
            })?;
            drop(out_f);
            for pp in &part_paths {
                let _ = fs::remove_file(pp);
            }
            let combined_len = fs::metadata(&combined_part).map(|m| m.len()).unwrap_or(0);
            if combined_len == total_size && is_valid_ggml_model(&combined_part) {
                if model_path.exists() {
                    let _ = fs::remove_file(model_path);
                }
                fs::rename(&combined_part, model_path).map_err(|e| {
                    if en {
                        format!("Failed to rename model: {e}")
                    } else {
                        format!("Не удалось переименовать модель: {e}")
                    }
                })?;
                return Ok(());
            }
            let _ = fs::remove_file(&combined_part);
        }
    }

    // Удаляем оставшиеся .part0..3 перед однопоточным fallback
    for pp in &part_paths_to_clean {
        let _ = fs::remove_file(pp);
    }

    // Fallback: однопоточная загрузка с первого рабочего зеркала
    let part_path = dir.join(format!("{WHISPER_MODEL_NAME}.part"));
    report(if en {
        "Downloading model (small)…"
    } else {
        "Скачиваем модель (small)…"
    });
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(420))
        .build();
    let mut resp_opt = None;
    let mut last_err = String::new();
    for &url in WHISPER_MODEL_URLS {
        match agent.get(url).set("User-Agent", "DerzanSound/1.0").call() {
            Ok(r) => {
                resp_opt = Some(r);
                break;
            }
            Err(e) => last_err = format!("{e}"),
        }
    }
    let resp = resp_opt.ok_or_else(|| {
        if en {
            format!("Failed to download model: {last_err}")
        } else {
            format!("Не удалось скачать модель: {last_err}")
        }
    })?;
    let expected_total = resp
        .header("content-length")
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| n > 0);
    let total_mb = (expected_total.unwrap_or(190_000_000) as f64) / (1024.0 * 1024.0);

    let mut reader = resp.into_reader();
    let mut f = File::create(&part_path).map_err(|e| {
        if en {
            format!("Error creating model file: {e}")
        } else {
            format!("Ошибка создания файла модели: {e}")
        }
    })?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_reported_mb: u64 = 0;
    let t0 = Instant::now();

    loop {
        let n = reader.read(&mut buf).map_err(|e| {
            if en {
                format!("Error downloading model: {e}")
            } else {
                format!("Ошибка загрузки модели: {e}")
            }
        })?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| {
            if en {
                format!("Error writing model: {e}")
            } else {
                format!("Ошибка записи модели: {e}")
            }
        })?;
        downloaded += n as u64;
        let mb = downloaded / (1024 * 1024);
        if mb >= last_reported_mb + 2 {
            last_reported_mb = mb;
            let speed =
                (downloaded as f64 / (1024.0 * 1024.0)) / t0.elapsed().as_secs_f64().max(0.2);
            report(&if en {
                format!(
                    "Downloading model (small): {mb} / {:.0} MB ({speed:.1} MB/s)…",
                    total_mb
                )
            } else {
                format!(
                    "Скачиваем модель (small): {mb} / {:.0} МБ ({speed:.1} МБ/с)…",
                    total_mb
                )
            });
        }
    }
    f.flush().map_err(|e| {
        if en {
            format!("Error saving model: {e}")
        } else {
            format!("Ошибка сохранения модели: {e}")
        }
    })?;
    drop(f);

    let exact_ok = expected_total.map(|exp| downloaded == exp).unwrap_or(true);
    if !exact_ok || !is_valid_ggml_model(&part_path) {
        let _ = fs::remove_file(&part_path);
        return Err(if en {
            "Downloaded model is corrupted or incomplete".to_string()
        } else {
            "Скачанная модель повреждена или неполная".to_string()
        });
    }
    if model_path.exists() {
        let _ = fs::remove_file(model_path);
    }
    fs::rename(&part_path, model_path).map_err(|e| {
        if en {
            format!("Failed to rename model: {e}")
        } else {
            format!("Не удалось переименовать модель: {e}")
        }
    })?;
    Ok(())
}

fn run_ffmpeg_to_wav16k(track_path: &Path, wav_path: &Path, hwnd_raw: usize) -> Result<(), String> {
    let en = crate::ui::is_en_global();
    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-nostdin")
        .arg("-y")
        .arg("-i")
        .arg(track_path)
        .args([
            "-vn",
            "-sn",
            "-dn",
            "-af",
            "highpass=f=140,lowpass=f=4500,dynaudnorm=f=150:g=15",
            "-ar",
            "16000",
            "-ac",
            "1",
            "-c:a",
            "pcm_s16le",
        ])
        .arg(wav_path);

    let out = run_command_with_timeout(&mut cmd, Duration::from_secs(180), hwnd_raw).map_err(
        |e| {
            if en {
                format!("Failed to launch ffmpeg: {e}")
            } else {
                format!("Не удалось запустить ffmpeg: {e}")
            }
        },
    )?;

    if !out.success || !wav_path.exists() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(if en {
            format!(
                "ffmpeg error: {}",
                err.lines().last().unwrap_or("failed to decode audio")
            )
        } else {
            format!(
                "Ошибка ffmpeg: {}",
                err.lines().last().unwrap_or("не удалось декодировать аудио")
            )
        });
    }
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
    if h.is_finite()
        && m.is_finite()
        && sec.is_finite()
        && total.is_finite()
        && h >= 0.0
        && m >= 0.0
        && sec >= 0.0
    {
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

fn normalize_for_match(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(if lc == 'ё' { 'е' } else { lc });
            }
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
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
    // Снижаем вес сверхкоротких междометий вроде "Да"/"Oh", чтобы они не становились ложными якорями
    if ca.len() < 4 {
        raw * 0.65
    } else {
        raw
    }
}

fn align_existing_lyrics(existing: &LyricsData, segments: &[(f32, f32, String)]) -> LyricsData {
    let lines: Vec<String> = existing
        .lines
        .iter()
        .map(|l| l.text.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    let n = lines.len();
    let m = segments.len();
    if m == 0 {
        return existing.clone();
    }
    if n == 0 {
        return LyricsData {
            synced: true,
            instrumental: false,
            hold_secs: existing.hold_secs,
            lines: segments
                .iter()
                .map(|(s, _, t)| LyricLine {
                    time_secs: Some(*s),
                    end_secs: None,
                    text: t.clone(),
                })
                .collect(),
        };
    }

    let norm_lines: Vec<String> = lines.iter().map(|l| normalize_for_match(l)).collect();
    let norm_segs: Vec<String> = segments
        .iter()
        .map(|(_, _, t)| normalize_for_match(t))
        .collect();

    // Матрица сходства: лексическое сходство + мягкий позиционный приоритет
    let mut score_mat = vec![vec![0.0f32; m]; n];
    for i in 0..n {
        let ri = if n > 1 { i as f32 / (n - 1) as f32 } else { 0.0 };
        for j in 0..m {
            let rj = if m > 1 { j as f32 / (m - 1) as f32 } else { 0.0 };
            let lex = lexical_similarity(&norm_lines[i], &norm_segs[j]);
            let pos_prior = (1.0 - 0.35 * (ri - rj).abs()).max(0.1);
            score_mat[i][j] = if lex >= 0.28 { lex * pos_prior } else { 0.0 };
        }
    }

    // Монотонный DP для выбора лучших возрастающих якорных пар (i, j)
    let mut dp = vec![vec![0.0f32; m + 1]; n + 1];
    let mut take = vec![vec![false; m + 1]; n + 1];
    for i in 1..=n {
        for j in 1..=m {
            let mut best = dp[i - 1][j];
            let mut chosen = false;
            if dp[i][j - 1] > best {
                best = dp[i][j - 1];
            }
            let sc = score_mat[i - 1][j - 1];
            if sc > 0.0 {
                let diag = dp[i - 1][j - 1] + sc;
                if diag > best {
                    best = diag;
                    chosen = true;
                }
            }
            dp[i][j] = best;
            take[i][j] = chosen;
        }
    }

    let mut anchors: Vec<(usize, usize)> = Vec::new();
    let (mut ci, mut cj) = (n, m);
    while ci > 0 && cj > 0 {
        if take[ci][cj] {
            anchors.push((ci - 1, cj - 1));
            ci -= 1;
            cj -= 1;
        } else if dp[ci - 1][cj] >= dp[ci][cj - 1] {
            ci -= 1;
        } else {
            cj -= 1;
        }
    }
    anchors.reverse();

    let char_weights: Vec<f32> = lines
        .iter()
        .map(|l| (l.chars().count().max(4)) as f32)
        .collect();
    let max_t = segments.last().map(|s| s.1).unwrap_or(0.0);
    let min_t = segments.first().map(|s| s.0).unwrap_or(0.0);

    let mut times = vec![0.0f32; n];
    if !anchors.is_empty() {
        for &(ai, aj) in &anchors {
            times[ai] = segments[aj].0;
        }

        // Интерполяция между соседними якорями пропорционально длине строк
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
            let est_start = (t_end - lead_w * sec_per_char).max(min_t.min(t_end)).max(0.0);
            let span = (t_end - est_start).max(0.0);
            let mut acc = 0.0f32;
            for k in 0..first_i {
                times[k] = est_start + span * (acc / lead_w);
                acc += char_weights[k];
            }
        }

        if last_i + 1 < n {
            let tail_end = segments[last_j].1.max(max_t);
            let mut prev_t = times[last_i];
            for k in (last_i + 1)..n {
                let dt = (char_weights[k - 1] * sec_per_char).max(0.35);
                prev_t = (prev_t + dt).min(tail_end.max(prev_t + 0.2));
                times[k] = prev_t;
            }
        }
    } else {
        // Если якорей нет — распределяем строки пропорционально их длине по вокальному интервалу
        let span = (max_t - min_t).max((n as f32) * 1.2);
        let total_w: f32 = char_weights.iter().sum::<f32>().max(1.0);
        let mut acc = 0.0f32;
        for i in 0..n {
            times[i] = min_t + span * (acc / total_w);
            acc += char_weights[i];
        }
    }

    // Гарантируем неубывание таймингов
    for i in 1..n {
        if times[i] < times[i - 1] {
            times[i] = times[i - 1];
        }
    }

    LyricsData {
        synced: true,
        instrumental: false,
        hold_secs: existing.hold_secs,
        lines: lines
            .into_iter()
            .zip(times)
            .map(|(text, t)| LyricLine {
                time_secs: Some(t),
                end_secs: None,
                text,
            })
            .collect(),
    }
}

pub fn spawn_auto_sync(
    track_idx: usize,
    track_path: PathBuf,
    existing: Option<LyricsData>,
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
            let tools_dir = whisper_tools_dir();
            let (cli_path, model_path) = ensure_whisper_ready(&tools_dir, hwnd_raw, &report)?;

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

            let en = crate::ui::is_en_global();
            report(if en {
                "Preparing audio…"
            } else {
                "Подготовка аудио…"
            });
            run_ffmpeg_to_wav16k(&track_path, &wav_path, hwnd_raw)?;

            report(if en {
                "Syncing words 1:1…"
            } else {
                "Синхронизируем слова 1 к 1…"
            });
            let cli_dir = cli_path.parent().unwrap_or(&tools_dir);
            let mut lang = "auto";
            let mut prompt_str = String::new();
            if let Some(ref ex) = existing {
                let mut ru_cyr = 0usize;
                let mut non_ru_cyr = 0usize;
                let mut other_alpha = 0usize;
                for l in &ex.lines {
                    for c in l.text.chars() {
                        if ('а'..='я').contains(&c)
                            || ('А'..='Я').contains(&c)
                            || c == 'ё'
                            || c == 'Ё'
                        {
                            ru_cyr += 1;
                        } else if matches!(
                            c,
                            'і' | 'І' | 'ї' | 'Ї' | 'є' | 'Є' | 'ґ' | 'Ґ' | 'ў' | 'Ў'
                        ) {
                            non_ru_cyr += 1;
                        } else if c.is_alphabetic() {
                            other_alpha += 1;
                        }
                    }
                    if prompt_str.chars().count() < 200 {
                        let t = l.text.trim();
                        if !t.is_empty() {
                            if !prompt_str.is_empty() {
                                prompt_str.push_str(", ");
                            }
                            prompt_str.push_str(t);
                        }
                    }
                }
                let total_alpha = (ru_cyr + non_ru_cyr + other_alpha).max(1);
                // Форсируем "ru" только при явном преобладании русской кириллицы (>75%) без укр./бел. букв;
                // для всех остальных языков оставляем "auto", чтобы не ломать французский/испанский/немецкий.
                if non_ru_cyr == 0 && ru_cyr * 4 >= total_alpha * 3 {
                    lang = "ru";
                }
                if prompt_str.chars().count() > 220 {
                    prompt_str = prompt_str.chars().take(220).collect();
                }
            }
            let threads = thread::available_parallelism()
                .map(|n| n.get().clamp(2, 8))
                .unwrap_or(4)
                .to_string();
            let model_s = to_ansi_safe_path(&model_path);
            let wav_s = to_ansi_safe_path(&wav_path);
            let out_s = to_ansi_safe_path(&out_prefix);
            let mut args: Vec<String> = vec![
                "-m".into(),
                model_s,
                "-f".into(),
                wav_s,
                "-l".into(),
                lang.into(),
                "-t".into(),
                threads,
                "--beam-size".into(),
                "5".into(),
                "--best-of".into(),
                "5".into(),
                "--no-fallback".into(),
                "-osrt".into(),
                "-of".into(),
                out_s,
                "-ml".into(),
                "42".into(),
            ];
            // whisper-cli.exe на Windows использует ANSI main(argc, argv): передаём --prompt только для ASCII,
            // чтобы кириллица не приходила в CP1251 вместо UTF-8 и не вызывала галлюцинации.
            if !prompt_str.is_empty() && prompt_str.is_ascii() {
                args.push("--prompt".into());
                args.push(prompt_str);
            }

            let mut cmd = Command::new(&cli_path);
            cmd.current_dir(cli_dir).args(&args);
            let out = run_command_with_timeout(&mut cmd, Duration::from_secs(360), hwnd_raw)
                .map_err(|e| {
                    if en {
                        format!("Failed to run whisper-cli: {e}")
                    } else {
                        format!("Ошибка запуска whisper-cli: {e}")
                    }
                })?;

            if !out.success {
                let err = String::from_utf8_lossy(&out.stderr);
                return Err(if en {
                    format!(
                        "Whisper failed ({})",
                        err.lines().last().unwrap_or("non-zero exit")
                    )
                } else {
                    format!(
                        "Ошибка Whisper ({})",
                        err.lines().last().unwrap_or("сбой процесса")
                    )
                });
            }

            let srt_text = fs::read_to_string(&srt_path).ok();
            let srt_raw = match srt_text {
                Some(s) if !s.trim().is_empty() => s,
                _ => {
                    let err = String::from_utf8_lossy(&out.stderr);
                    return Err(if en {
                        format!(
                            "Whisper did not detect speech ({})",
                            err.lines().last().unwrap_or("empty result")
                        )
                    } else {
                        format!(
                            "Whisper не распознал речь ({})",
                            err.lines().last().unwrap_or("пустой результат")
                        )
                    });
                }
            };

            let segments = parse_srt(&srt_raw);
            if segments.is_empty() {
                return Err(if en {
                    "No lyric lines detected in audio".to_string()
                } else {
                    "В аудио не распознано ни одной строки".to_string()
                });
            }

            let aligned = match existing {
                Some(ref ex) if !ex.instrumental && !ex.lines.is_empty() => {
                    align_existing_lyrics(ex, &segments)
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
