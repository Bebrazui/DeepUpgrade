use crate::accounts::{self, BrowserSessionState};
use crate::browsers;
use crate::cdp::{wait_for_debugger, CdpClient};
use crate::page_scripts::{
    self, ALERT_STATE, BINDING, CAPTCHA_STATE, CHAT_TITLE_EXPR, CHAT_URL, CLICK_SEND, CLICK_STOP,
    FIND_INPUT, FOCUS_AND_COUNT, LOGIN_STATE, PAGE_STATE, READ_INPUT,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserStatusPayload {
    pub account_id: String,
    pub running: bool,
    pub windowed: bool,
    pub port: Option<u16>,
    pub memory_mb: Option<f64>,
    pub process_count: usize,
    pub idle_seconds: u64,
}

/// Показывается, когда DeepSeek вместо чата открыл страницу входа:
/// сессия аккаунта истекла и требуется повторный вход.
const SESSION_EXPIRED_MSG: &str = "Сессия аккаунта истекла: DeepSeek открыл страницу входа вместо чата. \
Войдите заново — нажмите «Открыть окно» и пройдите вход, либо нажмите «Войти» в карточке аккаунта.";

/// Счётчики хода: расход токенов, заполненность контекста и время генерации.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageInfo {
    pub token_usage: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Доля занятого контекстного окна, 0..1.
    pub context_progress: f64,
    /// Длительность генерации в миллисекундах.
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamEventPayload {
    pub chat_id: String,
    pub kind: String,
    pub delta: String,
    pub stage: String,
    pub deepseek_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageInfo>,
}

/// Writes a compact send diagnostic next to the account data so failures such as
/// `CHALLENGE_REQUIRED` or an empty stream can be inspected after the fact.
fn write_send_log(chat_id: &str, summary: &str) {
    let dir = accounts::root_dir().join("logs");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    // Use sub-second precision so parallel sends cannot overwrite each other's
    // diagnostic file. Never persist raw SSE: it contains prompts, answers,
    // private reasoning and potentially session/challenge identifiers.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let out = format!("chat: {chat_id}\n{summary}\n");
    let _ = fs::write(dir.join(format!("send-{stamp}.log")), &out);
    let _ = fs::write(dir.join("send-last.log"), &out);
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendResult {
    pub ok: bool,
    pub answer: String,
    pub thinking: String,
    pub deepseek_session_id: Option<String>,
    pub generated_title: Option<String>,
    pub captcha: bool,
    pub suspended: bool,
    pub send_failed: bool,
    pub error: Option<String>,
    /// Счётчики хода: токены, контекст, скорость генерации.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageInfo>,
}

pub struct BrowserSession {
    pub account_id: String,
    pub browser_name: String,
    pub cdp: Arc<CdpClient>,
    pub session_id: String,
    pub port: u16,
    pub windowed: bool,
    child: Mutex<Option<Child>>,
    pid: Option<u32>,
    send_lock: Mutex<()>,
    in_flight: AtomicUsize,
    last_activity: Mutex<Instant>,
    cancel_flag: AtomicBool,
}

async fn minimize_browser_window(cdp: &Arc<CdpClient>) -> Result<(), String> {
    let window = cdp.send("Browser.getWindowForTarget", json!({}), None).await?;
    let window_id = window
        .get("windowId")
        .and_then(Value::as_i64)
        .ok_or_else(|| "Chromium did not return a browser window id".to_string())?;
    cdp.send(
        "Browser.setWindowBounds",
        json!({ "windowId": window_id, "bounds": { "windowState": "minimized" } }),
        None,
    )
    .await?;
    Ok(())
}
async fn eval_with_options(
    cdp: &Arc<CdpClient>,
    session_id: &str,
    expression: &str,
    await_promise: bool,
) -> Result<Value, String> {
    let res = cdp
        .send(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": await_promise
            }),
            Some(session_id),
        )
        .await?;
    Ok(res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .unwrap_or(Value::Null))
}

async fn eval_on(cdp: &Arc<CdpClient>, session_id: &str, expression: &str) -> Result<Value, String> {
    eval_with_options(cdp, session_id, expression, false).await
}

async fn eval_on_async(cdp: &Arc<CdpClient>, session_id: &str, expression: &str) -> Result<Value, String> {
    eval_with_options(cdp, session_id, expression, true).await
}

fn jitter_u64(salt: u64, span: u64) -> u64 {
    if span <= 1 {
        return 0;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    nanos.wrapping_add(salt.wrapping_mul(2654435761)) % span
}

async fn press_enter_on(cdp: &Arc<CdpClient>, session_id: &str) -> Result<(), String> {
    for (kind, extra) in [
        ("keyDown", json!({ "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13 })),
        ("char", json!({ "key": "Enter", "text": "\r", "unmodifiedText": "\r", "windowsVirtualKeyCode": 13 })),
        ("keyUp", json!({ "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13 })),
    ] {
        let mut params = extra;
        params["type"] = Value::String(kind.to_string());
        cdp.send("Input.dispatchKeyEvent", params, Some(session_id))
            .await?;
    }
    Ok(())
}

impl BrowserSession {
    async fn eval(&self, expression: &str) -> Result<Value, String> {
        eval_on(&self.cdp, &self.session_id, expression).await
    }

    pub async fn stop(&self) {
        let _ = self.cdp.send("Browser.close", json!({}), None).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.cdp.close();
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = child.kill().await;
        }
        if let Some(pid) = self.pid {
            browsers::kill_pid_tree(pid);
        }
        accounts::clear_state(&self.account_id);
    }

    async fn touch(&self) {
        *self.last_activity.lock().await = Instant::now();
    }

    pub fn request_cancel(&self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
    }
}

pub struct BrowserManager {
    sessions: Mutex<HashMap<String, Arc<BrowserSession>>>,
    open_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    captcha_stops: Mutex<HashMap<String, Arc<AtomicBool>>>,
    idle_minutes: AtomicU64,
}

/// Вход считается завершённым только когда открыт чат с полем ввода.
///
/// Наличия `userToken` недостаточно: DeepSeek оставляет его и на странице
/// входа, поэтому старая проверка объявляла успех, хотя пользователь даже
/// не входил, а приложение затем снова получало страницу входа.
fn login_completed(signed_out: bool, composer: bool) -> bool {
    !signed_out && composer
}
impl BrowserManager {
    pub fn new(idle_minutes: u64) -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            open_locks: Mutex::new(HashMap::new()),
            captcha_stops: Mutex::new(HashMap::new()),
            idle_minutes: AtomicU64::new(idle_minutes),
        }
    }

    async fn account_open_lock(&self, account_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.open_locks.lock().await;
        Arc::clone(
            map.entry(account_id.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    pub fn set_idle_minutes(&self, minutes: u64) {
        self.idle_minutes.store(minutes, Ordering::Relaxed);
    }

    pub fn start_idle_watcher(self: &Arc<Self>, app: AppHandle) {
        let mgr = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(15));
            loop {
                ticker.tick().await;
                let limit_min = mgr.idle_minutes.load(Ordering::Relaxed);
                if limit_min == 0 {
                    continue;
                }
                let limit = Duration::from_secs(limit_min * 60);
                let candidates: Vec<Arc<BrowserSession>> = {
                    let map = mgr.sessions.lock().await;
                    map.values().cloned().collect()
                };
                for sess in candidates {
                    if sess.windowed || sess.in_flight.load(Ordering::Relaxed) > 0 {
                        continue;
                    }
                    if mgr.captcha_stops.lock().await.contains_key(&sess.account_id) {
                        continue;
                    }
                    let elapsed = sess.last_activity.lock().await.elapsed();
                    if elapsed >= limit {
                        mgr.sessions.lock().await.remove(&sess.account_id);
                        let id = sess.account_id.clone();
                        sess.stop().await;
                        let _ = app.emit(
                            "browser:status",
                            BrowserStatusPayload {
                                account_id: id,
                                running: false,
                                windowed: false,
                                port: None,
                                memory_mb: Some(0.0),
                                process_count: 0,
                                idle_seconds: 0,
                            },
                        );
                    }
                }
            }
        });
    }

    pub async fn status(&self, account_id: &str) -> BrowserStatusPayload {
        let existing = { self.sessions.lock().await.get(account_id).cloned() };
        if let Some(sess) = existing {
            if !sess.cdp.is_alive() {
                self.close_session(account_id).await;
                return BrowserStatusPayload {
                    account_id: account_id.to_string(),
                    running: false,
                    windowed: false,
                    port: None,
                    memory_mb: Some(0.0),
                    process_count: 0,
                    idle_seconds: 0,
                };
            }
            let idle_seconds = sess.last_activity.lock().await.elapsed().as_secs();
            let id_clone = account_id.to_string();
            let mem = tokio::task::spawn_blocking(move || browsers::browser_memory_mb(&id_clone))
                .await
                .ok()
                .flatten();
            return BrowserStatusPayload {
                account_id: account_id.to_string(),
                running: true,
                windowed: sess.windowed,
                port: Some(sess.port),
                memory_mb: mem.map(|(_, mb)| mb),
                process_count: mem.map(|(c, _)| c).unwrap_or(1),
                idle_seconds,
            };
        }
        BrowserStatusPayload {
            account_id: account_id.to_string(),
            running: false,
            windowed: false,
            port: None,
            memory_mb: Some(0.0),
            process_count: 0,
            idle_seconds: 0,
        }
    }

    pub async fn close_session(&self, account_id: &str) {
        if let Some(stop) = self.captcha_stops.lock().await.remove(account_id) {
            stop.store(true, Ordering::Relaxed);
        }
        let existing = self.sessions.lock().await.remove(account_id);
        if let Some(sess) = existing {
            sess.stop().await;
        } else if let Some(state) = accounts::read_state(account_id) {
            if let Some(pid) = state.pid {
                browsers::kill_pid_tree(pid);
            }
            accounts::clear_state(account_id);
        }
    }

    pub async fn close_all(&self) {
        let all: Vec<Arc<BrowserSession>> = {
            let mut map = self.sessions.lock().await;
            map.drain().map(|(_, v)| v).collect()
        };
        for sess in all {
            sess.stop().await;
        }
    }

    pub async fn read_chat_title(&self, account_id: &str) -> Option<String> {
        let sess = self.sessions.lock().await.get(account_id).cloned()?;
        if !sess.cdp.is_alive() {
            return None;
        }
        sess.eval(CHAT_TITLE_EXPR)
            .await
            .ok()
            .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
    }

    pub async fn cancel_active(&self, account_id: &str) {
        if let Some(sess) = self.sessions.lock().await.get(account_id).cloned() {
            sess.request_cancel();
        }
    }

    pub async fn open_session(
        &self,
        account_id: &str,
        windowed: bool,
    ) -> Result<Arc<BrowserSession>, String> {
        let open_lock = self.account_open_lock(account_id).await;
        let _open_guard = open_lock.lock().await;
        {
            let existing = self.sessions.lock().await.get(account_id).cloned();
            if let Some(sess) = existing {
                let alive = sess.cdp.is_alive() && sess.eval("1").await.is_ok();
                if alive && (sess.windowed == windowed || (!windowed && sess.windowed)) {
                    sess.touch().await;
                    return Ok(sess);
                }
                // Either the user closed the browser manually or we are switching modes.
                self.close_session(account_id).await;
            }
        }

        let account = accounts::read_account(account_id)
            .ok_or_else(|| format!("Аккаунт {account_id} не найден."))?;
        let browser = browsers::resolve_browser(&account.browser)
            .ok_or_else(|| "На компьютере не найден Chromium-браузер (Chrome, Edge, Brave, Chromium, Vivaldi).".to_string())?;

        let profile_dir = accounts::profile_dir(&account.id);
        fs::create_dir_all(&profile_dir).map_err(|e| format!("profile mkdir failed: {e}"))?;

        if let Some(stale) = accounts::read_state(&account.id) {
            if let Some(pid) = stale.pid {
                browsers::kill_pid_tree(pid);
            }
            accounts::clear_state(&account.id);
        }

        let port = browsers::get_free_port()?;
        let mut cmd = Command::new(&browser.executable);
        let mut args = vec![
            format!("--remote-debugging-port={port}"),
            "--remote-debugging-address=127.0.0.1".to_string(),
            format!("--user-data-dir={}", profile_dir.to_string_lossy()),
            "--profile-directory=Default".to_string(),
            "--disable-blink-features=AutomationControlled".to_string(),
            "--window-size=1440,900".to_string(),
            "--no-first-run".to_string(),
            "--no-default-browser-check".to_string(),
            "--disable-search-engine-choice-screen".to_string(),
            "--disable-extensions".to_string(),
            "--disable-sync".to_string(),
            "--disable-component-update".to_string(),
            "--disable-background-networking".to_string(),
            "--disable-default-apps".to_string(),
            "--disable-features=Translate,MediaRouter,OptimizationHints".to_string(),
            "--mute-audio".to_string(),
            "--process-per-site".to_string(),
            // Не показываем «Восстановить страницы?» после аварийного завершения:
            // в управляемом профиле это только мешает входу.
            "--hide-crash-restore-bubble".to_string(),
            "--disable-session-crashed-bubble".to_string(),
        ];
        if !windowed {
            args.push("--headless=new".to_string());
        }
        args.push("about:blank".to_string());

        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Не удалось запустить браузер {}: {e}", browser.label))?;
        let pid = child.id();

        let _ = accounts::write_state(
            &account.id,
            &BrowserSessionState {
                port,
                pid,
                target_id: String::new(),
                browser: account.browser.clone(),
                login: false,
                started_at: accounts::now_iso(),
                last_used: accounts::now_iso(),
            },
        );

        let version = match wait_for_debugger(port, &mut child, Duration::from_secs(30)).await {
            Ok(v) => v,
            Err(e) => {
                let _ = child.kill().await;
                if let Some(p) = pid {
                    browsers::kill_pid_tree(p);
                }
                accounts::clear_state(&account.id);
                return Err(e);
            }
        };

        let ws_url = version
            .get("webSocketDebuggerUrl")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "DevTools не вернул webSocketDebuggerUrl".to_string())?;
        let cdp = CdpClient::connect(ws_url).await?;

        let setup_res = setup_tab(&cdp, !windowed, &account.browser, windowed).await;
        let (target_id, session_id) = match setup_res {
            Ok(pair) => pair,
            Err(e) => {
                let _ = cdp.send("Browser.close", json!({}), None).await;
                cdp.close();
                let _ = child.kill().await;
                if let Some(p) = pid {
                    browsers::kill_pid_tree(p);
                }
                accounts::clear_state(&account.id);
                return Err(e);
            }
        };

        let _ = accounts::write_state(
            &account.id,
            &BrowserSessionState {
                port,
                pid,
                target_id: target_id.clone(),
                browser: account.browser.clone(),
                login: false,
                started_at: accounts::now_iso(),
                last_used: accounts::now_iso(),
            },
        );
        accounts::touch_account(&account.id);

        let sess = Arc::new(BrowserSession {
            account_id: account.id.clone(),
            browser_name: account.browser.clone(),
            cdp,
            session_id,
            port,
            windowed,
            child: Mutex::new(Some(child)),
            pid,
            send_lock: Mutex::new(()),
            in_flight: AtomicUsize::new(0),
            last_activity: Mutex::new(Instant::now()),
            cancel_flag: AtomicBool::new(false),
        });

        self.sessions
            .lock()
            .await
            .insert(account.id.clone(), Arc::clone(&sess));
        Ok(sess)
    }

    

pub async fn login_account(&self, account_id: &str) -> Result<bool, String> {
        self.close_session(account_id).await;
        // Окно с профилем открывается сразу: пользователь должен увидеть
        // страницу входа и войти. Пока он это делает — ждём.
        let sess = self.open_session(account_id, true).await?;

        let deadline = Instant::now() + Duration::from_secs(300);
        let mut logged_in = false;
        let mut saw_sign_in = false;
        let mut last_url = String::new();

        while Instant::now() < deadline {
            if !sess.cdp.is_alive() {
                break;
            }
            if let Ok(val) = sess.eval(LOGIN_STATE).await {
                let signed_out = val.get("signedOut").and_then(Value::as_bool).unwrap_or(false);
                let composer = val.get("composer").and_then(Value::as_bool).unwrap_or(false);
                if let Some(url) = val.get("url").and_then(Value::as_str) {
                    last_url = url.to_string();
                }
                if signed_out {
                    saw_sign_in = true;
                } else if login_completed(signed_out, composer) {
                    // Чат открыт и поле ввода на месте — аккаунт авторизован.
                    logged_in = true;
                    break;
                }
            }
            let alive = sess
                .cdp
                .send("Browser.getVersion", json!({}), None)
                .await
                .is_ok();
            if !alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }

        if !logged_in {
            self.close_session(account_id).await;
            return Err(if saw_sign_in {
                format!(
                    "Вход не завершён: DeepSeek всё ещё показывает страницу входа{}.",
                    if last_url.is_empty() {
                        String::new()
                    } else {
                        format!(" ({last_url})")
                    }
                )
            } else {
                "Вход не завершён (окно закрыто или истёк таймаут).".to_string()
            });
        }

        // Keep the authenticated, headed Chromium process. Reopening the same
        // profile in headless mode changes its runtime characteristics and can
        // invalidate risk/session signals. Minimize instead of terminating it.
        if let Err(error) = minimize_browser_window(&sess.cdp).await {
            eprintln!("DeepUpgrade: could not minimize authenticated browser: {error}");
        }
        sess.touch().await;
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_prompt(
        &self,
        account_id: &str,
        chat_id: &str,
        target_deepseek_session: Option<&str>,
        prompt_text: &str,
        thinking: bool,
        search: bool,
        app: &AppHandle,
    ) -> Result<SendResult, String> {
        let emit_stage = |stage: &str| {
            let _ = app.emit(
                "chat:stream",
                StreamEventPayload {
                    chat_id: chat_id.to_string(),
                    kind: "stage".to_string(),
                    delta: String::new(),
                    stage: stage.to_string(),
                    deepseek_session_id: None,
                    usage: None,
                },
            );
        };
        if self.sessions.lock().await.get(account_id).is_none() {
            emit_stage("Подключение…");
        }
        let sess = self.open_session(account_id, false).await?;
        let _guard = sess.send_lock.lock().await;
        sess.in_flight.fetch_add(1, Ordering::Relaxed);
        sess.cancel_flag.store(false, Ordering::Relaxed);
        sess.touch().await;

        let res = send_on_session(
            &sess.cdp,
            &sess.session_id,
            &sess.cancel_flag,
            chat_id,
            target_deepseek_session,
            prompt_text,
            thinking,
            search,
            app,
        )
        .await;

        sess.touch().await;
        sess.in_flight.fetch_sub(1, Ordering::Relaxed);
        res
    }

    pub async fn open_fresh_tab(&self, account_id: &str) -> Result<(Arc<BrowserSession>, String, String), String> {
        let sess = self.open_session(account_id, false).await?;
        let (target_id, tab_session_id) =
            create_fresh_tab(&sess.cdp, !sess.windowed, &sess.browser_name, false).await?;
        Ok((sess, target_id, tab_session_id))
    }

    pub async fn close_tab(&self, sess: &BrowserSession, target_id: &str) {
        let _ = sess
            .cdp
            .send("Target.closeTarget", json!({ "targetId": target_id }), None)
            .await;
    }

    /// Streams the real DeepSeek tab into the client UI so hCaptcha can be
    /// solved in place instead of opening a separate browser window.
    pub async fn start_captcha_view(&self, app: AppHandle, account_id: &str) -> Result<(), String> {
        self.stop_captcha_view(account_id).await;
        let sess = {
            self.sessions
                .lock()
                .await
                .get(account_id)
                .cloned()
                .ok_or_else(|| "Браузер не запущен. Отправьте сообщение ещё раз.".to_string())?
        };
        sess.touch().await;
        let stop = Arc::new(AtomicBool::new(false));
        self.captcha_stops
            .lock()
            .await
            .insert(account_id.to_string(), Arc::clone(&stop));

        let _ = sess
            .cdp
            .send("Page.bringToFront", json!({}), Some(&sess.session_id))
            .await;
        sess.cdp
            .send(
                "Page.startScreencast",
                json!({
                    "format": "jpeg",
                    "quality": 70,
                    "maxWidth": 1280,
                    "maxHeight": 900,
                    "everyNthFrame": 1
                }),
                Some(&sess.session_id),
            )
            .await?;

        let cdp = Arc::clone(&sess.cdp);
        let page_session = sess.session_id.clone();
        let account_id = account_id.to_string();
        tauri::async_runtime::spawn(async move {
            let mut rx = cdp.subscribe();
            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                match tokio::time::timeout(Duration::from_millis(250), rx.recv()).await {
                    Ok(Ok(ev)) => {
                        if ev.session_id.as_deref() != Some(page_session.as_str())
                            || ev.method != "Page.screencastFrame"
                        {
                            continue;
                        }
                        let data = ev.params.get("data").and_then(|d| d.as_str()).unwrap_or("");
                        if data.is_empty() {
                            continue;
                        }
                        let frame_session = ev
                            .params
                            .get("sessionId")
                            .and_then(|s| s.as_u64())
                            .unwrap_or(0);
                        let metadata = ev.params.get("metadata").cloned().unwrap_or(Value::Null);
                        let _ = app.emit(
                            "captcha:frame",
                            json!({
                                "accountId": account_id,
                                "data": data,
                                "metadata": metadata
                            }),
                        );
                        let _ = cdp
                            .send(
                                "Page.screencastFrameAck",
                                json!({ "sessionId": frame_session }),
                                Some(&page_session),
                            )
                            .await;
                    }
                    Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                    Ok(Err(_)) => break,
                    Err(_) => {}
                }
            }
            let _ = cdp
                .send("Page.stopScreencast", json!({}), Some(&page_session))
                .await;
            if !stop.load(Ordering::Relaxed) {
                let _ = app.emit("captcha:stop", json!({ "accountId": account_id }));
            }
        });
        Ok(())
    }

    pub async fn stop_captcha_view(&self, account_id: &str) {
        if let Some(stop) = self.captcha_stops.lock().await.remove(account_id) {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(sess) = self.sessions.lock().await.get(account_id).cloned() {
            let _ = sess
                .cdp
                .send("Page.stopScreencast", json!({}), Some(&sess.session_id))
                .await;
        }
    }

    pub async fn captcha_input(&self, account_id: &str, event: Value) -> Result<(), String> {
        let sess = {
            self.sessions
                .lock()
                .await
                .get(account_id)
                .cloned()
                .ok_or_else(|| "Браузер не запущен.".to_string())?
        };
        sess.touch().await;
        let kind = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let sid = Some(sess.session_id.as_str());
        match kind {
            "mouse" => {
                let params = json!({
                    "type": event.get("event").and_then(|v| v.as_str()).unwrap_or("mouseMoved"),
                    "x": event.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    "y": event.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    "button": event.get("button").and_then(|v| v.as_str()).unwrap_or("none"),
                    "buttons": event.get("buttons").and_then(|v| v.as_i64()).unwrap_or(0),
                    "clickCount": event.get("clickCount").and_then(|v| v.as_i64()).unwrap_or(1),
                });
                sess.cdp.send("Input.dispatchMouseEvent", params, sid).await?;
            }
            "wheel" => {
                let params = json!({
                    "type": "mouseWheel",
                    "x": event.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    "y": event.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    "deltaX": event.get("deltaX").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    "deltaY": event.get("deltaY").and_then(|v| v.as_f64()).unwrap_or(0.0),
                });
                sess.cdp.send("Input.dispatchMouseEvent", params, sid).await?;
            }
            "key" => {
                let mut params = json!({
                    "type": event.get("event").and_then(|v| v.as_str()).unwrap_or("keyDown"),
                    "key": event.get("key").and_then(|v| v.as_str()).unwrap_or(""),
                    "code": event.get("code").and_then(|v| v.as_str()).unwrap_or(""),
                    "windowsVirtualKeyCode": event.get("vk").and_then(|v| v.as_i64()).unwrap_or(0),
                    "nativeVirtualKeyCode": event.get("vk").and_then(|v| v.as_i64()).unwrap_or(0),
                });
                if let Some(text) = event.get("text").and_then(|v| v.as_str()) {
                    if !text.is_empty() {
                        params["text"] = json!(text);
                        params["unmodifiedText"] = json!(text);
                    }
                }
                sess.cdp.send("Input.dispatchKeyEvent", params, sid).await?;
            }
            "text" => {
                let text = event.get("text").and_then(|v| v.as_str()).unwrap_or("");
                if !text.is_empty() {
                    sess.cdp
                        .send("Input.insertText", json!({ "text": text }), sid)
                        .await?;
                }
            }
            "reload" => {
                let _ = sess.eval("location.reload()").await;
            }
            _ => {}
        }
        Ok(())
    }

    pub async fn captcha_status(&self, account_id: &str) -> Result<Value, String> {
        let sess = {
            self.sessions
                .lock()
                .await
                .get(account_id)
                .cloned()
                .ok_or_else(|| "Браузер не запущен.".to_string())?
        };
        sess.eval(CAPTCHA_STATE).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_prompt_on_tab(
        &self,
        sess: &Arc<BrowserSession>,
        tab_session_id: &str,
        chat_id: &str,
        target_deepseek_session: Option<&str>,
        prompt_text: &str,
        thinking: bool,
        search: bool,
        app: &AppHandle,
    ) -> Result<SendResult, String> {
        let _guard = sess.send_lock.lock().await;
        sess.cancel_flag.store(false, Ordering::Relaxed);
        sess.in_flight.fetch_add(1, Ordering::Relaxed);
        sess.touch().await;
        let res = send_on_session(
            &sess.cdp,
            tab_session_id,
            &sess.cancel_flag,
            chat_id,
            target_deepseek_session,
            prompt_text,
            thinking,
            search,
            app,
        )
        .await;
        sess.touch().await;
        sess.in_flight.fetch_sub(1, Ordering::Relaxed);
        res
    }
}

fn browser_brand_display(browser_name: &str) -> &'static str {
    let low = browser_name.trim().to_ascii_lowercase();
    if low.contains("edge") {
        "Microsoft Edge"
    } else if low.contains("brave") {
        "Brave"
    } else if low.contains("vivaldi") {
        "Vivaldi"
    } else if low.contains("chromium") {
        "Chromium"
    } else {
        "Google Chrome"
    }
}

fn clean_brand_list(list: &Value, brand_name: &str) -> Option<Value> {
    let arr = list.as_array()?;
    let mapped: Vec<Value> = arr
        .iter()
        .filter_map(|item| {
            let mut obj = item.as_object()?.clone();
            if let Some(b) = obj.get("brand").and_then(Value::as_str) {
                if b.contains("HeadlessChrome") {
                    obj.insert("brand".to_string(), Value::String(brand_name.to_string()));
                }
            }
            Some(Value::Object(obj))
        })
        .collect();
    if mapped.is_empty() {
        None
    } else {
        Some(Value::Array(mapped))
    }
}

async fn apply_stealth_ua(cdp: &Arc<CdpClient>, session_id: &str, target_id: &str, browser_name: &str) {
    let brand_name = browser_brand_display(browser_name);
    let fp = eval_on_async(cdp, session_id, page_scripts::BROWSER_FINGERPRINT_EXPR)
        .await
        .unwrap_or(Value::Null);

    let raw_ua = fp
        .get("ua")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| None);

    let clean_ua = match raw_ua {
        Some(u) => u.replace("HeadlessChrome/", "Chrome/"),
        None => {
            let Ok(ver) = cdp.send("Browser.getVersion", json!({}), None).await else {
                return;
            };
            let Some(ua) = ver.get("userAgent").and_then(Value::as_str) else {
                return;
            };
            ua.replace("HeadlessChrome/", "Chrome/")
        }
    };

    let accept_lang = fp
        .get("langs")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("ru-RU,ru,en-US,en");

    let mut params = json!({
        "userAgent": clean_ua,
        "acceptLanguage": accept_lang,
    });
    if let Some(platform) = fp.get("platform").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        params["platform"] = Value::String(platform.to_string());
    }

    if let Some(meta) = fp.get("meta").and_then(Value::as_object) {
        let mut ua_meta = serde_json::Map::new();
        if let Some(brands) = meta.get("brands").and_then(|v| clean_brand_list(v, brand_name)) {
            ua_meta.insert("brands".to_string(), brands);
        }
        if let Some(full_list) = meta.get("fullVersionList").and_then(|v| clean_brand_list(v, brand_name)) {
            ua_meta.insert("fullVersionList".to_string(), full_list);
        }
        for key in ["fullVersion", "platform", "platformVersion", "architecture", "model", "bitness"] {
            if let Some(v) = meta.get(key).and_then(Value::as_str) {
                ua_meta.insert(key.to_string(), Value::String(v.to_string()));
            }
        }
        for key in ["mobile", "wow64"] {
            if let Some(v) = meta.get(key).and_then(Value::as_bool) {
                ua_meta.insert(key.to_string(), Value::Bool(v));
            }
        }
        if !ua_meta.is_empty() {
            params["userAgentMetadata"] = Value::Object(ua_meta);
        }
    }

    let _ = cdp
        .send("Emulation.setUserAgentOverride", params.clone(), Some(session_id))
        .await;
    let _ = cdp
        .send("Emulation.setFocusEmulationEnabled", json!({ "enabled": true }), Some(session_id))
        .await;

    // Прокидываем подмену UA и в Web Workers / Service Workers, чтобы в воркерах
    // (включая PoW и антифрод) не светился `HeadlessChrome/`.
    let cdp_bg = Arc::clone(cdp);
    let page_sid = session_id.to_string();
    let tab_tid = target_id.to_string();
    let worker_params = params;
    tauri::async_runtime::spawn(async move {
        let mut rx = cdp_bg.subscribe();
        let _ = cdp_bg
            .send(
                "Target.setAutoAttach",
                json!({
                    "autoAttach": true,
                    "waitForDebuggerOnStart": false,
                    "flatten": true,
                    "filter": [
                        { "type": "worker", "exclude": false },
                        { "type": "shared_worker", "exclude": false },
                        { "type": "service_worker", "exclude": false }
                    ]
                }),
                Some(&page_sid),
            )
            .await;
        loop {
            let ev = match rx.recv().await {
                Ok(v) => v,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            if ev.method == "Target.detachedFromTarget"
                && ev.params.get("sessionId").and_then(Value::as_str) == Some(page_sid.as_str())
            {
                break;
            }
            if ev.method == "Target.targetDestroyed"
                && ev.params.get("targetId").and_then(Value::as_str) == Some(tab_tid.as_str())
            {
                break;
            }
            if ev.method == "Target.attachedToTarget"
                && ev.session_id.as_deref() == Some(page_sid.as_str())
            {
                if let Some(child_sid) = ev.params.get("sessionId").and_then(Value::as_str) {
                    let _ = cdp_bg
                        .send("Emulation.setUserAgentOverride", worker_params.clone(), Some(child_sid))
                        .await;
                }
            }
        }
    });
}

async fn setup_tab(
    cdp: &Arc<CdpClient>,
    headless: bool,
    browser_name: &str,
    allow_signed_out: bool,
) -> Result<(String, String), String> {
    let targets = cdp.send("Target.getTargets", json!({}), None).await?;
    let pages = targets
        .get("targetInfos")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let reused = pages
        .iter()
        .find(|t| {
            t.get("type").and_then(|v| v.as_str()) == Some("page")
                && t.get("url")
                    .and_then(|u| u.as_str())
                    .map(|u| u.contains("chat.deepseek.com"))
                    .unwrap_or(false)
        })
        .and_then(|t| t.get("targetId").and_then(|s| s.as_str()))
        .map(|s| s.to_string());

    let target_id = if let Some(id) = reused {
        id
    } else {
        let created = cdp
            .send("Target.createTarget", json!({ "url": "about:blank" }), None)
            .await?;
        created
            .get("targetId")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Target.createTarget returned no targetId".to_string())?
            .to_string()
    };

    prepare_tab_target(cdp, target_id, headless, browser_name, allow_signed_out).await
}

async fn create_fresh_tab(
    cdp: &Arc<CdpClient>,
    headless: bool,
    browser_name: &str,
    allow_signed_out: bool,
) -> Result<(String, String), String> {
    let created = cdp
        .send("Target.createTarget", json!({ "url": "about:blank" }), None)
        .await?;
    let target_id = created
        .get("targetId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Target.createTarget returned no targetId".to_string())?
        .to_string();
    prepare_tab_target(cdp, target_id, headless, browser_name, allow_signed_out).await
}

async fn prepare_tab_target(
    cdp: &Arc<CdpClient>,
    target_id: String,
    headless: bool,
    browser_name: &str,
    allow_signed_out: bool,
) -> Result<(String, String), String> {
    let attached = cdp
        .send(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
            None,
        )
        .await?;
    let session_id = attached
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Target.attachToTarget returned no sessionId".to_string())?
        .to_string();

    cdp.send("Page.enable", json!({}), Some(&session_id)).await?;
    cdp.send("Runtime.enable", json!({}), Some(&session_id)).await?;
    cdp.send("Network.enable", json!({}), Some(&session_id)).await?;
    if headless {
        apply_stealth_ua(cdp, &session_id, &target_id, browser_name).await;
    }
    cdp.send(
        "Runtime.addBinding",
        json!({ "name": BINDING }),
        Some(&session_id),
    )
    .await?;
    cdp.send(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": page_scripts::build_document_start_script(BINDING) }),
        Some(&session_id),
    )
    .await?;

    let ready_expr = page_scripts::ready_state_expression(BINDING);
    let ready = eval_on(cdp, &session_id, &ready_expr)
        .await
        .unwrap_or(Value::Null);

    let tapped = ready.get("tapped").and_then(|v| v.as_bool()).unwrap_or(false);
    let composer = ready.get("composer").and_then(|v| v.as_bool()).unwrap_or(false);
    let href = ready.get("href").and_then(|v| v.as_str()).unwrap_or("");

    if !tapped || !composer || !href.contains("chat.deepseek.com") {
        navigate_and_wait(cdp, &session_id, CHAT_URL, allow_signed_out).await?;
    }

    Ok((target_id, session_id))
}

async fn navigate_and_wait(
    cdp: &Arc<CdpClient>,
    session_id: &str,
    url: &str,
    allow_signed_out: bool,
) -> Result<(), String> {
    let nav_wait = cdp.wait_for(
        "Page.frameNavigated",
        Some(session_id),
        Duration::from_secs(30),
        |ev| {
            ev.params
                .get("frame")
                .map(|f| f.get("parentId").is_none())
                .unwrap_or(false)
        },
    );
    cdp.send("Page.navigate", json!({ "url": url }), Some(session_id))
        .await?;
    let _ = nav_wait.await;
    wait_for_composer(cdp, session_id, Duration::from_secs(60), allow_signed_out).await
}

async fn wait_for_composer(
    cdp: &Arc<CdpClient>,
    session_id: &str,
    timeout: Duration,
    allow_signed_out: bool,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !cdp.is_alive() {
            return Err("Браузер или вкладка были закрыты.".to_string());
        }
        if let Ok(res) = cdp
            .send(
                "Runtime.evaluate",
                json!({ "expression": FIND_INPUT, "returnByValue": true }),
                Some(session_id),
            )
            .await
        {
            let kind = res
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(|v| v.get("kind"))
                .and_then(|k| k.as_str());
            if kind.is_some() {
                return Ok(());
            }
        }
        if let Ok(res) = cdp
            .send(
                "Runtime.evaluate",
                json!({ "expression": ALERT_STATE, "returnByValue": true }),
                Some(session_id),
            )
            .await
        {
            let val = res.get("result").and_then(|r| r.get("value"));
            if val
                .and_then(|v| v.get("suspended"))
                .and_then(|b| b.as_bool())
                .unwrap_or(false)
            {
                let reason = val
                    .and_then(|v| v.get("reason"))
                    .and_then(|r| r.as_str())
                    .unwrap_or("нарушение правил");
                return Err(format!("Аккаунт заблокирован: {reason}"));
            }
            // DeepSeek открыл страницу входа — сессия аккаунта истекла.
            if val
                .and_then(|v| v.get("signedOut"))
                .and_then(|b| b.as_bool())
                .unwrap_or(false)
            {
                if allow_signed_out {
                    // В окне входа это ожидаемое состояние: пользователь должен
                    // увидеть страницу и войти. Ошибкой это считается только
                    // для headless-сессии, где войти некому.
                    return Ok(());
                }
                return Err(SESSION_EXPIRED_MSG.to_string());
            }
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    Err("Поле ввода не появилось: страница не загрузилась или аккаунт разлогинен.".to_string())
}

fn emit_parsed_deltas(
    app: &AppHandle,
    chat_id: &str,
    parsed: &page_scripts::ParsedAnswer,
    emitted_thinking: &mut usize,
    emitted_content: &mut usize,
    captured_session_id: &Option<String>,
) {
    for (kind, text, cursor) in [
        ("thinking", &parsed.thinking, emitted_thinking),
        ("content", &parsed.content, emitted_content),
    ] {
        if text.len() > *cursor && text.is_char_boundary(*cursor) {
            let delta = text[*cursor..].to_string();
            *cursor = text.len();
            let _ = app.emit(
                "chat:stream",
                StreamEventPayload {
                    chat_id: chat_id.to_string(),
                    kind: kind.to_string(),
                    delta,
                    stage: String::new(),
                    deepseek_session_id: captured_session_id.clone(),
                    usage: None,
                },
            );
        }
    }
}

/// Шлёт счётчики хода, когда они изменились: расход токенов,
/// заполненность контекстного окна и длительность генерации.
fn emit_usage_if_changed(
    app: &AppHandle,
    chat_id: &str,
    parsed: &page_scripts::ParsedAnswer,
    emitted: &mut Option<(u64, u64, u64)>,
    generation_started_at: Option<Instant>,
) {
    if parsed.token_usage == 0 && parsed.output_tokens == 0 && parsed.context_progress <= 0.0 {
        return;
    }

    // Длительность генерации считаем от первого пришедшего ответа модели.
    let elapsed_ms = generation_started_at
        .map(|started| started.elapsed().as_millis() as u64)
        .unwrap_or(0);

    // Повторно шлём только при изменении самих счётчиков: иначе «скорость»
    // пересчитывалась бы уже после конца генерации и показывала бы заниженное
    // значение.
    let snapshot = (
        parsed.token_usage,
        parsed.input_tokens,
        parsed.output_tokens,
    );
    if *emitted == Some(snapshot) {
        return;
    }
    *emitted = Some(snapshot);

    let _ = app.emit(
        "chat:stream",
        StreamEventPayload {
            chat_id: chat_id.to_string(),
            kind: "usage".to_string(),
            delta: String::new(),
            stage: String::new(),
            deepseek_session_id: None,
            usage: Some(UsageInfo {
                token_usage: parsed.token_usage,
                input_tokens: parsed.input_tokens,
                output_tokens: parsed.output_tokens,
                context_progress: parsed.context_progress,
                elapsed_ms,
            }),
        },
    );
}

#[allow(clippy::too_many_arguments)]
async fn send_on_session(
    cdp: &Arc<CdpClient>,
    session_id: &str,
    cancel_flag: &AtomicBool,
    chat_id: &str,
    target_deepseek_session: Option<&str>,
    prompt_text: &str,
    thinking: bool,
    search: bool,
    app: &AppHandle,
) -> Result<SendResult, String> {
    let emit_stage = |stage: &str| {
        let _ = app.emit(
            "chat:stream",
            StreamEventPayload {
                chat_id: chat_id.to_string(),
                kind: "stage".to_string(),
                delta: String::new(),
                stage: stage.to_string(),
                deepseek_session_id: None,
                usage: None,
            },
        );
    };

    // Keep browser DOM synchronized with target chat without holding huge chats in memory.
    let current_state = eval_on(cdp, session_id, PAGE_STATE).await.unwrap_or(Value::Null);
    let current_ds_session = current_state
        .get("sessionId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let mut navigated = false;
    match target_deepseek_session {
        Some(target_sid) if !target_sid.is_empty() => {
            if current_ds_session.as_deref() != Some(target_sid) {
                emit_stage("Открываю чат…");
                let soft_ok = eval_on(cdp, session_id, &page_scripts::soft_navigate_expression(Some(target_sid)))
                    .await
                    .ok()
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut switched = false;
                if soft_ok {
                    for _ in 0..8 {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        let st = eval_on(cdp, session_id, PAGE_STATE).await.unwrap_or(Value::Null);
                        if st.get("sessionId").and_then(|v| v.as_str()) == Some(target_sid) {
                            switched = true;
                            break;
                        }
                    }
                }
                if !switched {
                    let target_url = format!("{CHAT_URL}a/chat/s/{target_sid}");
                    navigate_and_wait(cdp, session_id, &target_url, false).await?;
                    navigated = true;
                }
            }
        }
        _ => {
            if current_ds_session.is_some() {
                emit_stage("Новый чат…");
                let soft_ok = eval_on(cdp, session_id, &page_scripts::soft_navigate_expression(None))
                    .await
                    .ok()
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut switched = false;
                if soft_ok {
                    for _ in 0..8 {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        let st = eval_on(cdp, session_id, PAGE_STATE).await.unwrap_or(Value::Null);
                        if st.get("sessionId").and_then(|v| v.as_str()).is_none() {
                            switched = true;
                            break;
                        }
                    }
                }
                if !switched {
                    navigate_and_wait(cdp, session_id, CHAT_URL, false).await?;
                    navigated = true;
                }
            }
        }
    }

    if !navigated {
        wait_for_composer(cdp, session_id, Duration::from_secs(20), false).await?;
    }
    let toggle_state = eval_on(
        cdp,
        session_id,
        &page_scripts::sync_toggles_expression(thinking, search),
    )
    .await
    .unwrap_or(Value::Null);

    let _ = eval_on(cdp, session_id, &page_scripts::set_text_expression("")).await;
    let focus = eval_on(cdp, session_id, FOCUS_AND_COUNT).await?;
    if !focus.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
        return Err("Не удалось сфокусировать поле ввода на странице.".to_string());
    }

    if let Some(rect) = focus.get("rect").and_then(Value::as_object) {
        let rx = rect.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let ry = rect.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        let rw = rect.get("width").and_then(Value::as_f64).unwrap_or(120.0);
        let rh = rect.get("height").and_then(Value::as_f64).unwrap_or(32.0);
        let px = rx + (rw * 0.25).min(140.0) + (jitter_u64(1, 24) as f64);
        let py = ry + rh * 0.5 + ((jitter_u64(2, 9) as f64) - 4.0);
        let _ = cdp
            .send(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": px, "y": py, "button": "none", "buttons": 0 }),
                Some(session_id),
            )
            .await;
        tokio::time::sleep(Duration::from_millis(25 + jitter_u64(3, 35))).await;
        for (ev, buttons) in [("mousePressed", 1), ("mouseReleased", 0)] {
            let _ = cdp
                .send(
                    "Input.dispatchMouseEvent",
                    json!({ "type": ev, "x": px, "y": py, "button": "left", "buttons": buttons, "clickCount": 1 }),
                    Some(session_id),
                )
                .await;
        }
        tokio::time::sleep(Duration::from_millis(45 + jitter_u64(4, 55))).await;
    }

    let char_count = prompt_text.chars().count();
    if !prompt_text.contains('\n') && char_count <= 120 {
        let chars: Vec<char> = prompt_text.chars().collect();
        let mut idx = 0usize;
        while idx < chars.len() {
            let step = (2 + jitter_u64(idx as u64 + 5, 4) as usize).min(chars.len() - idx);
            let piece: String = chars[idx..idx + step].iter().collect();
            cdp.send("Input.insertText", json!({ "text": piece }), Some(session_id))
                .await?;
            idx += step;
            if idx < chars.len() {
                tokio::time::sleep(Duration::from_millis(14 + jitter_u64(idx as u64, 24))).await;
            }
        }
    } else {
        cdp.send("Input.insertText", json!({ "text": prompt_text }), Some(session_id))
            .await?;
    }

    let typed = eval_on(cdp, session_id, READ_INPUT).await.unwrap_or(Value::Null);
    if typed.get("length").and_then(|v| v.as_u64()).unwrap_or(0) == 0 {
        let _ = eval_on(cdp, session_id, &page_scripts::set_text_expression(prompt_text)).await;
    }

    tokio::time::sleep(Duration::from_millis(75 + jitter_u64(9, 95))).await;
    let mut events_rx = cdp.subscribe();
    press_enter_on(cdp, session_id).await?;
    emit_stage("Отправка…");

    let mut raw_sse = String::new();
    let mut sse_cursor = 0usize;
    let mut parsed = page_scripts::ParsedAnswer::default();
    let mut emitted_thinking = 0usize;
    let mut emitted_content = 0usize;
    // Счётчики хода: последние отправленные значения и момент начала генерации.
    let mut emitted_usage: Option<(u64, u64, u64)> = None;
    let mut generation_started_at: Option<Instant> = None;
    let mut generation_ended_at: Option<Instant> = None;
    let mut tapped = false;
    let mut completion_request_seen = false;
    let mut finished = false;
    let mut pow_seen = false;
    let mut clicked_fallback = false;
    let mut captured_session_id = target_deepseek_session.map(|s| s.to_string());

    let start = Instant::now();
    let mut last_chunk_at = Instant::now();
    let send_deadline = start + Duration::from_secs(12);
    let total_deadline = start + Duration::from_secs(210);

    while !finished && Instant::now() < total_deadline {
        if cancel_flag.load(Ordering::Relaxed) {
            let _ = eval_on(cdp, session_id, CLICK_STOP).await;
            break;
        }
        if !tapped && !completion_request_seen && !pow_seen && !clicked_fallback && Instant::now() > send_deadline {
            clicked_fallback = true;
            let _ = eval_on(cdp, session_id, CLICK_SEND).await;
        }

        match tokio::time::timeout(Duration::from_millis(120), events_rx.recv()).await {
            Ok(Ok(ev)) => {
                if ev.session_id.as_deref() != Some(session_id) {
                    continue;
                }
                if ev.method == "Network.requestWillBeSent" {
                    let url = ev
                        .params
                        .get("request")
                        .and_then(|r| r.get("url"))
                        .and_then(|u| u.as_str())
                        .unwrap_or("");
                    if url.contains("/chat/completion") {
                        completion_request_seen = true;
                    }
                    if url.contains("/chat/create_pow_challenge") && !pow_seen {
                        pow_seen = true;
                        emit_stage("Подготовка…");
                    }
                    continue;
                }
                if ev.method == "Runtime.bindingCalled" {
                    let name = ev.params.get("name").and_then(|n| n.as_str()).unwrap_or("");
                    if name != BINDING {
                        continue;
                    }
                    let payload_str = ev
                        .params
                        .get("payload")
                        .and_then(|p| p.as_str())
                        .unwrap_or("");
                    let Ok(msg) = serde_json::from_str::<Value>(payload_str) else {
                        continue;
                    };
                    let kind = msg.get("kind").and_then(|k| k.as_str()).unwrap_or("");
                    let data = msg.get("data").cloned().unwrap_or(Value::Null);

                    match kind {
                        "session-id" => {
                            if let Some(id) = data.get("id").and_then(|s| s.as_str()) {
                                if !id.is_empty() {
                                    captured_session_id = Some(id.to_string());
                                    let _ = app.emit(
                                        "chat:stream",
                                        StreamEventPayload {
                                            chat_id: chat_id.to_string(),
                                            kind: "session_id".to_string(),
                                            delta: String::new(),
                                            stage: String::new(),
                                            deepseek_session_id: captured_session_id.clone(),
                                            usage: None,
                                        },
                                    );
                                }
                            }
                        }
                        "xhr-request" | "fetch-request" => {
                            tapped = true;
                            last_chunk_at = Instant::now();
                            emit_stage("Печатает…");
                        }
                        "chunk" => {
                            if let Some(chunk) = data.as_str() {
                                last_chunk_at = Instant::now();
                                raw_sse.push_str(chunk);
                                while let Some(rel_nl) = raw_sse[sse_cursor..].find('\n') {
                                    let line_end = sse_cursor + rel_nl;
                                    let line = raw_sse[sse_cursor..line_end].trim_end_matches('\r');
                                    page_scripts::apply_sse_line(line, &mut parsed);
                                    sse_cursor = line_end + 1;
                                }
                                if let Some(sid) = &parsed.session_id {
                                    if captured_session_id.is_none() {
                                        captured_session_id = Some(sid.clone());
                                    }
                                }
                                // Отсчёт скорости генерации — от первого ответа модели.
                                if generation_started_at.is_none() && !parsed.content.is_empty() {
                                    generation_started_at = Some(Instant::now());
                                }
                                emit_parsed_deltas(
                                    app,
                                    chat_id,
                                    &parsed,
                                    &mut emitted_thinking,
                                    &mut emitted_content,
                                    &captured_session_id,
                                );
                                emit_usage_if_changed(
                                    app,
                                    chat_id,
                                    &parsed,
                                    &mut emitted_usage,
                                    generation_started_at,
                                );
                                if parsed.done {
                                    finished = true;
                                    generation_ended_at = Some(Instant::now());
                                }
                            }
                        }
                        "stream-end" => {
                            finished = true;
                            generation_ended_at = Some(Instant::now());
                        }
                        _ => {}
                    }
                }
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
            Err(_) => {
                if !tapped && !pow_seen && start.elapsed() > Duration::from_secs(24) {
                    break;
                }
                if tapped && last_chunk_at.elapsed() > Duration::from_secs(4) {
                    let done_on_page = eval_on(cdp, session_id, "Boolean(window.__duStreamDone)")
                        .await
                        .ok()
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if done_on_page {
                        finished = true;
                    } else {
                        last_chunk_at = Instant::now();
                    }
                }
            }
        }
    }

    if sse_cursor < raw_sse.len() {
        let tail = raw_sse[sse_cursor..].trim_end_matches('\r');
        if !tail.is_empty() {
            page_scripts::apply_sse_line(tail, &mut parsed);
            emit_parsed_deltas(
                app,
                chat_id,
                &parsed,
                &mut emitted_thinking,
                &mut emitted_content,
                &captured_session_id,
            );
        }
    }

    if finished {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let state = eval_on(cdp, session_id, PAGE_STATE).await.unwrap_or(Value::Null);
    if captured_session_id.is_none() {
        captured_session_id = state
            .get("sessionId")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
    }
    let captcha = state
        .get("hcaptcha")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        > 0;
    let modal = state
        .get("modal")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let suspended = state
        .get("suspended")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let send_failed = state
        .get("sendFailed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let signed_out = state
        .get("signedOut")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let ok = tapped && !parsed.content.is_empty();
    let challenge_required = raw_sse.contains("CHALLENGE_REQUIRED")
        || raw_sse.contains("\"hcaptcha\"")
        || raw_sse.contains("h-captcha");
    let captcha = captcha || challenge_required;
    if captcha && !ok {
        let _ = app.emit("chat:captcha", json!({ "chatId": chat_id }));
    }
    let generated_title = if ok {
        eval_on(cdp, session_id, CHAT_TITLE_EXPR)
            .await
            .ok()
            .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let error = if ok {
        None
    } else if cancel_flag.load(Ordering::Relaxed) {
        Some("Остановлено пользователем.".to_string())
    } else if suspended {
        Some("Аккаунт заблокирован DeepSeek.".to_string())
    } else if signed_out {
        Some(SESSION_EXPIRED_MSG.to_string())
    } else if captcha {
        Some("DeepSeek требует проверку hCaptcha. Пройдите её в открывшемся окне проверки.".to_string())
    } else if send_failed {
        Some("Требуется подтверждение в окне браузера. Нажмите «Открыть окно», пройдите проверку и повторите.".to_string())
    } else if modal {
        Some("На странице открыто окно подтверждения. Нажмите «Открыть окно», подтвердите и повторите.".to_string())
    } else if !tapped {
        Some("Не удалось отправить запрос. Проверьте вход в аккаунт через «Открыть окно».".to_string())
    } else {
        Some("Пустой ответ от сервера.".to_string())
    };

    write_send_log(
        chat_id,
        &format!(
            "ok={ok} tapped={tapped} pow={pow_seen} fallback={clicked_fallback} finished={finished} \
             content={} thinking={} captcha={captcha} modal={modal} \
             suspended={suspended} send_failed={send_failed} signed_out={signed_out} \
             toggles={toggle_state}\nerror={error:?}",
            parsed.content.len(),
            parsed.thinking.len()
        ),
    );

    Ok(SendResult {
        ok,
        answer: parsed.content,
        thinking: parsed.thinking,
        deepseek_session_id: captured_session_id,
        generated_title,
        captcha,
        suspended,
        send_failed,
        error,
        usage: Some(UsageInfo {
            token_usage: parsed.token_usage,
            input_tokens: parsed.input_tokens,
            output_tokens: parsed.output_tokens,
            context_progress: parsed.context_progress,
            elapsed_ms: match (generation_started_at, generation_ended_at) {
                // Точное время генерации: от первого ответа модели до конца
                // потока (без учёта пост-обработки страницы).
                (Some(started), Some(ended)) => {
                    ended.saturating_duration_since(started).as_millis() as u64
                }
                (Some(started), None) => started.elapsed().as_millis() as u64,
                _ => 0,
            },
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::{browser_brand_display, clean_brand_list, login_completed};
    use serde_json::json;

    #[test]
    fn sign_in_page_is_not_a_successful_login() {
        // DeepSeek оставляет userToken и на странице входа — успехом это
        // считаться не может.
        assert!(!login_completed(true, false));
        assert!(!login_completed(true, true));
    }

    #[test]
    fn chat_with_composer_means_logged_in() {
        assert!(login_completed(false, true));
        // Чат без поля ввода (например, модальное окно) — ещё не вход.
        assert!(!login_completed(false, false));
    }

    #[test]
    fn cleans_headless_brand_keeping_grease_and_browser() {
        assert_eq!(browser_brand_display("brave"), "Brave");
        assert_eq!(browser_brand_display("edge"), "Microsoft Edge");
        let raw = json!([
            { "brand": "HeadlessChrome", "version": "131" },
            { "brand": "Chromium", "version": "131" },
            { "brand": "Not_A Brand", "version": "24" }
        ]);
        let cleaned = clean_brand_list(&raw, "Brave").unwrap();
        let arr = cleaned.as_array().unwrap();
        assert_eq!(arr[0]["brand"], "Brave");
        assert_eq!(arr[1]["brand"], "Chromium");
        assert_eq!(arr[2]["brand"], "Not_A Brand");
        assert_eq!(arr[2]["version"], "24");
    }
}
