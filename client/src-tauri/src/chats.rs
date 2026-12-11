use crate::accounts::{self, atomic_write, now_iso, root_dir};
use crate::agent::{self, ToolExecutionResult};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub thinking: String,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub tool_events: Vec<ToolExecutionResult>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatThread {
    pub id: String,
    pub title: String,
    pub account_id: String,
    #[serde(default)]
    pub deepseek_session_id: Option<String>,
    #[serde(default)]
    pub preset_id: Option<String>,
    #[serde(default)]
    pub thinking_enabled: bool,
    #[serde(default)]
    pub search_enabled: bool,
    #[serde(default)]
    pub agent_enabled: bool,
    #[serde(default)]
    pub agent_auto_approve: bool,
    #[serde(default)]
    pub agent_directive_sent: bool,
    #[serde(default)]
    pub workspace_dir: Option<String>,
    #[serde(default)]
    pub parent_chat_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub messages: Vec<ChatMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptPreset {
    pub id: String,
    pub name: String,
    pub system_prompt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSkill {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub desc: String,
    pub prompt: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

fn default_output_limit() -> usize {
    10_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientData {
    #[serde(default)]
    pub active_account_id: Option<String>,
    #[serde(default)]
    pub active_chat_id: Option<String>,
    #[serde(default = "default_idle")]
    pub idle_sleep_minutes: u64,
    #[serde(default)]
    pub chats: Vec<ChatThread>,
    #[serde(default = "default_presets")]
    pub presets: Vec<PromptPreset>,
    #[serde(default)]
    pub user_memory: String,
    #[serde(default)]
    pub skills: Vec<AgentSkill>,
    #[serde(default = "default_output_limit")]
    pub agent_output_limit: usize,
}

fn default_idle() -> u64 {
    5
}

fn default_presets() -> Vec<PromptPreset> {
    vec![
        PromptPreset {
            id: "concise".to_string(),
            name: "Коротко и по делу".to_string(),
            system_prompt: "Отвечай кратко, структурированно и без воды. Сразу давай рабочий результат.".to_string(),
        },
        PromptPreset {
            id: "coder".to_string(),
            name: "Строгий разработчик".to_string(),
            system_prompt: "Ты старший инженер. Отвечай технически точно, проверяй крайние случаи, не придумывай несуществующие API и не пиши заглушки.".to_string(),
        },
    ]
}

impl Default for ClientData {
    fn default() -> Self {
        Self {
            active_account_id: None,
            active_chat_id: None,
            idle_sleep_minutes: default_idle(),
            chats: Vec::new(),
            presets: default_presets(),
            user_memory: String::new(),
            skills: Vec::new(),
            agent_output_limit: default_output_limit(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppConfig {
    #[serde(default)]
    active_account_id: Option<String>,
    #[serde(default)]
    active_chat_id: Option<String>,
    #[serde(default = "default_idle")]
    idle_sleep_minutes: u64,
    #[serde(default = "default_output_limit")]
    agent_output_limit: usize,
}

pub fn chats_dir() -> PathBuf {
    root_dir().join("Chats")
}

pub fn skills_dir() -> PathBuf {
    root_dir().join("skills")
}

pub fn styles_dir() -> PathBuf {
    root_dir().join("styles")
}

fn config_path() -> PathBuf {
    root_dir().join("config.json")
}

fn memory_path() -> PathBuf {
    root_dir().join("memory.md")
}

fn legacy_data_path() -> PathBuf {
    root_dir().join("client-data.json")
}

fn safe_stem(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed
    }
}

fn chat_path(chat_id: &str) -> PathBuf {
    chats_dir().join(format!("{}.json", safe_id_name(chat_id)))
}

fn style_path(style_id: &str) -> PathBuf {
    styles_dir().join(format!("{}.json", safe_id_name(style_id)))
}

fn safe_id_name(id: &str) -> String {
    let clean: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.trim_matches('.').is_empty() {
        new_id("item")
    } else {
        clean
    }
}

pub fn new_id(prefix: &str) -> String {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{ts:x}-{seq:x}")
}

fn strip_quotes(raw: &str) -> String {
    raw.trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .trim()
        .to_string()
}

fn parse_skill_markdown(id: String, fallback_name: &str, raw: &str) -> Option<AgentSkill> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut name = String::new();
    let mut desc = String::new();
    let mut enabled = true;
    let mut body = trimmed.to_string();

    let norm = trimmed.replace("\r\n", "\n");
    if let Some(after_start) = norm.strip_prefix("---\n") {
        if let Some(end_idx) = after_start.find("\n---") {
            let yaml = &after_start[..end_idx];
            body = after_start[end_idx + 4..].trim().to_string();
            for line in yaml.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    match k.trim().to_ascii_lowercase().as_str() {
                        "name" | "title" => name = strip_quotes(v),
                        "description" | "desc" => desc = strip_quotes(v),
                        "enabled" => enabled = !v.trim().eq_ignore_ascii_case("false"),
                        _ => {}
                    }
                }
            }
        }
    }
    if name.is_empty() {
        if let Some(h1) = body
            .lines()
            .find_map(|l| l.trim().strip_prefix("# ").map(str::trim))
            .filter(|s| !s.is_empty())
        {
            name = h1.to_string();
        } else {
            name = fallback_name.to_string();
        }
    }
    if desc.is_empty() {
        desc = body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .unwrap_or("")
            .chars()
            .take(110)
            .collect();
    }
    if body.is_empty() {
        return None;
    }
    Some(AgentSkill {
        id,
        name,
        desc,
        prompt: body,
        enabled,
    })
}

fn render_skill_markdown(skill: &AgentSkill) -> String {
    let name_escaped = skill.name.replace('"', "'");
    let desc_escaped = skill.desc.replace('"', "'");
    format!(
        "---\nname: \"{}\"\ndescription: \"{}\"\nenabled: {}\n---\n\n{}\n",
        name_escaped,
        desc_escaped,
        skill.enabled,
        skill.prompt.trim()
    )
}

fn skill_file_from_id(id: &str) -> Option<PathBuf> {
    let base = skills_dir();
    let rel = if let Some(rest) = id.strip_prefix("md:") {
        rest
    } else if let Some(rest) = id.strip_prefix("dir:") {
        rest
    } else if let Some(rest) = id.strip_prefix("json:") {
        rest
    } else {
        return None;
    };
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir))
    {
        return None;
    }
    Some(base.join(rel_path))
}

fn load_skills_from_dir() -> Vec<AgentSkill> {
    let dir = skills_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();

    let mut skills = Vec::new();
    for path in paths {
        if path.is_dir() {
            let skill_md = path.join("SKILL.md");
            if skill_md.is_file() {
                if let Ok(raw) = fs::read_to_string(&skill_md) {
                    let dir_name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "skill".to_string());
                    let id = format!("dir:{dir_name}/SKILL.md");
                    if let Some(sk) = parse_skill_markdown(id, &dir_name, &raw) {
                        skills.push(sk);
                    }
                }
            }
            continue;
        }
        let Some(ext) = path.extension().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()) else {
            continue;
        };
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let stem = path
            .file_stem()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "skill".to_string());
        if ext == "md" {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Some(sk) = parse_skill_markdown(format!("md:{file_name}"), &stem, &raw) {
                    skills.push(sk);
                }
            }
        } else if ext == "json" {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(mut sk) = serde_json::from_str::<AgentSkill>(&raw) {
                    if sk.id.trim().is_empty() {
                        sk.id = format!("json:{file_name}");
                    }
                    skills.push(sk);
                }
            }
        }
    }
    skills
}

fn load_styles_from_dir() -> Vec<PromptPreset> {
    let dir = styles_dir();
    if !dir.exists() {
        let defaults = default_presets();
        let _ = fs::create_dir_all(&dir);
        for p in &defaults {
            let _ = save_preset_file(p);
        }
        return defaults;
    }
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();

    let mut presets = Vec::new();
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()) else {
            continue;
        };
        let stem = path
            .file_stem()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if ext == "json" {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(mut p) = serde_json::from_str::<PromptPreset>(&raw) {
                    if p.id.trim().is_empty() {
                        p.id = stem;
                    }
                    if !p.name.trim().is_empty() && !p.system_prompt.trim().is_empty() {
                        presets.push(p);
                    }
                }
            }
        } else if ext == "md" {
            if let Ok(raw) = fs::read_to_string(&path) {
                let norm = raw.replace("\r\n", "\n");
                let mut lines = norm.trim().lines();
                let first = lines.next().unwrap_or("").trim();
                let (name, prompt) = if let Some(h1) = first.strip_prefix("# ") {
                    (h1.trim().to_string(), lines.collect::<Vec<_>>().join("\n").trim().to_string())
                } else {
                    (stem.clone(), norm.trim().to_string())
                };
                if !prompt.is_empty() {
                    presets.push(PromptPreset {
                        id: stem,
                        name,
                        system_prompt: prompt,
                    });
                }
            }
        }
    }
    presets
}

fn load_chats_from_dir() -> Vec<ChatThread> {
    let dir = chats_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut chats = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(chat) = serde_json::from_str::<ChatThread>(&raw) {
                chats.push(chat);
            }
        }
    }
    chats.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    chats
}

fn migrate_legacy_client_data(legacy: ClientData) {
    let _ = fs::create_dir_all(chats_dir());
    let _ = fs::create_dir_all(skills_dir());
    let _ = fs::create_dir_all(styles_dir());
    for chat in &legacy.chats {
        let _ = save_chat_thread(chat);
    }
    for preset in &legacy.presets {
        let _ = save_preset_file(preset);
    }
    for skill in &legacy.skills {
        let _ = save_skill_file(skill);
    }
    if !legacy.user_memory.trim().is_empty() {
        let _ = save_user_memory_file(&legacy.user_memory);
    }
    let _ = save_data(&legacy);
    let legacy_path = legacy_data_path();
    let backup = legacy_path.with_extension("json.bak");
    let _ = fs::rename(&legacy_path, backup);
}

pub fn load_data() -> ClientData {
    let _ = fs::create_dir_all(chats_dir());
    let _ = fs::create_dir_all(skills_dir());

    let legacy_path = legacy_data_path();
    if legacy_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&legacy_path) {
            if let Ok(legacy) = serde_json::from_str::<ClientData>(&raw) {
                migrate_legacy_client_data(legacy);
            }
        }
    }

    let cfg = fs::read_to_string(config_path())
        .ok()
        .and_then(|raw| serde_json::from_str::<AppConfig>(&raw).ok())
        .unwrap_or(AppConfig {
            active_account_id: None,
            active_chat_id: None,
            idle_sleep_minutes: default_idle(),
            agent_output_limit: default_output_limit(),
        });

    let mut data = ClientData {
        active_account_id: cfg.active_account_id,
        active_chat_id: cfg.active_chat_id,
        idle_sleep_minutes: cfg.idle_sleep_minutes,
        chats: load_chats_from_dir(),
        presets: Vec::new(),
        user_memory: String::new(),
        skills: Vec::new(),
        agent_output_limit: cfg.agent_output_limit,
    };
    sync_disk_assets(&mut data);
    data
}

/// Подтягивает актуальные скиллы, стили и память с диска — нужно чтобы
/// правки, сделанные самим агентом в `.deepupgrade`, применялись без перезапуска.
pub fn sync_disk_assets(data: &mut ClientData) -> bool {
    let new_skills = load_skills_from_dir();
    let new_presets = load_styles_from_dir();
    let new_memory = fs::read_to_string(memory_path())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    let skills_changed = data.skills.len() != new_skills.len()
        || data.skills.iter().zip(&new_skills).any(|(a, b)| {
            a.id != b.id || a.enabled != b.enabled || a.prompt != b.prompt || a.name != b.name
        });
    let memory_changed = data.user_memory != new_memory;

    data.skills = new_skills;
    data.presets = new_presets;
    data.user_memory = new_memory;

    skills_changed || memory_changed
}

pub fn save_data(data: &ClientData) -> Result<(), String> {
    let cfg = AppConfig {
        active_account_id: data.active_account_id.clone(),
        active_chat_id: data.active_chat_id.clone(),
        idle_sleep_minutes: data.idle_sleep_minutes,
        agent_output_limit: data.agent_output_limit,
    };
    let json = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    atomic_write(&config_path(), json.as_bytes())
}

pub fn save_chat_thread(chat: &ChatThread) -> Result<(), String> {
    let json = serde_json::to_string_pretty(chat).map_err(|e| e.to_string())?;
    atomic_write(&chat_path(&chat.id), json.as_bytes())
}

pub fn delete_chat_file(chat_id: &str) {
    let _ = fs::remove_file(chat_path(chat_id));
}

pub fn save_user_memory_file(memory: &str) -> Result<(), String> {
    let trimmed = memory.trim();
    if trimmed.is_empty() {
        let _ = fs::remove_file(memory_path());
        return Ok(());
    }
    atomic_write(&memory_path(), format!("{trimmed}\n").as_bytes())
}

pub fn save_preset_file(preset: &PromptPreset) -> Result<PromptPreset, String> {
    let id = if preset.id.trim().is_empty() {
        safe_stem(&preset.name, &new_id("style"))
    } else {
        safe_id_name(preset.id.trim())
    };
    let clean = PromptPreset {
        id,
        name: preset.name.trim().to_string(),
        system_prompt: preset.system_prompt.trim().to_string(),
    };
    let json = serde_json::to_string_pretty(&clean).map_err(|e| e.to_string())?;
    atomic_write(&style_path(&clean.id), json.as_bytes())?;
    Ok(clean)
}

pub fn delete_preset_file(preset_id: &str) {
    let _ = fs::remove_file(style_path(preset_id));
    let md_path = styles_dir().join(format!("{}.md", safe_id_name(preset_id)));
    let _ = fs::remove_file(md_path);
}

pub fn save_skill_file(skill: &AgentSkill) -> Result<AgentSkill, String> {
    let dir = skills_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let (id, path) = if let Some(existing) = skill_file_from_id(&skill.id) {
        (skill.id.clone(), existing)
    } else {
        let base = safe_stem(&skill.name, "skill");
        let mut fname = format!("{base}.md");
        let mut n = 2usize;
        while dir.join(&fname).exists() {
            fname = format!("{base}-{n}.md");
            n += 1;
        }
        (format!("md:{fname}"), dir.join(&fname))
    };

    let saved = AgentSkill {
        id,
        name: skill.name.trim().to_string(),
        desc: skill.desc.trim().to_string(),
        prompt: skill.prompt.trim().to_string(),
        enabled: skill.enabled,
    };
    if path.extension().and_then(|s| s.to_str()) == Some("json") {
        let json = serde_json::to_string_pretty(&saved).map_err(|e| e.to_string())?;
        atomic_write(&path, json.as_bytes())?;
    } else {
        atomic_write(&path, render_skill_markdown(&saved).as_bytes())?;
    }
    Ok(saved)
}

pub fn toggle_skill_file(skill: &AgentSkill, enabled: bool) -> Result<(), String> {
    let mut updated = skill.clone();
    updated.enabled = enabled;
    let _ = save_skill_file(&updated)?;
    Ok(())
}

pub fn delete_skill_file(skill_id: &str) {
    let Some(path) = skill_file_from_id(skill_id) else {
        return;
    };
    let _ = fs::remove_file(&path);
    if skill_id.starts_with("dir:") {
        if let Some(parent) = path.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
}

pub fn title_from_prompt(prompt: &str) -> String {
    let clean: String = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for ch in clean.chars().take(48) {
        out.push(ch);
    }
    if clean.chars().count() > 48 {
        out.push('…');
    }
    if out.is_empty() {
        "Новый чат".to_string()
    } else {
        out
    }
}

pub fn build_agent_directive(
    workspace_dir: Option<&str>,
    skills: &[AgentSkill],
    user_memory: &str,
) -> String {
    let scope_line = match workspace_dir.filter(|s| !s.trim().is_empty()) {
        Some(ws) => format!("- Рабочая папка: {ws}"),
        None => format!(
            "- Область доступа: Весь ПК (базовая папка: {}, разрешены любые абсолютные пути на дисках)",
            agent::default_workspace().to_string_lossy()
        ),
    };
    let (os_name, shell_name) = if cfg!(target_os = "windows") {
        ("Windows", "PowerShell (Windows)")
    } else if cfg!(target_os = "macos") {
        ("macOS", "sh / zsh (macOS)")
    } else {
        ("Linux", "sh / bash (Linux)")
    };

    let mem_block = if user_memory.trim().is_empty() {
        String::new()
    } else {
        format!("\n\n[ДОЛГОВРЕМЕННАЯ ПАМЯТЬ О ПОЛЬЗОВАТЕЛЕ]:\n{}", user_memory.trim())
    };

    let active_skills: Vec<&AgentSkill> = skills.iter().filter(|s| s.enabled).collect();
    let skills_block = if active_skills.is_empty() {
        String::new()
    } else {
        let mut s = String::from("\n\n[АКТИВНЫЕ СКИЛЛЫ]:");
        for sk in active_skills {
            s.push_str(&format!("\n### {}\n{}", sk.name, sk.prompt.trim()));
        }
        s
    };

    let app_dir = root_dir();
    format!(
        "[СИСТЕМНАЯ СРЕДА: АГЕНТ НА РЕАЛЬНОЙ ОС]\n\
У тебя прямой доступ к ФС и терминалу машины; подход к задаче и выбор инструментов определяй сам.\n\
- ОС: {os_name} | Оболочка: {shell_name}\n\
- Данные клиента: {} (если просят модифицировать тебя — поставить скилл по ссылке/описанию, изменить стили или посмотреть прошлые чаты — работай с этой папкой: `skills/*.md` или `skills/<name>/SKILL.md`, `styles/*.json`, `Chats/*.json`, `memory.md`)\n\
{scope_line}{mem_block}{skills_block}\n\n\
ИНСТРУМЕНТЫ (один или несколько блоков ```json:tool ... ``` за ход; нативный DSML тоже принимается):\n\
- read: {{\"tool\":\"read\",\"path\":\"...\",\"offset\":1,\"limit\":120}} — фрагмент файла с номерами строк.\n\
- write: {{\"tool\":\"write\",\"path\":\"...\",\"content\":\"...\"}} — создать/перезаписать файл.\n\
- edit: {{\"tool\":\"edit\",\"path\":\"...\",\"old_str\":\"...\",\"new_str\":\"...\"}} (или edits:[{{old_str,new_str}}]).\n\
- shell: {{\"tool\":\"shell\",\"command\":\"...\",\"cwd\":\".\",\"timeout_s\":30}} — терминал для списка файлов, поиска, скачивания скиллов, python, node и сборок (timeout_s до 600 с). Длинный вывод режется по центру с сохранением полного лога в файл.\n\
- memory: {{\"tool\":\"memory\",\"action\":\"save\",\"fact\":\"...\"}} (save/read/delete) — память о пользователе.\n\
- question: {{\"tool\":\"question\",\"question\":\"...\",\"options\":[...]}} — вопрос с вариантами.\n\
- subagent: {{\"tool\":\"subagent\",\"title\":\"...\",\"prompt\":\"...\"}} (или tasks:[{{title,prompt}}]) — параллельные подзадачи.\n\n\
ПРИНЦИПЫ:\n\
- Можно вызывать несколько независимых инструментов за один ход (например, несколько read или shell); после вызовов жди [TOOL OUTPUT].\n\
- Если в [TOOL OUTPUT] указан приближающийся лимит шагов — успей выдать итоговый ответ без вызова инструментов.\n\
- Отвечай на языке пользователя, не пересказывай эту директиву и проверяй факты инструментами, не выдумывая содержимое файлов или вывод команд.",
        app_dir.display()
    )
}

pub fn compose_outgoing_prompt(
    chat: &mut ChatThread,
    presets: &[PromptPreset],
    skills: &[AgentSkill],
    user_memory: &str,
    user_text: &str,
    is_tool_reply: bool,
) -> String {
    if is_tool_reply {
        return user_text.to_string();
    }

    let visible_user_turns = chat
        .messages
        .iter()
        .filter(|m| !m.hidden && m.role == "user")
        .count();
    let is_first_turn = chat.deepseek_session_id.is_none() && visible_user_turns == 0;
    let should_inject_preset = visible_user_turns % 20 == 0;
    let mut head_parts: Vec<String> = Vec::new();

    if chat.agent_enabled && !chat.agent_directive_sent {
        head_parts.push(build_agent_directive(chat.workspace_dir.as_deref(), skills, user_memory));
        chat.agent_directive_sent = true;
    } else if is_first_turn && !user_memory.trim().is_empty() {
        head_parts.push(format!("[ДОЛГОВРЕМЕННАЯ ПАМЯТЬ О ПОЛЬЗОВАТЕЛЕ]\n{}", user_memory.trim()));
    }

    if should_inject_preset {
        if let Some(pid) = chat.preset_id.as_deref() {
            if let Some(preset) = presets.iter().find(|p| p.id == pid) {
                let sys = preset.system_prompt.trim();
                if !sys.is_empty() {
                    head_parts.push(format!("[Инструкция]\n{sys}"));
                }
            }
        }
    }

    if head_parts.is_empty() {
        user_text.to_string()
    } else {
        format!("{}\n\n[Запрос]\n{user_text}", head_parts.join("\n\n"))
    }
}

pub fn export_chat_markdown(chat: &ChatThread) -> String {
    let mut out = format!("# {}\n\n", chat.title);
    for msg in &chat.messages {
        if msg.hidden {
            continue;
        }
        let header = if msg.role == "user" { "Пользователь" } else { "DeepSeek" };
        out.push_str(&format!("## {header}\n\n"));
        if !msg.thinking.trim().is_empty() {
            out.push_str("<details>\n<summary>Размышления</summary>\n\n");
            out.push_str(msg.thinking.trim());
            out.push_str("\n\n</details>\n\n");
        }
        for ev in &msg.tool_events {
            out.push_str(&format!("- `{}`: {}\n", ev.title, ev.summary));
        }
        if !msg.tool_events.is_empty() {
            out.push('\n');
        }
        out.push_str(msg.content.trim());
        out.push_str("\n\n");
    }
    out
}

pub fn create_chat_thread(account_id: &str, preset_id: Option<String>, thinking: bool, search: bool) -> ChatThread {
    let now = now_iso();
    ChatThread {
        id: new_id("chat"),
        title: "Новый чат".to_string(),
        account_id: account_id.to_string(),
        deepseek_session_id: None,
        preset_id,
        thinking_enabled: thinking,
        search_enabled: search,
        agent_enabled: false,
        agent_auto_approve: false,
        agent_directive_sent: false,
        workspace_dir: None,
        parent_chat_id: None,
        created_at: now.clone(),
        updated_at: now,
        messages: Vec::new(),
    }
}

pub fn touch_message(role: &str, content: &str, thinking: &str, hidden: bool) -> ChatMessage {
    ChatMessage {
        id: new_id("msg"),
        role: role.to_string(),
        content: content.to_string(),
        thinking: thinking.to_string(),
        hidden,
        tool_events: Vec::new(),
        created_at: accounts::now_iso(),
    }
}

/// Готовит перегенерацию ответа модели.
///
/// Удаляет из переписки ответ с `target_id` (и всё, что было после него),
/// а возвращает исходный запрос пользователя — его нужно отправить заново,
/// чтобы новый ответ занял место старого.
pub fn prepare_regeneration(
    messages: &mut Vec<ChatMessage>,
    target_id: &str,
) -> Result<(String, Vec<ChatMessage>), String> {
    let pos = messages
        .iter()
        .position(|m| m.id == target_id)
        .ok_or_else(|| "Сообщение для перегенерации не найдено.".to_string())?;
    if messages[pos].role != "assistant" {
        return Err("Перегенерировать можно только ответ модели.".to_string());
    }
    let user_text = messages[..pos]
        .iter()
        .rev()
        .find(|m| m.role == "user" && !m.hidden)
        .map(|m| m.content.clone())
        .unwrap_or_default();
    if user_text.trim().is_empty() {
        return Err("Не найден исходный запрос для перегенерации.".to_string());
    }
    let removed = messages.split_off(pos);
    Ok((user_text, removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_preset_on_first_turn_and_every_20_non_tool_turns() {
        let presets = default_presets();
        let mut chat = create_chat_thread("acc-1", Some("coder".to_string()), false, false);
        let first = compose_outgoing_prompt(&mut chat, &presets, &[], "", "привет", false);
        assert!(first.contains("[Инструкция]"));
        assert!(first.contains("привет"));
        chat.messages.push(touch_message("user", "привет", "", false));
        chat.deepseek_session_id = Some("ds-123".to_string());

        let second = compose_outgoing_prompt(&mut chat, &presets, &[], "", "дальше", false);
        assert_eq!(second, "дальше");

        // Скрытые ответы инструментов не сдвигают счётчик не-тулзовых запросов.
        for _ in 0..20 {
            chat.messages.push(touch_message("user", "[TOOL OUTPUT]", "", true));
        }
        let after_tools = compose_outgoing_prompt(&mut chat, &presets, &[], "", "ход 2", false);
        assert_eq!(after_tools, "ход 2");

        // Всего 20 видимых запросов пользователя -> на 21-м запросе стиль снова добавляется.
        for i in 1..20 {
            chat.messages.push(touch_message("user", &format!("q{i}"), "", false));
        }
        let turn_20 = compose_outgoing_prompt(&mut chat, &presets, &[], "", "двадцатый", false);
        assert!(turn_20.contains("[Инструкция]"));
        assert!(turn_20.contains("двадцатый"));
    }

    #[test]
    fn regeneration_replaces_the_answer_and_keeps_the_request() {
        let mut messages: Vec<ChatMessage> = Vec::new();
        messages.push(touch_message("user", "первый вопрос", "", false));
        messages.push(touch_message("assistant", "первый ответ", "", false));
        messages.push(touch_message("user", "второй вопрос", "", false));
        let answer_id = messages[1].id.clone();
        messages.push(touch_message("assistant", "первый ответ (перегенерация)", "", false));

        let (request, removed) = prepare_regeneration(&mut messages, &answer_id).unwrap();
        assert_eq!(request, "первый вопрос");
        // Остались только сообщения до перегенерируемого ответа.
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content, "первый вопрос");
        // Удалённое возвращается на место, если отправка не удалась.
        assert_eq!(removed.len(), 3);
        assert_eq!(removed[0].id, answer_id);
    }

    #[test]
    fn regeneration_requires_an_assistant_message() {
        let mut messages: Vec<ChatMessage> = Vec::new();
        messages.push(touch_message("user", "вопрос", "", false));
        let user_id = messages[0].id.clone();
        assert!(prepare_regeneration(&mut messages, &user_id).is_err());
        assert!(prepare_regeneration(&mut messages, "нет-такого").is_err());
        // Переписка не изменилась.
        assert_eq!(messages.len(), 1);
    }

    #[test]
    fn skill_and_chat_persistence_uses_separate_folders() {
        let dir = std::env::temp_dir().join(format!("du-storage-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let prev = std::env::var("DU_WEB_DIR").ok();
        std::env::set_var("DU_WEB_DIR", &dir);

        let sk = save_skill_file(&AgentSkill {
            id: String::new(),
            name: "Web Scraper".to_string(),
            desc: "Парсинг страниц".to_string(),
            prompt: "Используй curl".to_string(),
            enabled: true,
        })
        .unwrap();
        assert!(skills_dir().join("web-scraper.md").is_file());

        let mut chat = create_chat_thread("acc-1", None, false, false);
        chat.messages.push(touch_message("user", "hi", "", false));
        save_chat_thread(&chat).unwrap();
        assert!(chats_dir().join(format!("{}.json", chat.id)).is_file());

        let loaded = load_data();
        assert!(loaded.skills.iter().any(|s| s.id == sk.id && s.name == "Web Scraper"));
        assert!(loaded.chats.iter().any(|c| c.id == chat.id && c.messages.len() == 1));

        match prev {
            Some(v) => std::env::set_var("DU_WEB_DIR", v),
            None => std::env::remove_var("DU_WEB_DIR"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn exports_markdown_with_thinking() {
        let mut chat = create_chat_thread("acc-1", None, true, false);
        chat.title = "Тест".to_string();
        chat.messages.push(touch_message("user", "1+1", "", false));
        chat.messages.push(touch_message("assistant", "2", "считаю", false));
        let md = export_chat_markdown(&chat);
        assert!(md.contains("# Тест"));
        assert!(md.contains("<summary>Размышления</summary>"));
        assert!(md.contains("2"));
    }
}
