use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{SystemTime, UNIX_EPOCH};

static LEGACY_MIGRATION: Once = Once::new();

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountMeta {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub email: String,
    #[serde(default = "default_browser")]
    pub browser: String,
    #[serde(default)]
    pub source_profile: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub last_used_at: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    pub id: String,
    pub label: String,
    pub email: String,
    pub browser: String,
    pub source_profile: String,
    pub created_at: String,
    pub last_used_at: String,
    pub has_profile: bool,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSessionState {
    pub port: u16,
    pub pid: Option<u32>,
    #[serde(default)]
    pub target_id: String,
    #[serde(default = "default_browser")]
    pub browser: String,
    #[serde(default)]
    pub login: bool,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub last_used: String,
}

fn default_browser() -> String {
    "chrome".to_string()
}

pub fn home_dir() -> PathBuf {
    if let Ok(v) = env::var("HOME") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    if let Ok(v) = env::var("USERPROFILE") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    PathBuf::from(".")
}

fn app_data_base_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        for var in ["APPDATA", "LOCALAPPDATA"] {
            if let Ok(v) = env::var(var) {
                if !v.trim().is_empty() {
                    return PathBuf::from(v);
                }
            }
        }
        return home_dir();
    }
    #[cfg(target_os = "macos")]
    {
        return home_dir().join("Library").join("Application Support");
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(v) = env::var("XDG_DATA_HOME") {
            if !v.trim().is_empty() {
                return PathBuf::from(v);
            }
        }
        home_dir().join(".local").join("share")
    }
}

fn copy_dir_for_migration(src: &Path, dst: &Path) {
    if fs::create_dir_all(dst).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(name_str.as_ref(), "LOCK" | "lockfile" | "SingletonLock") {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        if from.is_dir() {
            copy_dir_for_migration(&from, &to);
        } else {
            let _ = fs::copy(&from, &to);
        }
    }
}

fn migrate_legacy_root_once(target: &Path) {
    LEGACY_MIGRATION.call_once(|| {
        if target.join("accounts").exists()
            || target.join("config.json").exists()
            || target.join("Chats").exists()
            || target.join("client-data.json").exists()
        {
            return;
        }
        let legacy = home_dir().join(".deepupgrade-web");
        if !legacy.is_dir() {
            return;
        }
        if let Some(parent) = target.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if !target.exists() && fs::rename(&legacy, target).is_ok() {
            return;
        }
        copy_dir_for_migration(&legacy, target);
    });
}

pub fn root_dir() -> PathBuf {
    if let Ok(dir) = env::var("DU_WEB_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    let target = app_data_base_dir().join(".deepupgrade");
    migrate_legacy_root_once(&target);
    target
}

pub fn accounts_dir() -> Result<PathBuf, String> {
    let dir = root_dir().join("accounts");
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create accounts dir: {e}"))?;
    Ok(dir)
}

pub fn account_dir(id: &str) -> PathBuf {
    root_dir().join("accounts").join(id)
}

pub fn profile_dir(id: &str) -> PathBuf {
    account_dir(id).join("profile")
}

fn meta_path(id: &str) -> PathBuf {
    account_dir(id).join("meta.json")
}

fn state_path(id: &str) -> PathBuf {
    account_dir(id).join("session.json")
}

pub fn now_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Compact UTC timestamp without pulling in chrono.
    let days = secs / 86400;
    let rem = secs % 86400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days as i64);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

fn slugify(label: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in label.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 24 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "account".to_string()
    } else {
        trimmed
    }
}

fn unique_id(label: &str) -> String {
    let base = slugify(label);
    let mut id = base.clone();
    let mut attempt = 1usize;
    while account_dir(&id).exists() {
        attempt += 1;
        id = format!("{base}-{attempt}");
    }
    id
}

fn normalize(id: &str, meta: AccountMeta) -> AccountInfo {
    let has_profile = profile_dir(id).join("Default").exists();
    AccountInfo {
        id: id.to_string(),
        label: if meta.label.is_empty() {
            id.to_string()
        } else {
            meta.label
        },
        email: meta.email,
        browser: if meta.browser.is_empty() {
            "chrome".to_string()
        } else {
            meta.browser
        },
        source_profile: meta.source_profile,
        created_at: meta.created_at,
        last_used_at: meta.last_used_at,
        has_profile,
        note: meta.note,
    }
}

pub fn read_account(id: &str) -> Option<AccountInfo> {
    let raw = fs::read_to_string(meta_path(id)).ok()?;
    let meta: AccountMeta = serde_json::from_str(&raw).ok()?;
    Some(normalize(id, meta))
}

pub fn list_accounts() -> Result<Vec<AccountInfo>, String> {
    let dir = accounts_dir()?;
    let mut list = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| format!("Failed to read accounts dir: {e}"))? {
        let entry = match entry {
            Ok(v) => v,
            Err(_) => continue,
        };
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let id = entry.file_name().to_string_lossy().to_string();
        if let Some(acc) = read_account(&id) {
            list.push(acc);
        }
    }
    list.sort_by(|a, b| b.last_used_at.cmp(&a.last_used_at));
    Ok(list)
}

pub fn save_account(meta: &AccountMeta) -> Result<AccountInfo, String> {
    let dir = account_dir(&meta.id);
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create account dir: {e}"))?;
    let json = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
    atomic_write(&meta_path(&meta.id), json.as_bytes())?;
    read_account(&meta.id).ok_or_else(|| "Failed to read saved account".to_string())
}

pub fn create_account(
    label: &str,
    email: &str,
    browser: &str,
    source_profile: &str,
) -> Result<AccountInfo, String> {
    let id = unique_id(label);
    fs::create_dir_all(profile_dir(&id)).map_err(|e| format!("Failed to create profile dir: {e}"))?;
    let meta = AccountMeta {
        id: id.clone(),
        label: if label.trim().is_empty() {
            id
        } else {
            label.trim().to_string()
        },
        email: email.trim().to_string(),
        browser: if browser.trim().is_empty() {
            "chrome".to_string()
        } else {
            browser.trim().to_string()
        },
        source_profile: source_profile.trim().to_string(),
        created_at: now_iso(),
        last_used_at: String::new(),
        note: String::new(),
    };
    save_account(&meta)
}

pub fn touch_account(id: &str) {
    if let Ok(raw) = fs::read_to_string(meta_path(id)) {
        if let Ok(mut meta) = serde_json::from_str::<AccountMeta>(&raw) {
            meta.last_used_at = now_iso();
            let _ = save_account(&meta);
        }
    }
}

pub fn remove_account(id: &str) -> Result<(), String> {
    let dir = account_dir(id);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("Failed to remove account dir: {e}"))?;
    }
    Ok(())
}

pub fn read_state(id: &str) -> Option<BrowserSessionState> {
    let raw = fs::read_to_string(state_path(id)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn write_state(id: &str, state: &BrowserSessionState) -> Result<(), String> {
    let path = state_path(id);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    atomic_write(&path, json.as_bytes())
}

pub fn clear_state(id: &str) {
    let _ = fs::remove_file(state_path(id));
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).map_err(|e| format!("write failed: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("rename failed: {e}"))?;
    Ok(())
}
