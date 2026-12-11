mod accounts;
mod agent;
mod browser_session;
mod browsers;
mod cdp;
mod chats;
mod dsml;
mod page_scripts;

use accounts::AccountInfo;
use agent::ToolExecutionResult;
use browser_session::{BrowserManager, BrowserStatusPayload, SendResult};
use browsers::InstalledBrowser;
use chats::{
    compose_outgoing_prompt, create_chat_thread, export_chat_markdown, load_data, save_data,
    title_from_prompt, touch_message, AgentSkill, ChatThread, ClientData, PromptPreset,
};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::Mutex;

pub struct AppState {
    data: Mutex<ClientData>,
    browser: Arc<BrowserManager>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BootstrapPayload {
    accounts: Vec<AccountInfo>,
    data: ClientData,
    browser_status: Option<BrowserStatusPayload>,
}

#[tauri::command]
async fn app_bootstrap(state: State<'_, AppState>) -> Result<BootstrapPayload, String> {
    let accounts = accounts::list_accounts()?;
    let mut data = state.data.lock().await;
    if data.active_account_id.is_none() {
        data.active_account_id = accounts.first().map(|a| a.id.clone());
        let _ = save_data(&data);
    }
    let active_id = data.active_account_id.clone();
    let data_clone = data.clone();
    drop(data);

    let browser_status = if let Some(id) = active_id {
        Some(state.browser.status(&id).await)
    } else {
        None
    };

    Ok(BootstrapPayload {
        accounts,
        data: data_clone,
        browser_status,
    })
}

#[tauri::command]
async fn list_installed_browsers() -> Result<Vec<InstalledBrowser>, String> {
    tokio::task::spawn_blocking(browsers::get_installed_browsers)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn create_empty_account(
    state: State<'_, AppState>,
    label: String,
    browser: String,
) -> Result<AccountInfo, String> {
    let acc = accounts::create_account(&label, "", &browser, "")?;
    let mut data = state.data.lock().await;
    if data.active_account_id.is_none() {
        data.active_account_id = Some(acc.id.clone());
        let _ = save_data(&data);
    }
    Ok(acc)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportAccountResult {
    account: AccountInfo,
    warnings: Vec<String>,
}

#[tauri::command]
async fn import_browser_account(
    state: State<'_, AppState>,
    browser_name: String,
    profile_dir: String,
    label: String,
    email: String,
) -> Result<ImportAccountResult, String> {
    let installed = browsers::resolve_browser(&browser_name)
        .ok_or_else(|| format!("Браузер {browser_name} не найден."))?;
    let acc = accounts::create_account(
        if label.trim().is_empty() {
            &installed.label
        } else {
            &label
        },
        &email,
        &installed.name,
        &profile_dir,
    )?;

    let target_profile = accounts::profile_dir(&acc.id);
    let src_data = std::path::PathBuf::from(&installed.user_data_dir);
    let warnings = browsers::copy_profile_data_into(&target_profile, &src_data, &profile_dir)?;

    let updated = accounts::read_account(&acc.id).unwrap_or(acc);
    let mut data = state.data.lock().await;
    data.active_account_id = Some(updated.id.clone());
    let _ = save_data(&data);

    Ok(ImportAccountResult {
        account: updated,
        warnings,
    })
}

#[tauri::command]
async fn login_account(state: State<'_, AppState>, account_id: String) -> Result<AccountInfo, String> {
    state.browser.login_account(&account_id).await?;
    accounts::read_account(&account_id)
        .ok_or_else(|| format!("Аккаунт {account_id} не найден после входа."))
}

#[tauri::command]
async fn remove_account(state: State<'_, AppState>, account_id: String) -> Result<(), String> {
    state.browser.close_session(&account_id).await;
    accounts::remove_account(&account_id)?;
    let mut data = state.data.lock().await;
    if data.active_account_id.as_deref() == Some(account_id.as_str()) {
        let rest = accounts::list_accounts().unwrap_or_default();
        data.active_account_id = rest.first().map(|a| a.id.clone());
        let _ = save_data(&data);
    }
    Ok(())
}

#[tauri::command]
async fn set_active_account(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<BrowserStatusPayload, String> {
    {
        let mut data = state.data.lock().await;
        data.active_account_id = Some(account_id.clone());
        save_data(&data)?;
    }
    Ok(state.browser.status(&account_id).await)
}

#[tauri::command]
async fn browser_open(
    state: State<'_, AppState>,
    account_id: String,
    windowed: bool,
) -> Result<BrowserStatusPayload, String> {
    state.browser.open_session(&account_id, windowed).await?;
    Ok(state.browser.status(&account_id).await)
}

#[tauri::command]
async fn browser_warmup(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> Result<BrowserStatusPayload, String> {
    let acc = accounts::read_account(&account_id);
    if !acc.map(|a| a.has_profile).unwrap_or(false) {
        return Ok(state.browser.status(&account_id).await);
    }
    state.browser.open_session(&account_id, false).await?;
    let st = state.browser.status(&account_id).await;
    let _ = app.emit("browser:status", st.clone());
    Ok(st)
}

#[tauri::command]
async fn browser_stop(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<BrowserStatusPayload, String> {
    state.browser.close_session(&account_id).await;
    Ok(state.browser.status(&account_id).await)
}

#[tauri::command]
async fn browser_status(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<BrowserStatusPayload, String> {
    Ok(state.browser.status(&account_id).await)
}

#[tauri::command]
async fn captcha_view_start(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> Result<(), String> {
    state.browser.start_captcha_view(app, &account_id).await
}

#[tauri::command]
async fn captcha_view_stop(state: State<'_, AppState>, account_id: String) -> Result<(), String> {
    state.browser.stop_captcha_view(&account_id).await;
    Ok(())
}

#[tauri::command]
async fn captcha_input(
    state: State<'_, AppState>,
    account_id: String,
    event: Value,
) -> Result<(), String> {
    state.browser.captcha_input(&account_id, event).await
}

#[tauri::command]
async fn captcha_status(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<Value, String> {
    state.browser.captcha_status(&account_id).await
}

#[tauri::command]
async fn set_idle_sleep(state: State<'_, AppState>, minutes: u64) -> Result<(), String> {
    state.browser.set_idle_minutes(minutes);
    let mut data = state.data.lock().await;
    data.idle_sleep_minutes = minutes;
    save_data(&data)
}

#[tauri::command]
async fn create_chat(
    state: State<'_, AppState>,
    account_id: String,
    preset_id: Option<String>,
    thinking: bool,
    search: bool,
) -> Result<ChatThread, String> {
    let chat = create_chat_thread(&account_id, preset_id, thinking, search);
    let mut data = state.data.lock().await;
    data.active_chat_id = Some(chat.id.clone());
    data.chats.insert(0, chat.clone());
    save_data(&data)?;
    Ok(chat)
}

#[tauri::command]
async fn select_chat(state: State<'_, AppState>, chat_id: String) -> Result<(), String> {
    let mut data = state.data.lock().await;
    data.active_chat_id = Some(chat_id);
    save_data(&data)
}

#[tauri::command]
async fn update_chat_meta(
    state: State<'_, AppState>,
    chat_id: String,
    title: Option<String>,
    preset_id: Option<String>,
    clear_preset: Option<bool>,
    thinking_enabled: Option<bool>,
    search_enabled: Option<bool>,
    agent_enabled: Option<bool>,
    agent_auto_approve: Option<bool>,
    workspace_dir: Option<String>,
) -> Result<ChatThread, String> {
    let mut data = state.data.lock().await;
    let chat = data
        .chats
        .iter_mut()
        .find(|c| c.id == chat_id)
        .ok_or_else(|| "Чат не найден.".to_string())?;
    if let Some(t) = title {
        let trimmed = t.trim();
        if !trimmed.is_empty() {
            chat.title = trimmed.to_string();
        }
    }
    if clear_preset.unwrap_or(false) {
        chat.preset_id = None;
    } else if let Some(pid) = preset_id {
        chat.preset_id = if pid.is_empty() { None } else { Some(pid) };
    }
    if let Some(th) = thinking_enabled {
        chat.thinking_enabled = th;
    }
    if let Some(se) = search_enabled {
        chat.search_enabled = se;
    }
    if let Some(ae) = agent_enabled {
        chat.agent_enabled = ae;
    }
    if let Some(aa) = agent_auto_approve {
        chat.agent_auto_approve = aa;
    }
    if let Some(ws) = workspace_dir {
        let trimmed = ws.trim();
        chat.workspace_dir = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        chat.agent_directive_sent = false;
    }
    chat.updated_at = accounts::now_iso();
    let updated = chat.clone();
    save_data(&data)?;
    Ok(updated)
}

#[tauri::command]
async fn pick_workspace_folder(app: AppHandle) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || {
        Ok(app
            .dialog()
            .file()
            .set_title("Выберите рабочую папку проекта")
            .blocking_pick_folder()
            .map(|p| p.to_string()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExecuteToolResponse {
    #[serde(flatten)]
    result: ToolExecutionResult,
    user_memory: String,
    skills: Vec<AgentSkill>,
}

fn today_ymd() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Howard Hinnant civil_from_days
    let z = (secs / 86_400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = y + if m <= 2 { 1 } else { 0 };
    format!("{yr:04}-{m:02}-{d:02}")
}

/// Инструменты, которые субагент имеет право вызывать.
const SUBAGENT_TOOLS: &[&str] = &[
    "read", "read_file", "view_file", "write", "write_file", "create_file", "edit", "edit_file",
    "shell", "bash", "sh", "powershell", "cmd", "exec", "terminal", "memory", "remember", "recall",
];

fn subagent_tool_allowed(name: &str) -> bool {
    let lowered = name.trim().to_ascii_lowercase();
    SUBAGENT_TOOLS.contains(&lowered.as_str())
}

/// Ищет все вызовы инструментов в fenced-блоках ```json:tool или ```json.
fn extract_markdown_tool_calls(raw: &str) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    while let Some(rel) = raw[start..].find("```json") {
        let block_start = start + rel;
        let after_lang = &raw[block_start + 7..];
        let Some(nl) = after_lang.find('\n') else {
            break;
        };
        let header = after_lang[..nl].trim().to_ascii_lowercase();
        let body_start = block_start + 7 + nl + 1;
        let Some(end_rel) = raw[body_start..].find("```") else {
            break;
        };
        let body = raw[body_start..body_start + end_rel].trim();
        start = body_start + end_rel + 3;
        if header.is_empty() || header == ":tool" || header == "tool" {
            if let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(body) {
                if let Some(tool_name) = map.get("tool").and_then(|v| v.as_str()).map(|s| s.trim().to_string()) {
                    if subagent_tool_allowed(&tool_name) {
                        let nested = map
                            .remove("args")
                            .and_then(|v| v.as_object().cloned())
                            .unwrap_or_default();
                        map.remove("tool");
                        for (k, v) in nested {
                            map.insert(k, v);
                        }
                        out.push((tool_name, Value::Object(map)));
                    }
                }
            }
        }
    }
    out
}

/// Все вызовы инструментов из ответа модели.
///
/// Поддерживаются и DSML-разметка DeepSeek, и fenced-блоки ```json:tool.
fn extract_subagent_tool_calls(raw: &str) -> Vec<(String, Value)> {
    let dsml_calls = dsml::parse_calls(raw);
    if !dsml_calls.is_empty() {
        return dsml_calls
            .into_iter()
            .filter(|call| subagent_tool_allowed(&call.tool))
            .map(|call| (call.tool, call.args))
            .collect();
    }

    extract_markdown_tool_calls(raw)
}

async fn run_single_subagent(
    app: &AppHandle,
    state: &AppState,
    parent_chat_id: &str,
    title: String,
    prompt: String,
) -> (String, Result<String, String>) {
    let (account_id, workspace, thinking, search, auto_approve, sub_chat) = {
        let mut data = state.data.lock().await;
        let Some(parent) = data.chats.iter().find(|c| c.id == parent_chat_id).cloned() else {
            return (title, Err("Родительский чат не найден.".to_string()));
        };
        let mut sub = create_chat_thread(
            &parent.account_id,
            None,
            parent.thinking_enabled,
            parent.search_enabled,
        );
        sub.id = chats::new_id("sub");
        sub.title = format!("Субагент: {title}");
        sub.agent_enabled = true;
        sub.agent_auto_approve = parent.agent_auto_approve;
        sub.workspace_dir = parent.workspace_dir.clone();
        sub.parent_chat_id = Some(parent_chat_id.to_string());
        sub.messages.push(touch_message("user", &prompt, "", false));

        if let Some(pos) = data.chats.iter().position(|c| c.id == parent_chat_id) {
            data.chats.insert(pos + 1, sub.clone());
        } else {
            data.chats.insert(0, sub.clone());
        }
        let _ = save_data(&data);
        (
            parent.account_id,
            parent.workspace_dir,
            parent.thinking_enabled,
            parent.search_enabled,
            parent.agent_auto_approve,
            sub,
        )
    };

    let _ = app.emit("chat:created", &sub_chat);

    let (sess, target_id, tab_session_id) = match state.browser.open_fresh_tab(&account_id).await {
        Ok(triple) => triple,
        Err(e) => return (title, Err(e)),
    };

    let mut ds_session: Option<String> = None;
    let mut final_answer = String::new();
    let mut run_error: Option<String> = None;

    for step in 0..5 {
        let outgoing = {
            let mut data = state.data.lock().await;
            let presets = data.presets.clone();
            let skills = data.skills.clone();
            let memory = data.user_memory.clone();
            let Some(chat) = data.chats.iter_mut().find(|c| c.id == sub_chat.id) else {
                break;
            };
            if step == 0 {
                let directive_prompt = format!(
                    "[РОЛЬ: ПАРАЛЛЕЛЬНЫЙ СУБАГЕНТ]\n\
Ты работаешь параллельно в отдельной ветке по поручению основного агента.\n\
Выполни задачу самостоятельно (до 5 шагов), НЕ вызывай инструмент subagent, и когда будешь готов — дай чёткий итоговый ответ по фактам.\n\n\
Задание: {prompt}"
                );
                compose_outgoing_prompt(chat, &presets, &skills, &memory, &directive_prompt, false)
            } else {
                chat.messages
                    .last()
                    .map(|m| m.content.clone())
                    .unwrap_or_default()
            }
        };

        let send_res = state
            .browser
            .send_prompt_on_tab(
                &sess,
                &tab_session_id,
                &sub_chat.id,
                ds_session.as_deref(),
                &outgoing,
                thinking,
                search,
                app,
            )
            .await;

        let outcome = match send_res {
            Ok(r) => r,
            Err(e) => {
                run_error = Some(e);
                break;
            }
        };

        if let Some(sid) = &outcome.deepseek_session_id {
            ds_session = Some(sid.clone());
        }
        if !outcome.ok {
            run_error = outcome.error.or_else(|| Some("Субагент вернул ошибку.".to_string()));
            break;
        }

        final_answer = outcome.answer.clone();
        let assistant_msg = touch_message("assistant", &outcome.answer, &outcome.thinking, false);
        let assistant_msg_id = assistant_msg.id.clone();

        {
            let mut data = state.data.lock().await;
            if let Some(chat) = data.chats.iter_mut().find(|c| c.id == sub_chat.id) {
                if chat.deepseek_session_id.is_none() {
                    chat.deepseek_session_id = ds_session.clone();
                }
                chat.messages.push(assistant_msg);
                chat.updated_at = accounts::now_iso();
                let snap = chat.clone();
                let _ = save_data(&data);
                let _ = app.emit("chat:updated", snap);
            }
        }

        let sub_calls = extract_subagent_tool_calls(&outcome.answer);
        if sub_calls.is_empty() {
            // Финальный ответ субагента уходит родителю — сырая DSML-разметка в нём не нужна.
            final_answer = dsml::strip_markup(&outcome.answer);
            break;
        };

        let mut tool_replies = Vec::new();
        for (sub_tool, sub_args) in sub_calls {
            let sub_tool_lc = sub_tool.to_lowercase();
            let is_mut = matches!(
                sub_tool_lc.as_str(),
                "write" | "write_file" | "create_file" | "edit" | "edit_file" | "shell" | "bash" | "sh" | "powershell" | "cmd" | "exec" | "terminal"
            );
            let output_limit = state.data.lock().await.agent_output_limit;
            let tool_res = if is_mut && !auto_approve {
                ToolExecutionResult {
                    ok: false,
                    tool: sub_tool.clone(),
                    kind: "default".to_string(),
                    title: "Заблокировано в субагенте".to_string(),
                    summary: "Включите «Авто», чтобы субагент мог менять файлы или запускать shell".to_string(),
                    detail: "Режим «Авто» выключен".to_string(),
                    output_for_model: "Действие отклонено: в основном чате выключен режим Авто, субагент может выполнять только безопасные инструменты чтения и поиска.".to_string(),
                    adds: None,
                    dels: None,
                    range: None,
                }
            } else {
                agent::execute_tool_with_limit(workspace.as_deref(), &sub_tool, &sub_args, output_limit).await
            };

            tool_replies.push(tool_res.output_for_model.clone());

            {
                let mut data = state.data.lock().await;
                if let Some(chat) = data.chats.iter_mut().find(|c| c.id == sub_chat.id) {
                    if let Some(msg) = chat.messages.iter_mut().find(|m| m.id == assistant_msg_id) {
                        msg.tool_events.push(tool_res);
                    }
                    let snap = chat.clone();
                    let _ = save_data(&data);
                    let _ = app.emit("chat:updated", snap);
                }
            }
        }

        let next_step = step + 2;
        let step_tag = if step + 1 >= 4 {
            format!("[шаг {next_step}/5 — последний шаг, дай итоговый ответ без вызова инструментов]")
        } else {
            format!("[шаг {next_step}/5]")
        };
        let tool_reply = format!("{step_tag}\n[TOOL OUTPUT]\n{}", tool_replies.join("\n\n"));
        {
            let mut data = state.data.lock().await;
            if let Some(chat) = data.chats.iter_mut().find(|c| c.id == sub_chat.id) {
                chat.messages.push(touch_message("user", &tool_reply, "", true));
                let snap = chat.clone();
                let _ = save_data(&data);
                let _ = app.emit("chat:updated", snap);
            }
        }
    }

    state.browser.close_tab(&sess, &target_id).await;

    if let Some(err) = run_error {
        (title, Err(err))
    } else if final_answer.trim().is_empty() {
        (title, Err("Субагент завершился с пустым ответом.".to_string()))
    } else {
        (title, Ok(final_answer))
    }
}

#[tauri::command]
async fn execute_agent_tool(
    app: AppHandle,
    state: State<'_, AppState>,
    chat_id: String,
    message_id: Option<String>,
    tool: String,
    args: Value,
) -> Result<ExecuteToolResponse, String> {
    let tool_lc = tool.trim().to_lowercase();
    let (workspace, output_limit) = {
        let data = state.data.lock().await;
        let ws = data
            .chats
            .iter()
            .find(|c| c.id == chat_id)
            .and_then(|c| c.workspace_dir.clone());
        (ws, data.agent_output_limit)
    };

    let result = match tool_lc.as_str() {
        "memory" | "remember" | "recall" => {
            let mut data = state.data.lock().await;
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or(if tool_lc == "recall" { "read" } else { "save" })
                .to_lowercase();
            let fact = args
                .get("fact")
                .or_else(|| args.get("content"))
                .or_else(|| args.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();

            if action == "read" {
                let mem = data.user_memory.trim().to_string();
                ToolExecutionResult {
                    ok: true,
                    tool: "memory".to_string(),
                    kind: "read".to_string(),
                    title: "Чтение памяти".to_string(),
                    summary: if mem.is_empty() {
                        "Память пуста".to_string()
                    } else {
                        format!("{} симв.", mem.chars().count())
                    },
                    detail: mem.clone(),
                    output_for_model: if mem.is_empty() {
                        "Долговременная память о пользователе пока пуста.".to_string()
                    } else {
                        format!("Долговременная память о пользователе:\n{mem}")
                    },
                    adds: None,
                    dels: None,
                    range: None,
                }
            } else if action == "clear" {
                data.user_memory.clear();
                for c in &mut data.chats {
                    if c.id != chat_id {
                        c.agent_directive_sent = false;
                    }
                }
                let _ = save_data(&data);
                ToolExecutionResult {
                    ok: true,
                    tool: "memory".to_string(),
                    kind: "file".to_string(),
                    title: "Память очищена".to_string(),
                    summary: "Удалены все записи".to_string(),
                    detail: String::new(),
                    output_for_model: "Память о пользователе очищена.".to_string(),
                    adds: None,
                    dels: None,
                    range: None,
                }
            } else if action == "delete" || action == "remove" {
                let q = fact.to_lowercase();
                let before_lines = data.user_memory.lines().count();
                let kept: Vec<&str> = data
                    .user_memory
                    .lines()
                    .filter(|l| q.is_empty() || !l.to_lowercase().contains(&q))
                    .collect();
                let removed = before_lines.saturating_sub(kept.len());
                data.user_memory = kept.join("\n");
                for c in &mut data.chats {
                    if c.id != chat_id {
                        c.agent_directive_sent = false;
                    }
                }
                let _ = save_data(&data);
                ToolExecutionResult {
                    ok: true,
                    tool: "memory".to_string(),
                    kind: "file".to_string(),
                    title: "Удалено из памяти".to_string(),
                    summary: fact.clone(),
                    detail: format!("Удалено строк: {removed}"),
                    output_for_model: format!("Удалено записей по '{fact}': {removed}."),
                    adds: None,
                    dels: Some(removed),
                    range: None,
                }
            } else if fact.is_empty() {
                ToolExecutionResult {
                    ok: false,
                    tool: "memory".to_string(),
                    kind: "default".to_string(),
                    title: "Ошибка памяти".to_string(),
                    summary: "Параметр fact пуст".to_string(),
                    detail: "Параметр fact пуст".to_string(),
                    output_for_model: "Ошибка: для memory(save) нужен непустой параметр fact.".to_string(),
                    adds: None,
                    dels: None,
                    range: None,
                }
            } else {
                if !data.user_memory.contains(&fact) {
                    let entry = format!("- [{}] {}", today_ymd(), fact);
                    if data.user_memory.trim().is_empty() {
                        data.user_memory = entry;
                    } else {
                        data.user_memory = format!("{}\n{}", data.user_memory.trim_end(), entry);
                    }
                    for c in &mut data.chats {
                        if c.id != chat_id {
                            c.agent_directive_sent = false;
                        }
                    }
                    let _ = save_data(&data);
                }
                ToolExecutionResult {
                    ok: true,
                    tool: "memory".to_string(),
                    kind: "file".to_string(),
                    title: "Запомнено о вас".to_string(),
                    summary: fact.clone(),
                    detail: format!("+ {fact}"),
                    output_for_model: format!("Факт сохранён в долговременную память:\n\"{fact}\""),
                    adds: Some(1),
                    dels: Some(0),
                    range: None,
                }
            }
        }
        "install_skill" | "add_skill" => {
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Новый скилл")
                .trim()
                .to_string();
            let desc = args
                .get("desc")
                .or_else(|| args.get("description"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let prompt = args
                .get("prompt")
                .or_else(|| args.get("instructions"))
                .or_else(|| args.get("content"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if prompt.is_empty() {
                ToolExecutionResult {
                    ok: false,
                    tool: "install_skill".to_string(),
                    kind: "file".to_string(),
                    title: "Ошибка установки скилла".to_string(),
                    summary: "Пустая инструкция prompt".to_string(),
                    detail: "Параметр prompt обязателен.".to_string(),
                    output_for_model: "Ошибка: передайте непустой prompt для install_skill.".to_string(),
                    adds: None,
                    dels: None,
                    range: None,
                }
            } else {
                let mut data = state.data.lock().await;
                let existing = data
                    .skills
                    .iter_mut()
                    .find(|s| s.name.trim().eq_ignore_ascii_case(&name));
                if let Some(sk) = existing {
                    sk.desc = desc.clone();
                    sk.prompt = prompt.clone();
                    sk.enabled = true;
                } else {
                    data.skills.push(AgentSkill {
                        id: chats::new_id("skill"),
                        name: name.clone(),
                        desc: desc.clone(),
                        prompt: prompt.clone(),
                        enabled: true,
                    });
                }
                for c in &mut data.chats {
                    if c.id != chat_id {
                        c.agent_directive_sent = false;
                    }
                }
                let _ = save_data(&data);
                ToolExecutionResult {
                    ok: true,
                    tool: "install_skill".to_string(),
                    kind: "file".to_string(),
                    title: format!("Установлен скилл: {name}"),
                    summary: if desc.is_empty() { "Добавлен в реестр".to_string() } else { desc },
                    detail: prompt,
                    output_for_model: format!("Скилл '{name}' установлен и активирован для следующих чатов."),
                    adds: Some(1),
                    dels: Some(0),
                    range: None,
                }
            }
        }
        "question" | "ask" => {
            let question = args
                .get("question")
                .and_then(|v| v.as_str())
                .unwrap_or("Уточнение")
                .trim()
                .to_string();
            let answer = args
                .get("answer")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            ToolExecutionResult {
                ok: true,
                tool: "question".to_string(),
                kind: "default".to_string(),
                title: question,
                summary: if answer.is_empty() { "Без ответа".to_string() } else { answer.clone() },
                detail: answer.clone(),
                output_for_model: if answer.is_empty() {
                    "Пользователь пропустил вопрос.".to_string()
                } else {
                    format!("Ответ пользователя: {answer}")
                },
                adds: None,
                dels: None,
                range: None,
            }
        }
        "subagent" | "spawn_subagent" | "delegate" => {
            let mut tasks: Vec<(String, String)> = Vec::new();
            if let Some(arr) = args.get("tasks").and_then(|v| v.as_array()) {
                for (i, item) in arr.iter().take(4).enumerate() {
                    let p = item
                        .get("prompt")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !p.is_empty() {
                        let t = item
                            .get("title")
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| format!("Задача {}", i + 1));
                        tasks.push((t, p));
                    }
                }
            }
            if tasks.is_empty() {
                let p = args
                    .get("prompt")
                    .or_else(|| args.get("task"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let t = args
                    .get("title")
                    .or_else(|| args.get("name"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Параллельная задача".to_string());
                if !p.is_empty() {
                    tasks.push((t, p));
                }
            }

            if tasks.is_empty() {
                ToolExecutionResult {
                    ok: false,
                    tool: "subagent".to_string(),
                    kind: "default".to_string(),
                    title: "Ошибка субагента".to_string(),
                    summary: "Пустое задание prompt".to_string(),
                    detail: "Передайте параметр prompt или массив tasks.".to_string(),
                    output_for_model: "Ошибка: параметр prompt для subagent не может быть пустым.".to_string(),
                    adds: None,
                    dels: None,
                    range: None,
                }
            } else {
                let futs = tasks
                    .into_iter()
                    .map(|(t, p)| run_single_subagent(&app, &state, &chat_id, t, p));
                let results = futures_util::future::join_all(futs).await;

                let all_ok = results.iter().all(|(_, r)| r.is_ok());
                let mut detail_parts = Vec::new();
                let mut model_parts = Vec::new();
                for (t, res) in &results {
                    match res {
                        Ok(ans) => {
                            detail_parts.push(format!("### {t}\n{ans}"));
                            model_parts.push(format!("[ОТВЕТ СУБАГЕНТА '{t}']:\n{ans}"));
                        }
                        Err(err) => {
                            detail_parts.push(format!("### {t}\nОшибка: {err}"));
                            model_parts.push(format!("[ОШИБКА СУБАГЕНТА '{t}']:\n{err}"));
                        }
                    }
                }
                let joined_detail = detail_parts.join("\n\n");
                let joined_model = model_parts.join("\n\n");
                let label = if results.len() == 1 {
                    format!("Субагент: {}", results[0].0)
                } else {
                    format!("Субагенты ({})", results.len())
                };
                let summary_preview: String = joined_detail
                    .lines()
                    .find(|l| !l.trim().is_empty() && !l.starts_with('#'))
                    .unwrap_or("Готово")
                    .chars()
                    .take(90)
                    .collect();

                ToolExecutionResult {
                    ok: all_ok,
                    tool: "subagent".to_string(),
                    kind: "default".to_string(),
                    title: label,
                    summary: summary_preview,
                    detail: joined_detail,
                    output_for_model: joined_model,
                    adds: None,
                    dels: None,
                    range: None,
                }
            }
        }
        _ => agent::execute_tool_with_limit(workspace.as_deref(), &tool, &args, output_limit).await,
    };

    let mut data = state.data.lock().await;
    if let Some(chat) = data.chats.iter_mut().find(|c| c.id == chat_id) {
        let target_msg = if let Some(mid) = message_id.as_deref() {
            chat.messages.iter_mut().find(|m| m.id == mid)
        } else {
            chat.messages.iter_mut().rev().find(|m| m.role == "assistant")
        };
        if let Some(msg) = target_msg {
            msg.tool_events.push(result.clone());
            let _ = save_data(&data);
        }
    }
    Ok(ExecuteToolResponse {
        result,
        user_memory: data.user_memory.clone(),
        skills: data.skills.clone(),
    })
}

#[tauri::command]
async fn delete_chat(state: State<'_, AppState>, chat_id: String) -> Result<Option<String>, String> {
    let mut data = state.data.lock().await;
    data.chats.retain(|c| c.id != chat_id);
    if data.active_chat_id.as_deref() == Some(chat_id.as_str()) {
        data.active_chat_id = data.chats.first().map(|c| c.id.clone());
    }
    let next_active = data.active_chat_id.clone();
    save_data(&data)?;
    Ok(next_active)
}

#[tauri::command]
async fn save_preset(state: State<'_, AppState>, preset: PromptPreset) -> Result<Vec<PromptPreset>, String> {
    let mut data = state.data.lock().await;
    if let Some(existing) = data.presets.iter_mut().find(|p| p.id == preset.id) {
        existing.name = preset.name;
        existing.system_prompt = preset.system_prompt;
    } else {
        let id = if preset.id.trim().is_empty() {
            chats::new_id("preset")
        } else {
            preset.id
        };
        data.presets.push(PromptPreset {
            id,
            name: preset.name,
            system_prompt: preset.system_prompt,
        });
    }
    let out = data.presets.clone();
    save_data(&data)?;
    Ok(out)
}

#[tauri::command]
async fn delete_preset(state: State<'_, AppState>, preset_id: String) -> Result<Vec<PromptPreset>, String> {
    let mut data = state.data.lock().await;
    data.presets.retain(|p| p.id != preset_id);
    for chat in &mut data.chats {
        if chat.preset_id.as_deref() == Some(preset_id.as_str()) {
            chat.preset_id = None;
        }
    }
    let out = data.presets.clone();
    save_data(&data)?;
    Ok(out)
}

#[tauri::command]
async fn save_user_memory(state: State<'_, AppState>, memory: String) -> Result<String, String> {
    let mut data = state.data.lock().await;
    data.user_memory = memory.trim().to_string();
    for c in &mut data.chats {
        c.agent_directive_sent = false;
    }
    let out = data.user_memory.clone();
    save_data(&data)?;
    Ok(out)
}

#[tauri::command]
async fn save_agent_skill(state: State<'_, AppState>, skill: AgentSkill) -> Result<Vec<AgentSkill>, String> {
    let mut data = state.data.lock().await;
    let name = skill.name.trim().to_string();
    let desc = skill.desc.trim().to_string();
    let prompt = skill.prompt.trim().to_string();
    if name.is_empty() || prompt.is_empty() {
        return Err("Название и инструкция скилла не могут быть пустыми.".to_string());
    }
    if let Some(existing) = data.skills.iter_mut().find(|s| s.id == skill.id && !skill.id.trim().is_empty()) {
        existing.name = name;
        existing.desc = desc;
        existing.prompt = prompt;
        existing.enabled = skill.enabled;
    } else {
        data.skills.push(AgentSkill {
            id: chats::new_id("skill"),
            name,
            desc,
            prompt,
            enabled: skill.enabled,
        });
    }
    for c in &mut data.chats {
        c.agent_directive_sent = false;
    }
    let out = data.skills.clone();
    save_data(&data)?;
    Ok(out)
}

#[tauri::command]
async fn toggle_agent_skill(
    state: State<'_, AppState>,
    skill_id: String,
    enabled: bool,
) -> Result<Vec<AgentSkill>, String> {
    let mut data = state.data.lock().await;
    if let Some(sk) = data.skills.iter_mut().find(|s| s.id == skill_id) {
        sk.enabled = enabled;
    }
    for c in &mut data.chats {
        c.agent_directive_sent = false;
    }
    let out = data.skills.clone();
    save_data(&data)?;
    Ok(out)
}

#[tauri::command]
async fn delete_agent_skill(state: State<'_, AppState>, skill_id: String) -> Result<Vec<AgentSkill>, String> {
    let mut data = state.data.lock().await;
    data.skills.retain(|s| s.id != skill_id);
    for c in &mut data.chats {
        c.agent_directive_sent = false;
    }
    let out = data.skills.clone();
    save_data(&data)?;
    Ok(out)
}

#[tauri::command]
async fn set_agent_output_limit(state: State<'_, AppState>, limit: usize) -> Result<usize, String> {
    let clamped = limit.clamp(2_000, 50_000);
    let mut data = state.data.lock().await;
    data.agent_output_limit = clamped;
    save_data(&data)?;
    Ok(clamped)
}

#[tauri::command]
async fn export_chat(state: State<'_, AppState>, chat_id: String) -> Result<String, String> {
    let data = state.data.lock().await;
    let chat = data
        .chats
        .iter()
        .find(|c| c.id == chat_id)
        .ok_or_else(|| "Чат не найден.".to_string())?;
    Ok(export_chat_markdown(chat))
}

#[tauri::command]
async fn stop_generation(state: State<'_, AppState>, account_id: String) -> Result<(), String> {
    state.browser.cancel_active(&account_id).await;
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChatTitleEvent {
    chat_id: String,
    title: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SendTurnResponse {
    chat: ChatThread,
    result: SendResult,
}

#[tauri::command]
async fn send_message(
    app: AppHandle,
    state: State<'_, AppState>,
    chat_id: String,
    text: String,
    hidden: Option<bool>,
) -> Result<SendTurnResponse, String> {
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return Err("Сообщение не может быть пустым.".to_string());
    }
    let is_hidden = hidden.unwrap_or(false);

    let (account_id, target_ds_session, outgoing_prompt, thinking, search, is_first_turn) = {
        let mut data = state.data.lock().await;
        let presets = data.presets.clone();
        let skills = data.skills.clone();
        let user_memory = data.user_memory.clone();
        let idx = data
            .chats
            .iter()
            .position(|c| c.id == chat_id)
            .ok_or_else(|| "Чат не найден.".to_string())?;

        let is_first = data.chats[idx].messages.is_empty();
        let outgoing = compose_outgoing_prompt(&mut data.chats[idx], &presets, &skills, &user_memory, &trimmed, is_hidden);
        let chat = &mut data.chats[idx];
        if !is_hidden && chat.messages.is_empty() && chat.title == "Новый чат" {
            chat.title = title_from_prompt(&trimmed);
        }
        chat.messages.push(touch_message("user", &trimmed, "", is_hidden));
        chat.updated_at = accounts::now_iso();
        let params = (
            chat.account_id.clone(),
            chat.deepseek_session_id.clone(),
            outgoing,
            chat.thinking_enabled,
            chat.search_enabled,
            is_first,
        );
        save_data(&data)?;
        params
    };

    let send_outcome = state
        .browser
        .send_prompt(
            &account_id,
            &chat_id,
            target_ds_session.as_deref(),
            &outgoing_prompt,
            thinking,
            search,
            &app,
        )
        .await;

    let result = match send_outcome {
        Ok(r) => r,
        Err(err) => {
            let mut data = state.data.lock().await;
            if let Some(chat) = data.chats.iter_mut().find(|c| c.id == chat_id) {
                if chat.messages.last().map(|m| m.role == "user").unwrap_or(false) {
                    chat.messages.pop();
                    let _ = save_data(&data);
                }
            }
            return Err(err);
        }
    };

    let updated_chat = {
        let mut data = state.data.lock().await;
        let chat = data
            .chats
            .iter_mut()
            .find(|c| c.id == chat_id)
            .ok_or_else(|| "Чат удалён во время ответа.".to_string())?;
        if let Some(sid) = &result.deepseek_session_id {
            if !sid.is_empty() {
                chat.deepseek_session_id = Some(sid.clone());
            }
        }
        if result.ok {
            if let Some(ref gen_title) = result.generated_title {
                chat.title = gen_title.clone();
            }
            chat.messages
                .push(touch_message("assistant", &result.answer, &result.thinking, false));
        } else if chat.messages.last().map(|m| m.role == "user").unwrap_or(false) {
            chat.messages.pop();
        }
        chat.updated_at = accounts::now_iso();
        let cloned = chat.clone();
        save_data(&data)?;
        cloned
    };

    if result.ok && (is_first_turn || result.generated_title.is_none()) {
        let app_clone = app.clone();
        let cid = chat_id.clone();
        let aid = account_id.clone();
        tauri::async_runtime::spawn(async move {
            for _ in 0..5 {
                tokio::time::sleep(std::time::Duration::from_millis(900)).await;
                let st = app_clone.state::<AppState>();
                if let Some(title) = st.browser.read_chat_title(&aid).await {
                    let mut data = st.data.lock().await;
                    if let Some(chat) = data.chats.iter_mut().find(|c| c.id == cid) {
                        if chat.title != title {
                            chat.title = title.clone();
                            let _ = save_data(&data);
                            let _ = app_clone.emit("chat:title", ChatTitleEvent { chat_id: cid, title });
                        }
                    }
                    break;
                }
            }
        });
    }

    Ok(SendTurnResponse {
        chat: updated_chat,
        result,
    })
}

pub fn run() {
    let initial_data = load_data();
    let browser = Arc::new(BrowserManager::new(initial_data.idle_sleep_minutes));
    let app_state = AppState {
        data: Mutex::new(initial_data),
        browser: Arc::clone(&browser),
    };

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(app_state)
        .setup(|app| {
            let state = app.state::<AppState>();
            state.browser.start_idle_watcher(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_bootstrap,
            list_installed_browsers,
            create_empty_account,
            import_browser_account,
            login_account,
            remove_account,
            set_active_account,
            browser_open,
            browser_warmup,
            browser_stop,
            browser_status,
            captcha_view_start,
            captcha_view_stop,
            captcha_input,
            captcha_status,
            set_idle_sleep,
            create_chat,
            select_chat,
            update_chat_meta,
            delete_chat,
            pick_workspace_folder,
            execute_agent_tool,
            save_preset,
            delete_preset,
            save_user_memory,
            save_agent_skill,
            toggle_agent_skill,
            delete_agent_skill,
            set_agent_output_limit,
            export_chat,
            stop_generation,
            send_message,
        ])
        .build(tauri::generate_context!())
        .expect("failed to build tauri application");

    app.run(|app_handle, event| {
        if let RunEvent::ExitRequested { .. } | RunEvent::Exit = event {
            let state = app_handle.state::<AppState>();
            tauri::async_runtime::block_on(state.browser.close_all());
        }
    });
}
