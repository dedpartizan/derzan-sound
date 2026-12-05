use std::fs;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const GITHUB_LATEST_API: &str =
    "https://api.github.com/repos/dedpartizan/derzan-sound/releases/latest";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub version: String,
    pub tag: String,
    pub download_url: String,
    pub asset_name: String,
    pub asset_size: u64,
    pub notes: String,
    pub html_url: String,
}

#[derive(Clone, Debug)]
pub enum UpdateEvent {
    Checking,
    UpToDate { latest: String },
    Available(UpdateInfo),
    DownloadProgress { downloaded: u64, total: u64 },
    ReadyToRestart,
    Error(String),
}

fn parse_version_tuple(raw: &str) -> (u32, u32, u32) {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .trim();
    let mut parts = core.split('.');
    let major = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    (major, minor, patch)
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    parse_version_tuple(latest) > parse_version_tuple(current)
}

fn notify(hwnd: usize, wm_msg: u32) {
    if hwnd != 0 {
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
        let _ = tx.send(UpdateEvent::Checking);
        notify(hwnd, wm_msg);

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
                let _ = tx.send(UpdateEvent::Error(msg));
                notify(hwnd, wm_msg);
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
                let _ = tx.send(UpdateEvent::Error(msg));
                notify(hwnd, wm_msg);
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
            let _ = tx.send(UpdateEvent::Error(msg));
            notify(hwnd, wm_msg);
            return;
        }

        let clean_ver = tag.trim_start_matches(['v', 'V']).to_string();
        if !is_newer_version(&tag, CURRENT_VERSION) {
            let _ = tx.send(UpdateEvent::UpToDate { latest: clean_ver });
            notify(hwnd, wm_msg);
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

        let mut exe_asset: Option<(String, String, u64)> = None;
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
                if name.to_ascii_lowercase().ends_with(".exe") && !url.is_empty() {
                    exe_asset = Some((name.to_string(), url.to_string(), size));
                    break;
                }
            }
        }

        let Some((asset_name, download_url, asset_size)) = exe_asset else {
            let msg = if is_en {
                format!("Release v{clean_ver} has no .exe file attached")
            } else {
                format!("В релизе v{clean_ver} не найден .exe файл")
            };
            let _ = tx.send(UpdateEvent::Error(msg));
            notify(hwnd, wm_msg);
            return;
        };

        let _ = tx.send(UpdateEvent::Available(UpdateInfo {
            version: clean_ver,
            tag,
            download_url,
            asset_name,
            asset_size,
            notes,
            html_url,
        }));
        notify(hwnd, wm_msg);
    });
}

pub fn spawn_download_and_apply(
    info: UpdateInfo,
    tx: mpsc::Sender<UpdateEvent>,
    hwnd: usize,
    wm_msg: u32,
    is_en: bool,
) {
    std::thread::spawn(move || {
        let current_exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                let msg = if is_en {
                    format!("Cannot locate executable: {e}")
                } else {
                    format!("Не удалось определить путь программы: {e}")
                };
                let _ = tx.send(UpdateEvent::Error(msg));
                notify(hwnd, wm_msg);
                return;
            }
        };

        let safe_tag: String = info
            .tag
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
            .collect();
        let tmp_exe: PathBuf =
            std::env::temp_dir().join(format!("derzan-sound-update-{safe_tag}.exe"));

        let ua = format!("DerzanSound/{CURRENT_VERSION}");
        let resp = match ureq::get(&info.download_url)
            .timeout(Duration::from_secs(120))
            .set("User-Agent", &ua)
            .call()
        {
            Ok(r) => r,
            Err(e) => {
                let msg = if is_en {
                    format!("Download failed: {e}")
                } else {
                    format!("Ошибка скачивания: {e}")
                };
                let _ = tx.send(UpdateEvent::Error(msg));
                notify(hwnd, wm_msg);
                return;
            }
        };

        let total = resp
            .header("Content-Length")
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(info.asset_size);

        let mut file = match fs::File::create(&tmp_exe) {
            Ok(f) => f,
            Err(e) => {
                let msg = if is_en {
                    format!("Cannot create temp file: {e}")
                } else {
                    format!("Не удалось создать временный файл: {e}")
                };
                let _ = tx.send(UpdateEvent::Error(msg));
                notify(hwnd, wm_msg);
                return;
            }
        };

        let mut reader = resp.into_reader();
        let mut buf = [0u8; 65_536];
        let mut downloaded: u64 = 0;
        let mut last_notify = Instant::now();
        let mut mz_header = [0u8; 2];
        let mut mz_len = 0usize;

        let _ = tx.send(UpdateEvent::DownloadProgress { downloaded: 0, total });
        notify(hwnd, wm_msg);

        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if mz_len < 2 {
                        let take = (2 - mz_len).min(n);
                        mz_header[mz_len..mz_len + take].copy_from_slice(&buf[..take]);
                        mz_len += take;
                    }
                    if let Err(e) = file.write_all(&buf[..n]) {
                        drop(file);
                        let _ = fs::remove_file(&tmp_exe);
                        let msg = if is_en {
                            format!("Write error: {e}")
                        } else {
                            format!("Ошибка записи файла: {e}")
                        };
                        let _ = tx.send(UpdateEvent::Error(msg));
                        notify(hwnd, wm_msg);
                        return;
                    }
                    downloaded += n as u64;
                    if last_notify.elapsed() >= Duration::from_millis(100) {
                        let _ = tx.send(UpdateEvent::DownloadProgress { downloaded, total });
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
                    let _ = tx.send(UpdateEvent::Error(msg));
                    notify(hwnd, wm_msg);
                    return;
                }
            }
        }

        let _ = file.flush();
        drop(file);

        let _ = tx.send(UpdateEvent::DownloadProgress {
            downloaded,
            total: total.max(downloaded),
        });
        notify(hwnd, wm_msg);

        if downloaded < 500_000 || mz_len < 2 || &mz_header != b"MZ" {
            let _ = fs::remove_file(&tmp_exe);
            let msg = if is_en {
                "Downloaded file is damaged or invalid".to_string()
            } else {
                "Скачанный файл повреждён".to_string()
            };
            let _ = tx.send(UpdateEvent::Error(msg));
            notify(hwnd, wm_msg);
            return;
        }

        let script_path = std::env::temp_dir().join("derzan-sound-apply-update.ps1");
        let script_body = r#"param(
    [int]$TargetPid,
    [string]$TargetExe,
    [string]$NewExe
)
$ErrorActionPreference = 'Stop'
for ($i = 0; $i -lt 90; $i++) {
    $p = Get-Process -Id $TargetPid -ErrorAction SilentlyContinue
    if (-not $p) { break }
    Start-Sleep -Milliseconds 200
}
Start-Sleep -Milliseconds 350
$bak = "$TargetExe.bak"
$replaced = $false
for ($try = 0; $try -lt 15; $try++) {
    try {
        if (Test-Path -LiteralPath $bak) {
            Remove-Item -LiteralPath $bak -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath $TargetExe) {
            Move-Item -LiteralPath $TargetExe -Destination $bak -Force
        }
        Move-Item -LiteralPath $NewExe -Destination $TargetExe -Force
        $replaced = $true
        break
    } catch {
        if ((-not (Test-Path -LiteralPath $TargetExe)) -and (Test-Path -LiteralPath $bak)) {
            Move-Item -LiteralPath $bak -Destination $TargetExe -Force -ErrorAction SilentlyContinue
        }
        Start-Sleep -Milliseconds 300
    }
}
if ($replaced -and (Test-Path -LiteralPath $bak)) {
    Remove-Item -LiteralPath $bak -Force -ErrorAction SilentlyContinue
}
if (Test-Path -LiteralPath $TargetExe) {
    Start-Process -FilePath $TargetExe
}
Remove-Item -LiteralPath $MyInvocation.MyCommand.Path -Force -ErrorAction SilentlyContinue
"#;

        if let Err(e) = fs::write(&script_path, script_body) {
            let _ = fs::remove_file(&tmp_exe);
            let msg = if is_en {
                format!("Failed to prepare updater script: {e}")
            } else {
                format!("Не удалось подготовить скрипт обновления: {e}")
            };
            let _ = tx.send(UpdateEvent::Error(msg));
            notify(hwnd, wm_msg);
            return;
        }

        let spawn_res = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
            ])
            .arg(&script_path)
            .arg("-TargetPid")
            .arg(std::process::id().to_string())
            .arg("-TargetExe")
            .arg(&current_exe)
            .arg("-NewExe")
            .arg(&tmp_exe)
            .spawn();

        if let Err(e) = spawn_res {
            let _ = fs::remove_file(&tmp_exe);
            let _ = fs::remove_file(&script_path);
            let msg = if is_en {
                format!("Failed to launch updater: {e}")
            } else {
                format!("Не удалось запустить установщик: {e}")
            };
            let _ = tx.send(UpdateEvent::Error(msg));
            notify(hwnd, wm_msg);
            return;
        }

        let _ = tx.send(UpdateEvent::ReadyToRestart);
        notify(hwnd, wm_msg);
    });
}

#[cfg(test)]
mod tests {
    use super::is_newer_version;

    #[test]
    fn compares_versions_correctly() {
        assert!(is_newer_version("1.2.0", "1.1.0"));
        assert!(is_newer_version("v1.2.0", "1.1.9"));
        assert!(is_newer_version("V2.0.0", "1.9.9"));
        assert!(is_newer_version("1.2.1-beta.1", "1.2.0"));
        assert!(!is_newer_version("v1.2.0", "1.2.0"));
        assert!(!is_newer_version("1.1.0", "1.2.0"));
        assert!(!is_newer_version("v1.0.9+build1", "1.2.0"));
    }
}
