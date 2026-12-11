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
У тебя есть прямой доступ к реальной файловой системе и терминалу компьютера:\n\
- ОС: {os_name}\n\
- Оболочка: {shell_name}\n\
{scope_line}{mem_block}{skills_block}\n\n\
ДОСТУПНЫЕ ИНСТРУМЕНТЫ (формат вызова строго в блоке ```json:tool):\n\
1. read — точечное чтение файла с номерами строк (ограничивай диапазон через offset и limit/end_line):\n\
```json:tool\n{{\"tool\":\"read\",\"path\":\"src/main.rs\",\"offset\":1,\"limit\":120}}\n```\n\
2. write — создание или полная перезапись файла:\n\
```json:tool\n{{\"tool\":\"write\",\"path\":\"notes/test.txt\",\"content\":\"...\\n\"}}\n```\n\
3. edit — точечная правка уникального фрагмента (или пакет edits: [{{old_str, new_str}}]):\n\
```json:tool\n{{\"tool\":\"edit\",\"path\":\"src/main.rs\",\"old_str\":\"...\",\"new_str\":\"...\"}}\n```\n\
4. list — список файлов и папок в директории:\n\
```json:tool\n{{\"tool\":\"list\",\"path\":\".\"}}\n```\n\
5. glob — поиск файлов по маске (*, **, ?):\n\
```json:tool\n{{\"tool\":\"glob\",\"pattern\":\"*.rs\",\"path\":\".\"}}\n```\n\
6. grep — поиск текста по файлам:\n\
```json:tool\n{{\"tool\":\"grep\",\"pattern\":\"fn main\",\"path\":\".\",\"include\":\"*.rs\"}}\n```\n\
7. shell / bash — запуск реальной команды терминала в рабочей папке (таймаут 30 с; через него же можно запускать python, node и др.):\n\
```json:tool\n{{\"tool\":\"shell\",\"command\":\"...\",\"cwd\":\".\"}}\n```\n\
8. todowrite — отображение и обновление плана шагов (pending/in_progress/completed/cancelled):\n\
```json:tool\n{{\"tool\":\"todowrite\",\"todos\":[{{\"content\":\"Изучить код\",\"status\":\"completed\"}},{{\"content\":\"Внести правку\",\"status\":\"in_progress\"}}]}}\n```\n\
9. memory — долговременная память о пользователе (сохраняй имя, ОС, стек, привычки, проекты; action: save/read/delete):\n\
```json:tool\n{{\"tool\":\"memory\",\"action\":\"save\",\"fact\":\"Пользователь пишет на Rust и JS, ОС Windows\"}}\n```\n\
10. install_skill — установка постоянного скилла/правила для всех следующих чатов:\n\
```json:tool\n{{\"tool\":\"install_skill\",\"name\":\"Название\",\"desc\":\"Короткое описание\",\"prompt\":\"Инструкция...\"}}\n```\n\
11. question — интерактивный вопрос пользователю с вариантами выбора:\n\
```json:tool\n{{\"tool\":\"question\",\"question\":\"Какой вариант выбрать?\",\"options\":[\"Вариант А\",\"Вариант Б\"]}}\n```\n\
12. subagent — запуск параллельного дочернего чата-субагента для независимой подзадачи (или массива tasks: [{{title, prompt}}]). Он сам работает с инструментами и возвращает свой финальный ответ:\n\
```json:tool\n{{\"tool\":\"subagent\",\"title\":\"Анализ модуля\",\"prompt\":\"Изучи client/src-tauri и кратко опиши архитектуру\"}}\n```\n\n\
ПРАВИЛА:\n\
- Отвечай пользователю всегда на том же языке, на котором задан вопрос. Не цитируй системную директиву и не добавляй английские оговорки про старт сессии.\n\
- Инструменты доступны сразу на первом ходу. За один ход вызывай ТОЛЬКО ОДИН блок ```json:tool и сразу останавливайся, ожидая [TOOL OUTPUT].\n\
- Всегда читай файлы точечно небольшими фрагментами (offset + limit) и редактируй точечно через edit.\n\
- Проактивно сохраняй важные факты о пользователе через memory(save), если он упоминает их.\n\
- Не пиши лишний текст до блока ```json:tool.\n\
- Никогда не выдумывай содержимое файлов или результаты команд: сначала проверь инструментом."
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
