use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const GITHUB_LATEST_API: &str =
    "https://api.github.com/repos/dedpartizan/derzan-sound/releases/latest";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static DOWNLOAD_ACTIVE: AtomicBool = AtomicBool::new(false);
static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub version: String,
    #[allow(dead_code)]
    pub tag: String,
    pub download_url: String,
    #[allow(dead_code)]
    pub asset_name: String,
    pub asset_size: u64,
    #[allow(dead_code)]
    pub notes: String,
    #[allow(dead_code)]
    pub html_url: String,
}

#[derive(Clone, Debug)]
pub enum UpdateEvent {
    Checking,
    UpToDate {
        #[allow(dead_code)]
        latest: String,
    },
    Available(UpdateInfo),
    DownloadProgress {
        downloaded: u64,
        total: u64,
    },
    ReadyToRestart,
    Error(String),
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedVersion {
    nums: [u32; 4],
    prerelease: Option<String>,
}

fn parse_version(raw: &str) -> ParsedVersion {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = trimmed.split('+').next().unwrap_or("").trim();
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => (c.trim(), Some(p.trim()).filter(|s| !s.is_empty())),
        None => (without_build, None),
    };
    let mut nums = [0u32; 4];
    for (i, part) in core.split('.').take(4).enumerate() {
        nums[i] = part.parse::<u32>().unwrap_or(0);
    }
    ParsedVersion {
        nums,
        prerelease: pre.map(|s| s.to_ascii_lowercase()),
    }
}

fn cmp_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    let l = parse_version(latest);
    let c = parse_version(current);
    match l.nums.cmp(&c.nums) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (&l.prerelease, &c.prerelease) {
            (None, Some(_)) => true,  // 1.2.3 > 1.2.3-beta.1
            (Some(_), None) => false, // 1.2.3-beta.1 < 1.2.3
            (None, None) => false,
            (Some(la), Some(ca)) => cmp_prerelease(la, ca) == std::cmp::Ordering::Greater,
        },
    }
}

fn is_trusted_download_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    host == "github.com"
        || host.ends_with(".github.com")
        || host == "githubusercontent.com"
        || host.ends_with(".githubusercontent.com")
}

fn verify_pe_executable(path: &Path) -> bool {
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut dos = [0u8; 64];
    if f.read_exact(&mut dos).is_err() || &dos[0..2] != b"MZ" {
        return false;
    }
    let e_lfanew = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]) as u64;
    if e_lfanew < 64 || e_lfanew > 16 * 1024 * 1024 {
        return false;
    }
    if f.seek(SeekFrom::Start(e_lfanew)).is_err() {
        return false;
    }
    let mut sig = [0u8; 4];
    f.read_exact(&mut sig).is_ok() && &sig == b"PE\0\0"
}

fn powershell_exe_path() -> PathBuf {
    let sys_root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(sys_root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe")
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        if !stripped.starts_with("UNC\\") && stripped.len() < 255 {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

fn unique_nonce() -> u64 {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    t ^ NONCE_COUNTER.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9E37_79B9)
}

fn window_alive(hwnd: usize) -> bool {
    hwnd != 0 && unsafe { IsWindow(hwnd as HWND) != 0 }
}

fn notify(hwnd: usize, wm_msg: u32) {
    if window_alive(hwnd) {
        unsafe {
            PostMessageW(hwnd as HWND, wm_msg, 0, 0);
        }
    }
}

pub fn spawn_check_update(
    tx: mpsc::Sender<UpdateEvent>,
    hwnd: usize,
    wm_msg: u32,
    is_en: bool,
) {
    std::thread::spawn(move || {
        if tx.send(UpdateEvent::Checking).is_ok() {
            notify(hwnd, wm_msg);
        }

        let ua = format!("DerzanSound/{CURRENT_VERSION}");
        let resp = match ureq::get(GITHUB_LATEST_API)
            .timeout(Duration::from_secs(12))
            .set("User-Agent", &ua)
            .set("Accept", "application/vnd.github+json")
            .call()
        {
            Ok(r) => r,
            Err(e) => {
                let msg = if is_en {
                    format!("Update check failed: {e}")
                } else {
                    format!("Не удалось проверить обновления: {e}")
                };
                if tx.send(UpdateEvent::Error(msg)).is_ok() {
                    notify(hwnd, wm_msg);
                }
                return;
            }
        };

        let val: serde_json::Value = match resp.into_json() {
            Ok(v) => v,
            Err(e) => {
                let msg = if is_en {
                    format!("Invalid GitHub response: {e}")
                } else {
                    format!("Некорректный ответ GitHub: {e}")
                };
                if tx.send(UpdateEvent::Error(msg)).is_ok() {
                    notify(hwnd, wm_msg);
                }
                return;
            }
        };

        let tag = val
            .get("tag_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if tag.is_empty() {
            let msg = if is_en {
                "No releases found on GitHub".to_string()
            } else {
                "Релизы на GitHub не найдены".to_string()
            };
            if tx.send(UpdateEvent::Error(msg)).is_ok() {
                notify(hwnd, wm_msg);
            }
            return;
        }

        let clean_ver = tag.trim_start_matches(['v', 'V']).to_string();
        if !is_newer_version(&tag, CURRENT_VERSION) {
            if tx.send(UpdateEvent::UpToDate { latest: clean_ver }).is_ok() {
                notify(hwnd, wm_msg);
            }
            return;
        }

        let html_url = val
            .get("html_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let notes = val
            .get("body")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let mut exe_asset: Option<(i32, String, String, u64)> = None;
        if let Some(assets) = val.get("assets").and_then(|v| v.as_array()) {
            for asset in assets {
                let name = asset
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let url = asset
                    .get("browser_download_url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let size = asset.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                let low = name.to_ascii_lowercase();
                if !low.ends_with(".exe") || !is_trusted_download_url(url) {
                    continue;
                }
                if low.contains("setup") || low.contains("installer") {
                    continue;
                }
                let mut score = 1;
                if low.contains("derzan") {
                    score += 10;
                }
                if low.contains("win64") || low.contains("x64") {
                    score += 5;
                }
                if exe_asset.as_ref().map(|(s, ..)| score > *s).unwrap_or(true) {
                    exe_asset = Some((score, name.to_string(), url.to_string(), size));
                }
            }
        }

        let Some((_, asset_name, download_url, asset_size)) = exe_asset else {
            let msg = if is_en {
                format!("Release v{clean_ver} has no valid .exe file attached")
            } else {
                format!("В релизе v{clean_ver} не найден подходящий .exe файл")
            };
            if tx.send(UpdateEvent::Error(msg)).is_ok() {
                notify(hwnd, wm_msg);
            }
            return;
        };

        if tx
            .send(UpdateEvent::Available(UpdateInfo {
                version: clean_ver,
                tag,
                download_url,
                asset_name,
                asset_size,
                notes,
                html_url,
            }))
            .is_ok()
        {
            notify(hwnd, wm_msg);
        }
    });
}

struct DownloadGuard;
impl Drop for DownloadGuard {
    fn drop(&mut self) {
        DOWNLOAD_ACTIVE.store(false, Ordering::Release);
    }
}

pub fn spawn_download_and_apply(
    info: UpdateInfo,
    tx: mpsc::Sender<UpdateEvent>,
    hwnd: usize,
    wm_msg: u32,
    is_en: bool,
) {
    if DOWNLOAD_ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    std::thread::spawn(move || {
        let _guard = DownloadGuard;

        if !is_trusted_download_url(&info.download_url) {
            let msg = if is_en {
                "Untrusted update download URL".to_string()
            } else {
                "Недоверенный URL загрузки обновления".to_string()
            };
            if tx.send(UpdateEvent::Error(msg)).is_ok() {
                notify(hwnd, wm_msg);
            }
            return;
        }

        let current_exe = match std::env::current_exe() {
            Ok(p) => strip_verbatim_prefix(&p),
            Err(e) => {
                let msg = if is_en {
                    format!("Cannot locate executable: {e}")
                } else {
                    format!("Не удалось определить путь программы: {e}")
                };
                if tx.send(UpdateEvent::Error(msg)).is_ok() {
                    notify(hwnd, wm_msg);
                }
                return;
            }
        };

        let pid = std::process::id();
        let nonce = unique_nonce();
        // Скачиваем в ту же папку, где лежит текущий .exe (атомарное переименование на одном диске и проверка прав записи)
        let target_dir = current_exe
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir);
        let tmp_exe: PathBuf = target_dir.join(format!("derzan-sound.update.{pid}.{nonce}.tmp"));

        let mut file = match fs::File::create(&tmp_exe) {
            Ok(f) => f,
            Err(e) => {
                let msg = if is_en {
                    format!("Cannot write to app folder (try running as admin or move app): {e}")
                } else {
                    format!("Нет прав на запись в папку приложения: {e}")
                };
                if tx.send(UpdateEvent::Error(msg)).is_ok() {
                    notify(hwnd, wm_msg);
                }
                return;
            }
        };

        let ua = format!("DerzanSound/{CURRENT_VERSION}");
        let resp = match ureq::get(&info.download_url)
            .timeout(Duration::from_secs(120))
            .set("User-Agent", &ua)
            .call()
        {
            Ok(r) => r,
            Err(e) => {
                drop(file);
                let _ = fs::remove_file(&tmp_exe);
                let msg = if is_en {
                    format!("Download failed: {e}")
                } else {
                    format!("Ошибка скачивания: {e}")
                };
                if tx.send(UpdateEvent::Error(msg)).is_ok() {
                    notify(hwnd, wm_msg);
                }
                return;
            }
        };

        let total = resp
            .header("Content-Length")
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(info.asset_size);

        let mut reader = resp.into_reader();
        let mut buf = [0u8; 65_536];
        let mut downloaded: u64 = 0;
        let mut last_notify = Instant::now();

        if tx
            .send(UpdateEvent::DownloadProgress {
                downloaded: 0,
                total,
            })
            .is_ok()
        {
            notify(hwnd, wm_msg);
        }

        loop {
            if !window_alive(hwnd) {
                drop(file);
                let _ = fs::remove_file(&tmp_exe);
                return;
            }
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Err(e) = file.write_all(&buf[..n]) {
                        drop(file);
                        let _ = fs::remove_file(&tmp_exe);
                        let msg = if is_en {
                            format!("Write error: {e}")
                        } else {
                            format!("Ошибка записи файла: {e}")
                        };
                        if tx.send(UpdateEvent::Error(msg)).is_ok() {
                            notify(hwnd, wm_msg);
                        }
                        return;
                    }
                    downloaded += n as u64;
                    if last_notify.elapsed() >= Duration::from_millis(100) {
                        if tx
                            .send(UpdateEvent::DownloadProgress { downloaded, total })
                            .is_err()
                        {
                            drop(file);
                            let _ = fs::remove_file(&tmp_exe);
                            return;
                        }
                        notify(hwnd, wm_msg);
                        last_notify = Instant::now();
                    }
                }
                Err(e) => {
                    drop(file);
                    let _ = fs::remove_file(&tmp_exe);
                    let msg = if is_en {
                        format!("Download interrupted: {e}")
                    } else {
                        format!("Загрузка прервана: {e}")
                    };
                    if tx.send(UpdateEvent::Error(msg)).is_ok() {
                        notify(hwnd, wm_msg);
                    }
                    return;
                }
            }
        }

        if let Err(e) = file.flush().and_then(|_| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&tmp_exe);
            let msg = if is_en {
                format!("Failed to finalize file on disk: {e}")
            } else {
                format!("Ошибка сохранения файла на диск: {e}")
            };
            if tx.send(UpdateEvent::Error(msg)).is_ok() {
                notify(hwnd, wm_msg);
            }
            return;
        }
        drop(file);

        if tx
            .send(UpdateEvent::DownloadProgress {
                downloaded,
                total: total.max(downloaded),
            })
            .is_ok()
        {
            notify(hwnd, wm_msg);
        }

        let size_ok = downloaded >= 500_000 && (total == 0 || downloaded == total);
        if !size_ok || !verify_pe_executable(&tmp_exe) {
            let _ = fs::remove_file(&tmp_exe);
            let msg = if is_en {
                "Downloaded file is incomplete or damaged".to_string()
            } else {
                "Скачанный файл неполный или повреждён".to_string()
            };
            if tx.send(UpdateEvent::Error(msg)).is_ok() {
                notify(hwnd, wm_msg);
            }
            return;
        }

        if !window_alive(hwnd) {
            let _ = fs::remove_file(&tmp_exe);
            return;
        }

        let script_path =
            std::env::temp_dir().join(format!("derzan-sound-apply-update-{pid}-{nonce}.ps1"));
        let script_body = r#"$ErrorActionPreference = 'Stop'
$TargetPid = [int]$env:DERZAN_UPD_PID
$TargetExe = $env:DERZAN_UPD_TARGET
$NewExe = $env:DERZAN_UPD_NEW
for ($i = 0; $i -lt 90; $i++) {
    $p = Get-Process -Id $TargetPid -ErrorAction SilentlyContinue
    if (-not $p) { break }
    Start-Sleep -Milliseconds 200
}
Start-Sleep -Milliseconds 350
$bak = "$TargetExe.bak"
$replaced = $false
$bakCreated = $false
for ($try = 0; $try -lt 15; $try++) {
    try {
        if ((-not $bakCreated) -and [System.IO.File]::Exists($bak)) {
            [System.IO.File]::Delete($bak)
        }
        if ((-not $bakCreated) -and [System.IO.File]::Exists($TargetExe)) {
            [System.IO.File]::Move($TargetExe, $bak)
            $bakCreated = $true
        }
        if ([System.IO.File]::Exists($TargetExe)) {
            [System.IO.File]::Delete($TargetExe)
        }
        [System.IO.File]::Move($NewExe, $TargetExe)
        $replaced = $true
        break
    } catch {
        Start-Sleep -Milliseconds 300
    }
}
if (-not $replaced) {
    if ($bakCreated -and [System.IO.File]::Exists($bak)) {
        try {
            if ([System.IO.File]::Exists($TargetExe)) {
                [System.IO.File]::Delete($TargetExe)
            }
            [System.IO.File]::Move($bak, $TargetExe)
        } catch {}
    }
    if ([System.IO.File]::Exists($NewExe)) {
        try { [System.IO.File]::Delete($NewExe) } catch {}
    }
}
$started = $false
if ([System.IO.File]::Exists($TargetExe)) {
    try {
        Start-Process -FilePath $TargetExe
        $started = $true
    } catch {}
}
if ($replaced -and $started -and [System.IO.File]::Exists($bak)) {
    Start-Sleep -Milliseconds 500
    try { [System.IO.File]::Delete($bak) } catch {}
}
try { [System.IO.File]::Delete($MyInvocation.MyCommand.Path) } catch {}
"#;

        if let Err(e) = fs::write(&script_path, script_body) {
            let _ = fs::remove_file(&tmp_exe);
            let msg = if is_en {
                format!("Failed to prepare updater script: {e}")
            } else {
                format!("Не удалось подготовить скрипт обновления: {e}")
            };
            if tx.send(UpdateEvent::Error(msg)).is_ok() {
                notify(hwnd, wm_msg);
            }
            return;
        }

        let spawn_res = Command::new(powershell_exe_path())
            .creation_flags(CREATE_NO_WINDOW)
            .env("DERZAN_UPD_PID", pid.to_string())
            .env("DERZAN_UPD_TARGET", &current_exe)
            .env("DERZAN_UPD_NEW", &tmp_exe)
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
            ])
            .arg(&script_path)
            .spawn();

        if let Err(e) = spawn_res {
            let _ = fs::remove_file(&tmp_exe);
            let _ = fs::remove_file(&script_path);
            let msg = if is_en {
                format!("Failed to launch updater: {e}")
            } else {
                format!("Не удалось запустить установщик: {e}")
            };
            if tx.send(UpdateEvent::Error(msg)).is_ok() {
                notify(hwnd, wm_msg);
            }
            return;
        }

        if tx.send(UpdateEvent::ReadyToRestart).is_ok() {
            notify(hwnd, wm_msg);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{is_newer_version, is_trusted_download_url};

    #[test]
    fn compares_versions_correctly() {
        assert!(is_newer_version("1.2.0", "1.1.0"));
        assert!(is_newer_version("v1.2.0", "1.1.9"));
        assert!(is_newer_version("V2.0.0", "1.9.9"));
        assert!(is_newer_version("1.2.1-beta.1", "1.2.0"));
        assert!(is_newer_version("1.2.3", "1.2.3-beta.1"));
        assert!(is_newer_version("1.2.3-beta.2", "1.2.3-beta.1"));
        assert!(is_newer_version("1.2.3.1", "1.2.3"));
        assert!(!is_newer_version("1.2.3-beta.1", "1.2.3"));
        assert!(!is_newer_version("v1.2.0", "1.2.0"));
        assert!(!is_newer_version("1.1.0", "1.2.0"));
        assert!(!is_newer_version("v1.0.9+build1", "1.2.0"));
    }

    #[test]
    fn validates_trusted_github_urls() {
        assert!(is_trusted_download_url(
            "https://github.com/dedpartizan/derzan-sound/releases/download/v1.2.3/Derzan-Sound.exe"
        ));
        assert!(is_trusted_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset/foo.exe"
        ));
        assert!(!is_trusted_download_url("http://github.com/foo.exe"));
        assert!(!is_trusted_download_url("https://evilgithub.com/foo.exe"));
        assert!(!is_trusted_download_url("https://evil.com/github.com/foo.exe"));
    }
}
