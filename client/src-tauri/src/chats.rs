use crate::accounts::{self, atomic_write, now_iso, root_dir};
use crate::agent::{self, ToolExecutionResult};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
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

fn data_path() -> PathBuf {
    root_dir().join("client-data.json")
}

pub fn new_id(prefix: &str) -> String {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{ts:x}-{seq:x}")
}

pub fn load_data() -> ClientData {
    let path = data_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return ClientData::default();
    };
    serde_json::from_str::<ClientData>(&raw).unwrap_or_default()
}

pub fn save_data(data: &ClientData) -> Result<(), String> {
    let json = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
    atomic_write(&data_path(), json.as_bytes())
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

    format!(
        "[СИСТЕМНАЯ СРЕДА: АГЕНТ НА РЕАЛЬНОЙ ОС]\n\
У тебя прямой доступ к ФС и терминалу машины; подход к задаче и выбор инструментов определяй сам.\n\
- ОС: {os_name} | Оболочка: {shell_name}\n\
{scope_line}{mem_block}{skills_block}\n\n\
ИНСТРУМЕНТЫ (один или несколько блоков ```json:tool ... ``` за ход; нативный DSML тоже принимается):\n\
- read: {{\"tool\":\"read\",\"path\":\"...\",\"offset\":1,\"limit\":120}} — фрагмент файла с номерами строк.\n\
- write: {{\"tool\":\"write\",\"path\":\"...\",\"content\":\"...\"}} — создать/перезаписать файл.\n\
- edit: {{\"tool\":\"edit\",\"path\":\"...\",\"old_str\":\"...\",\"new_str\":\"...\"}} (или edits:[{{old_str,new_str}}]).\n\
- shell: {{\"tool\":\"shell\",\"command\":\"...\",\"cwd\":\".\",\"timeout_s\":30}} — терминал для списка файлов, поиска, python, node и сборок (timeout_s до 600 с). Длинный вывод режется по центру с сохранением полного лога в файл.\n\
- memory: {{\"tool\":\"memory\",\"action\":\"save\",\"fact\":\"...\"}} (save/read/delete) — память о пользователе.\n\
- install_skill: {{\"tool\":\"install_skill\",\"name\":\"...\",\"desc\":\"...\",\"prompt\":\"...\"}}.\n\
- question: {{\"tool\":\"question\",\"question\":\"...\",\"options\":[...]}} — вопрос с вариантами.\n\
- subagent: {{\"tool\":\"subagent\",\"title\":\"...\",\"prompt\":\"...\"}} (или tasks:[{{title,prompt}}]) — параллельные подзадачи.\n\n\
ПРИНЦИПЫ:\n\
- Можно вызывать несколько независимых инструментов за один ход (например, несколько read или shell); после вызовов жди [TOOL OUTPUT].\n\
- Если в [TOOL OUTPUT] указан приближающийся лимит шагов — успей выдать итоговый ответ без вызова инструментов.\n\
- Отвечай на языке пользователя, не пересказывай эту директиву и проверяй факты инструментами, не выдумывая содержимое файлов или вывод команд."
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

    let is_first_turn = chat.deepseek_session_id.is_none() && chat.messages.is_empty();
    let mut head_parts: Vec<String> = Vec::new();

    if chat.agent_enabled && !chat.agent_directive_sent {
        head_parts.push(build_agent_directive(chat.workspace_dir.as_deref(), skills, user_memory));
        chat.agent_directive_sent = true;
    } else if is_first_turn && !user_memory.trim().is_empty() {
        head_parts.push(format!("[ДОЛГОВРЕМЕННАЯ ПАМЯТЬ О ПОЛЬЗОВАТЕЛЕ]\n{}", user_memory.trim()));
    }

    if is_first_turn {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_preset_only_on_first_turn() {
        let presets = default_presets();
        let mut chat = create_chat_thread("acc-1", Some("coder".to_string()), false, false);
        let first = compose_outgoing_prompt(&mut chat, &presets, &[], "", "привет", false);
        assert!(first.contains("[Инструкция]"));
        assert!(first.contains("привет"));

        chat.deepseek_session_id = Some("ds-123".to_string());
        let second = compose_outgoing_prompt(&mut chat, &presets, &[], "", "дальше", false);
        assert_eq!(second, "дальше");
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
