use crate::accounts;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::env;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProfileInfo {
    pub dir: String,
    pub name: String,
    pub email: String,
    pub last_used: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledBrowser {
    pub name: String,
    pub label: String,
    pub executable: String,
    pub user_data_dir: String,
    pub profiles: Vec<BrowserProfileInfo>,
}

struct BrowserSpec {
    name: &'static str,
    label: &'static str,
    exe_win: &'static [&'static str],
    exe_mac: &'static [&'static str],
    exe_linux: &'static [&'static str],
    data_win: &'static [&'static str],
    data_mac: &'static [&'static str],
    data_linux: &'static [&'static str],
}

const SPECS: &[BrowserSpec] = &[
    BrowserSpec {
        name: "chrome",
        label: "Google Chrome",
        exe_win: &[
            "%LOCALAPPDATA%\\Google\\Chrome\\Application\\chrome.exe",
            "%PROGRAMFILES%\\Google\\Chrome\\Application\\chrome.exe",
            "%PROGRAMFILES(X86)%\\Google\\Chrome\\Application\\chrome.exe",
        ],
        exe_mac: &["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"],
        exe_linux: &[
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/opt/google/chrome/chrome",
        ],
        data_win: &["%LOCALAPPDATA%\\Google\\Chrome\\User Data"],
        data_mac: &["~/Library/Application Support/Google/Chrome"],
        data_linux: &["~/.config/google-chrome", "~/.config/google-chrome-beta"],
    },
    BrowserSpec {
        name: "edge",
        label: "Microsoft Edge",
        exe_win: &[
            "%PROGRAMFILES(X86)%\\Microsoft\\Edge\\Application\\msedge.exe",
            "%PROGRAMFILES%\\Microsoft\\Edge\\Application\\msedge.exe",
            "%LOCALAPPDATA%\\Microsoft\\Edge\\Application\\msedge.exe",
        ],
        exe_mac: &["/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"],
        exe_linux: &["/usr/bin/microsoft-edge", "/usr/bin/microsoft-edge-stable"],
        data_win: &["%LOCALAPPDATA%\\Microsoft\\Edge\\User Data"],
        data_mac: &["~/Library/Application Support/Microsoft Edge"],
        data_linux: &["~/.config/microsoft-edge"],
    },
    BrowserSpec {
        name: "brave",
        label: "Brave",
        exe_win: &[
            "%PROGRAMFILES%\\BraveSoftware\\Brave-Browser\\Application\\brave.exe",
            "%LOCALAPPDATA%\\BraveSoftware\\Brave-Browser\\Application\\brave.exe",
        ],
        exe_mac: &["/Applications/Brave Browser.app/Contents/MacOS/Brave Browser"],
        exe_linux: &["/usr/bin/brave-browser", "/usr/bin/brave"],
        data_win: &["%LOCALAPPDATA%\\BraveSoftware\\Brave-Browser\\User Data"],
        data_mac: &["~/Library/Application Support/BraveSoftware/Brave-Browser"],
        data_linux: &["~/.config/BraveSoftware/Brave-Browser"],
    },
    BrowserSpec {
        name: "chromium",
        label: "Chromium",
        exe_win: &["%LOCALAPPDATA%\\Chromium\\Application\\chrome.exe"],
        exe_mac: &["/Applications/Chromium.app/Contents/MacOS/Chromium"],
        exe_linux: &["/usr/bin/chromium", "/usr/bin/chromium-browser"],
        data_win: &["%LOCALAPPDATA%\\Chromium\\User Data"],
        data_mac: &["~/Library/Application Support/Chromium"],
        data_linux: &["~/.config/chromium"],
    },
    BrowserSpec {
        name: "vivaldi",
        label: "Vivaldi",
        exe_win: &[
            "%LOCALAPPDATA%\\Vivaldi\\Application\\vivaldi.exe",
            "%PROGRAMFILES%\\Vivaldi\\Application\\vivaldi.exe",
        ],
        exe_mac: &["/Applications/Vivaldi.app/Contents/MacOS/Vivaldi"],
        exe_linux: &["/usr/bin/vivaldi", "/usr/bin/vivaldi-stable"],
        data_win: &["%LOCALAPPDATA%\\Vivaldi\\User Data"],
        data_mac: &["~/Library/Application Support/Vivaldi"],
        data_linux: &["~/.config/vivaldi"],
    },
];

fn expand_path(raw: &str) -> PathBuf {
    let mut s = raw.to_string();
    if s.starts_with("~/") {
        let home = accounts::home_dir().to_string_lossy().to_string();
        s = format!("{home}{}", &s[1..]);
    }
    for var in ["LOCALAPPDATA", "PROGRAMFILES", "PROGRAMFILES(X86)", "APPDATA", "HOME", "USERPROFILE"] {
        let token = format!("%{var}%");
        if s.contains(&token) {
            if let Ok(val) = env::var(var) {
                s = s.replace(&token, &val);
            }
        }
    }
    PathBuf::from(s)
}

fn first_existing(candidates: &[&str]) -> Option<PathBuf> {
    for raw in candidates {
        let path = expand_path(raw);
        if path.exists() {
            return Some(path);
        }
    }
    None
}

pub fn list_profiles(user_data_dir: &Path) -> Vec<BrowserProfileInfo> {
    let mut result = Vec::new();
    if !user_data_dir.exists() {
        return result;
    }

    let local_state_path = user_data_dir.join("Local State");
    let local_state: Option<Value> = fs::read_to_string(local_state_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());

    let last_used_dir = local_state
        .as_ref()
        .and_then(|v| v.get("profile"))
        .and_then(|p| p.get("last_used"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    if let Some(cache) = local_state
        .as_ref()
        .and_then(|v| v.get("profile"))
        .and_then(|p| p.get("info_cache"))
        .and_then(|c| c.as_object())
    {
        for (dir_name, meta) in cache {
            let full = user_data_dir.join(dir_name);
            if !full.is_dir() {
                continue;
            }
            let name = meta
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(dir_name)
                .to_string();
            let email = meta
                .get("user_name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            result.push(BrowserProfileInfo {
                dir: dir_name.clone(),
                name,
                email,
                last_used: dir_name == &last_used_dir,
            });
        }
    }

    if result.is_empty() && user_data_dir.join("Default").is_dir() {
        result.push(BrowserProfileInfo {
            dir: "Default".to_string(),
            name: "Default".to_string(),
            email: String::new(),
            last_used: true,
        });
    }

    result.sort_by(|a, b| b.last_used.cmp(&a.last_used).then(a.dir.cmp(&b.dir)));
    result
}

pub fn get_installed_browsers() -> Vec<InstalledBrowser> {
    let mut out = Vec::new();
    for spec in SPECS {
        let exe_candidates = if cfg!(target_os = "windows") {
            spec.exe_win
        } else if cfg!(target_os = "macos") {
            spec.exe_mac
        } else {
            spec.exe_linux
        };
        let data_candidates = if cfg!(target_os = "windows") {
            spec.data_win
        } else if cfg!(target_os = "macos") {
            spec.data_mac
        } else {
            spec.data_linux
        };

        let Some(exe) = first_existing(exe_candidates) else {
            continue;
        };
        let user_data_dir = first_existing(data_candidates).unwrap_or_default();
        let profiles = if user_data_dir.as_os_str().is_empty() {
            Vec::new()
        } else {
            list_profiles(&user_data_dir)
        };
        out.push(InstalledBrowser {
            name: spec.name.to_string(),
            label: spec.label.to_string(),
            executable: exe.to_string_lossy().to_string(),
            user_data_dir: user_data_dir.to_string_lossy().to_string(),
            profiles,
        });
    }
    out
}

pub fn resolve_browser(name: &str) -> Option<InstalledBrowser> {
    let list = get_installed_browsers();
    list.iter()
        .find(|b| b.name.eq_ignore_ascii_case(name))
        .cloned()
        .or_else(|| list.into_iter().next())
}

fn copy_dir_best_effort(src: &Path, dst: &Path, warnings: &mut Vec<String>) {
    if let Err(e) = fs::create_dir_all(dst) {
        warnings.push(format!("mkdir {}: {e}", dst.display()));
        return;
    }
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    for entry in entries.flatten() {
        let from = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(name_str.as_ref(), "LOCK" | "lockfile" | "SingletonLock") {
            continue;
        }
        let to = dst.join(&name);
        if from.is_dir() {
            copy_dir_best_effort(&from, &to, warnings);
        } else if let Err(e) = fs::copy(&from, &to) {
            warnings.push(format!("{}: {e}", name_str));
        }
    }
}

pub fn copy_profile_data_into(
    target_user_data_dir: &Path,
    source_user_data_dir: &Path,
    source_profile_dir: &str,
) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    let src_profile = source_user_data_dir.join(source_profile_dir);
    if !src_profile.is_dir() {
        return Err(format!("Source profile not found: {}", src_profile.display()));
    }
    let dst_profile = target_user_data_dir.join("Default");
    fs::create_dir_all(&dst_profile).map_err(|e| format!("Failed to create target profile: {e}"))?;

    let local_state_src = source_user_data_dir.join("Local State");
    if local_state_src.is_file() {
        if let Err(e) = fs::copy(&local_state_src, target_user_data_dir.join("Local State")) {
            warnings.push(format!("Local State: {e}"));
        }
    }

    for item in [
        "Local Storage",
        "Session Storage",
        "IndexedDB",
        "Network",
        "Cookies",
        "Cookies-journal",
        "Preferences",
        "Secure Preferences",
        "Web Data",
    ] {
        let src = src_profile.join(item);
        if !src.exists() {
            continue;
        }
        let dst = dst_profile.join(item);
        if src.is_dir() {
            copy_dir_best_effort(&src, &dst, &mut warnings);
        } else if let Err(e) = fs::copy(&src, &dst) {
            warnings.push(format!("{item}: {e}"));
        }
    }

    // Cookies лежат в SQLite-базе, которую держит открытым работающий Chrome.
    // Если копия заметно меньше оригинала — сессия не перенеслась, и аккаунт
    // окажется разлогиненным. Говорим об этом явно.
    let src_cookies = source_user_data_dir
        .join(source_profile_dir)
        .join("Network")
        .join("Cookies");
    let dst_cookies = target_user_data_dir
        .join("Default")
        .join("Network")
        .join("Cookies");
    if let (Ok(src_meta), Ok(dst_meta)) = (fs::metadata(&src_cookies), fs::metadata(&dst_cookies)) {
        if src_meta.len() > dst_meta.len() + 4096 {
            warnings.push(
                "Cookies профиля перенеслись не полностью (Chrome был открыт) — сессия DeepSeek может не сохраниться; закройте Chrome и импортируйте заново или войдите через «Войти»."
                    .to_string(),
            );
        }
    } else if src_cookies.exists() {
        warnings.push(
            "Cookies профиля не перенеслись (Chrome был открыт) — сессия DeepSeek может не сохраниться; закройте Chrome и импортируйте заново или войдите через «Войти»."
                .to_string(),
        );
    }

    Ok(warnings)
}

pub fn get_free_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind failed: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("local_addr failed: {e}"))?
        .port();
    Ok(port)
}

pub fn browser_memory_mb(account_id: &str) -> Option<(usize, f64)> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = format!(
            "$p = Get-CimInstance Win32_Process | Where-Object {{ $_.CommandLine -like '*{}*' }}; \
             if ($p) {{ '{{0}}|{{1}}' -f $p.Count, [math]::Round(($p | Measure-Object -Property PrivatePageCount -Sum).Sum/1MB,1) }}",
            account_id.replace('\'', "''")
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if text.is_empty() {
            return None;
        }
        let mut parts = text.split('|');
        let count = parts.next()?.parse::<usize>().ok()?;
        let mb = parts.next()?.replace(',', ".").parse::<f64>().ok()?;
        if count == 0 {
            None
        } else {
            Some((count, mb))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let out = Command::new("ps")
            .args(["-eo", "rss,args"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut count = 0usize;
        let mut total_kb = 0f64;
        for line in text.lines() {
            if !line.contains(account_id) {
                continue;
            }
            let mut parts = line.split_whitespace();
            if let Some(rss_str) = parts.next() {
                if let Ok(kb) = rss_str.parse::<f64>() {
                    count += 1;
                    total_kb += kb;
                }
            }
        }
        if count == 0 {
            None
        } else {
            Some((count, (total_kb / 1024.0 * 10.0).round() / 10.0))
        }
    }
}

pub fn kill_pid_tree(pid: u32) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .output();
    }
}
