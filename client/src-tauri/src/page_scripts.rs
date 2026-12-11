use serde_json::Value;
use std::collections::HashMap;

pub const CHAT_URL: &str = "https://chat.deepseek.com/";
pub const BINDING: &str = "__duTap";

/// Request/SSE tap injected before page scripts execute.
pub fn build_document_start_script(binding: &str) -> String {
    let binding_json = serde_json::to_string(binding).unwrap_or_else(|_| "\"__duTap\"".to_string());
    format!(
        r#"(() => {{
  const BINDING = {binding_json};
  const send = (kind, data) => {{
    try {{ window[BINDING](JSON.stringify({{ kind, data }})); }} catch (err) {{}}
  }};
  if (window.__duTapInstalled) return;
  window.__duTapInstalled = true;

  const isCompletion = (url) => String(url || '').indexOf('chat/completion') !== -1;

  const tryExtractSession = (bodyText) => {{
    if (!bodyText || typeof bodyText !== 'string') return;
    try {{
      const parsed = JSON.parse(bodyText);
      if (parsed && parsed.chat_session_id) {{
        send('session-id', {{ id: String(parsed.chat_session_id) }});
      }}
    }} catch (e) {{}}
  }};

  if (typeof window.fetch === 'function') {{
    const originalFetch = window.fetch;
    window.fetch = function (input, init) {{
      const url = typeof input === 'string' ? input : (input && input.url) || '';
      const promise = originalFetch.apply(this, arguments);
      if (!isCompletion(url)) return promise;
      window.__duStreamDone = false;
      if (init && typeof init.body === 'string') tryExtractSession(init.body);
      send('fetch-request', {{ url }});
      return promise.then((response) => {{
        send('fetch-response', {{ status: response.status, type: response.headers.get('content-type') || '' }});
        try {{
          const reader = response.clone().body.getReader();
          const decoder = new TextDecoder();
          (async () => {{
            try {{
              for (;;) {{
                const step = await reader.read();
                if (step.done) break;
                send('chunk', decoder.decode(step.value, {{ stream: true }}));
              }}
              const tail = decoder.decode();
              if (tail) send('chunk', tail);
              window.__duStreamDone = true;
              send('stream-end', {{}});
            }} catch (err) {{
              window.__duStreamDone = true;
              send('tap-error', String(err));
              send('stream-end', {{}});
            }}
          }})();
        }} catch (err) {{
          window.__duStreamDone = true;
          send('tap-error', String(err));
          send('stream-end', {{}});
        }}
        return response;
      }}, (err) => {{
        window.__duStreamDone = true;
        send('tap-error', String(err));
        send('stream-end', {{}});
        throw err;
      }});
    }};
  }}

  const XHR = window.XMLHttpRequest;
  if (XHR) {{
    const originalOpen = XHR.prototype.open;
    const originalSend = XHR.prototype.send;
    XHR.prototype.open = function (method, url) {{
      this.__duUrl = url;
      return originalOpen.apply(this, arguments);
    }};
    XHR.prototype.send = function (body) {{
      const url = String(this.__duUrl || '');
      if (!isCompletion(url)) return originalSend.apply(this, arguments);
      window.__duStreamDone = false;
      if (typeof body === 'string') tryExtractSession(body);
      send('xhr-request', {{ url, mode: this.responseType || 'text' }});
      this.__duSeen = 0;
      const flush = () => {{
        let text = '';
        try {{ text = this.responseText || ''; }} catch (err) {{ return; }}
        if (text.length > this.__duSeen) {{
          send('chunk', text.slice(this.__duSeen));
          this.__duSeen = text.length;
        }}
      }};
      this.addEventListener('progress', flush);
      this.addEventListener('loadend', () => {{
        flush();
        window.__duStreamDone = true;
        send('xhr-response', {{ status: this.status }});
        send('stream-end', {{}});
      }});
      return originalSend.apply(this, arguments);
    }};
  }}
}})();"#
    )
}

pub const BROWSER_FINGERPRINT_EXPR: &str = r#"(async () => {
  const langs = Array.isArray(navigator.languages) && navigator.languages.length
    ? navigator.languages.join(',')
    : (navigator.language || 'ru-RU,ru,en-US,en');
  const out = {
    ua: navigator.userAgent || '',
    platform: navigator.platform || '',
    langs,
    meta: null
  };
  const uad = navigator.userAgentData;
  if (uad && typeof uad.getHighEntropyValues === 'function') {
    try {
      const hi = await uad.getHighEntropyValues([
        'architecture', 'bitness', 'fullVersionList', 'model', 'platform', 'platformVersion', 'wow64'
      ]);
      out.meta = {
        brands: Array.isArray(uad.brands) ? uad.brands : [],
        fullVersionList: Array.isArray(hi.fullVersionList) ? hi.fullVersionList : [],
        fullVersion: hi.uaFullVersion || '',
        platform: hi.platform || '',
        platformVersion: hi.platformVersion || '',
        architecture: hi.architecture || '',
        model: hi.model || '',
        mobile: !!uad.mobile,
        bitness: hi.bitness || '',
        wow64: !!hi.wow64
      };
    } catch (e) {}
  }
  return out;
})()"#;

pub const FIND_INPUT: &str = r#"(() => {
  const visible = (el) => {
    const rect = el.getBoundingClientRect();
    return rect.width > 40 && rect.height > 10;
  };
  const areas = Array.from(document.querySelectorAll('textarea, [contenteditable="true"]')).filter(visible);
  if (areas.length) {
    const el = areas[areas.length - 1];
    return { kind: el.tagName === 'TEXTAREA' ? 'textarea' : 'contenteditable' };
  }
  return { kind: null };
})()"#;

pub const FOCUS_AND_COUNT: &str = r#"(() => {
  const visible = (el) => { const r = el.getBoundingClientRect(); return r.width > 40 && r.height > 10; };
  const areas = Array.from(document.querySelectorAll('textarea, [contenteditable="true"]')).filter(visible);
  if (!areas.length) return { found: false };
  const el = areas[areas.length - 1];
  const r = el.getBoundingClientRect();
  el.focus();
  const rect = { x: r.left, y: r.top, width: r.width, height: r.height };
  if (el.tagName === 'TEXTAREA') {
    try { el.setSelectionRange(el.value.length, el.value.length); } catch (err) {}
    return { found: true, length: el.value.length, rect };
  }
  return { found: true, length: (el.textContent || '').length, rect };
})()"#;

pub const READ_INPUT: &str = r#"(() => {
  const visible = (el) => { const r = el.getBoundingClientRect(); return r.width > 40 && r.height > 10; };
  const areas = Array.from(document.querySelectorAll('textarea, [contenteditable="true"]')).filter(visible);
  if (!areas.length) return { found: false, length: 0 };
  const el = areas[areas.length - 1];
  const text = el.tagName === 'TEXTAREA' ? el.value : (el.textContent || '');
  return { found: true, length: text.length };
})()"#;

pub fn set_text_expression(text: &str) -> String {
    let text_json = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(() => {{
  const visible = (el) => {{ const r = el.getBoundingClientRect(); return r.width > 40 && r.height > 10; }};
  const areas = Array.from(document.querySelectorAll('textarea, [contenteditable="true"]')).filter(visible);
  if (!areas.length) return {{ ok: false }};
  const el = areas[areas.length - 1];
  el.focus();
  const text = {text_json};
  if (el.tagName === 'TEXTAREA') {{
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    setter.call(el, text);
    el.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: text, inputType: 'insertText' }}));
    return {{ ok: true, length: el.value.length }};
  }}
  el.textContent = text;
  el.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: text, inputType: 'insertText' }}));
  return {{ ok: true, length: (el.textContent || '').length }};
}})()"#
    )
}

pub const CLICK_SEND: &str = r#"(() => {
  const visible = (el) => { const r = el.getBoundingClientRect(); return r.width > 4 && r.height > 4; };
  const enabled = (el) => !el.disabled && el.getAttribute('aria-disabled') !== 'true';
  const composer = document.querySelector('textarea, [contenteditable="true"]');
  const text = composer ? ('value' in composer ? composer.value : composer.innerText || composer.textContent || '') : '';
  if (!String(text).trim()) return { clicked: false, reason: 'empty-composer' };
  const all = Array.from(document.querySelectorAll('button, [role="button"]')).filter(visible);
  const generating = all.some((el) => /stop|останов|прервать/i.test(
    (el.getAttribute('aria-label') || '') + ' ' + (el.textContent || '') + ' ' + (el.getAttribute('data-testid') || '')
  ));
  if (generating) return { clicked: false, reason: 'already-generating' };
  const strict = all.filter((el) => /send|отправ|submit/i.test(
    (el.getAttribute('aria-label') || '') + ' ' + (el.className || '') + ' ' + (el.getAttribute('data-testid') || '')
  ));
  const target = strict.find(enabled);
  if (!target) return { clicked: false, reason: 'send-button-unavailable' };
  target.click();
  return { clicked: true };
})()"#;

pub const CLICK_STOP: &str = r#"(() => {
  const visible = (el) => { const r = el.getBoundingClientRect(); return r.width > 4 && r.height > 4; };
  const all = Array.from(document.querySelectorAll('button, [role="button"]')).filter(visible);
  const target = all.find((el) => /stop|останов|прерв/i.test(
    (el.getAttribute('aria-label') || '') + ' ' + (el.className || '') + ' ' + (el.getAttribute('data-testid') || '')
  ));
  if (!target) return false;
  target.click();
  return true;
})()"#;

pub const ALERT_STATE: &str = r#"(() => {
  const text = (document.body ? document.body.innerText : '' || '').replace(/\s+/g, ' ');
  const re = /suspended until|violation of user policies|account has been suspended|заблокирован/i;
  const match = text.match(/([^.]*(suspended until|violation of user policies|account has been suspended|заблокирован)[^.]*)/i);
  const path = (location.pathname || '');
  const hasComposer = !!document.querySelector('textarea, [contenteditable="true"]');
  // Считаем разлогином только явную страницу входа. Поле пароля берём в расчёт
  // лишь тогда, когда поля ввода чата нет — иначе спрятанная форма входа
  // на авторизованной странице дала бы ложное срабатывание.
  const signedOut = /^\/(sign[_-]?in|login|signup|register)/i.test(path)
    || (!hasComposer && !!document.querySelector('input[type="password"]'));
  return {
    suspended: re.test(text),
    reason: match ? match[0].trim().slice(0, 200) : '',
    signedOut: signedOut
  };
})()"#;

pub const PAGE_STATE: &str = r#"(() => {
  const text = (document.body ? document.body.innerText : '') || '';
  const m = location.pathname.match(/\/s\/([a-zA-Z0-9_-]+)/);
  const path = (location.pathname || '');
  const hasComposer = !!document.querySelector('textarea, [contenteditable="true"]');
  const signedOut = /^\/(sign[_-]?in|login|signup|register)/i.test(path)
    || (!hasComposer && !!document.querySelector('input[type="password"]'));
  return {
    url: location.href,
    sessionId: m ? m[1] : null,
    hcaptcha: document.querySelectorAll('iframe[src*="hcaptcha"]').length,
    modal: /when were you born|age verification|подтвердите возраст/i.test(text) || !!document.querySelector('[role="dialog"], .ds-modal'),
    sendFailed: /send failed|try again later|отправка не удалась/i.test(text),
    suspended: /suspended until|violation of user policies|account has been suspended|заблокирован/i.test(text),
    signedOut: signedOut,
    composer: hasComposer
  };
})()"#;

pub const CAPTCHA_STATE: &str = r#"(() => {
  const frames = Array.from(document.querySelectorAll(
    'iframe[src*="hcaptcha" i], iframe[title*="hcaptcha" i], iframe[title*="captcha" i]'
  ));
  const visible = frames.filter((el) => {
    const r = el.getBoundingClientRect();
    const style = getComputedStyle(el);
    return r.width > 40 && r.height > 20 && style.visibility !== 'hidden' && style.display !== 'none';
  });
  const text = (document.body ? document.body.innerText : '') || '';
  const textChallenge = /verify you are human|please verify|are you a robot|подтвердите, что вы человек|я не робот|пройдите проверку/i.test(text);
  return {
    url: location.href,
    frames: frames.length,
    visibleFrames: visible.length,
    textChallenge,
    challenge: textChallenge || visible.length > 0
  };
})()"#;

pub const LOGIN_STATE: &str = r#"(() => {
  const path = (location.pathname || '');
  const hasComposer = !!document.querySelector('textarea, [contenteditable="true"]');
  const signedOut = /^\/(sign[_-]?in|login|signup|register)/i.test(path)
    || (!hasComposer && !!document.querySelector('input[type="password"]'));
  let tokenLen = 0;
  try {
    const raw = localStorage.getItem('userToken');
    if (raw) {
      if (raw.startsWith('{')) {
        const parsed = JSON.parse(raw);
        tokenLen = String(parsed.value || parsed.token || parsed.userToken || '').length;
      } else {
        tokenLen = raw.length;
      }
    }
  } catch (e) {
    tokenLen = 0;
  }
  return {
    url: location.href,
    signedOut: signedOut,
    composer: hasComposer,
    tokenLen: tokenLen
  };
})()"#;

pub const CHAT_TITLE_EXPR: &str = r#"(() => {
  const m = location.pathname.match(/\/s\/([a-zA-Z0-9_-]+)/);
  const sid = m ? m[1] : null;
  if (sid) {
    const link = document.querySelector('a[href*="' + sid + '"]');
    const linkText = link ? (link.innerText || '').trim() : '';
    if (linkText) return linkText;
  }
  const dt = (document.title || '').trim();
  const cleaned = dt.replace(/\s*-\s*DeepSeek$/i, '').trim();
  if (!cleaned || /^DeepSeek$/i.test(cleaned) || /В неизвестность|Into the Unknown/i.test(cleaned)) {
    return null;
  }
  return cleaned;
})()"#;

pub fn ready_state_expression(binding: &str) -> String {
    let binding_json = serde_json::to_string(binding).unwrap_or_else(|_| "\"__duTap\"".to_string());
    format!(
        r#"(() => {{
  let href = '';
  try {{ href = location.href; }} catch (err) {{}}
  const m = location.pathname.match(/\/s\/([a-zA-Z0-9_-]+)/);
  return {{
    href,
    sessionId: m ? m[1] : null,
    tapped: typeof window[{binding_json}] === 'function',
    composer: !!document.querySelector('textarea, [contenteditable="true"]')
  }};
}})()"#
    )
}

/// Attempts an in-page React Router navigation without reloading the whole SPA.
pub fn soft_navigate_expression(target_session: Option<&str>) -> String {
    match target_session {
        Some(sid) => {
            let sid_json = serde_json::to_string(sid).unwrap_or_else(|_| "\"\"".to_string());
            format!(
                r#"(() => {{
  const sid = {sid_json};
  const link = Array.from(document.querySelectorAll('a[href]')).find((a) => (a.getAttribute('href') || '').includes(sid));
  if (!link) return false;
  link.click();
  return true;
}})()"#
            )
        }
        None => r#"(() => {
  const link = document.querySelector('a[href="/"]');
  if (link) { link.click(); return true; }
  const btns = Array.from(document.querySelectorAll('button, [role="button"], div[tabindex="0"]'));
  const target = btns.find((el) => /^(new chat|новый чат)$/i.test((el.textContent || '').trim()));
  if (!target) return false;
  target.click();
  return true;
})()"#
            .to_string(),
    }
}

/// Syncs DeepSeek's native DeepThink and Search toggle buttons with requested flags.
pub fn sync_toggles_expression(thinking: bool, search: bool) -> String {
    format!(
        r#"(() => {{
  const toggles = Array.from(document.querySelectorAll('.ds-toggle-button, [role="button"][aria-pressed], button[aria-pressed]'));
  const findBtn = (re) => toggles.find((el) => re.test((el.textContent || '') + ' ' + (el.getAttribute('aria-label') || '')));
  const isPressed = (el) => el.getAttribute('aria-pressed') === 'true' || el.classList.contains('ds-toggle-button--selected');
  const setPressed = (el, want) => {{
    for (let i = 0; i < 3 && isPressed(el) !== want; i++) el.click();
    return isPressed(el);
  }};
  const named = Array.from(document.querySelectorAll('.ds-toggle-button'));
  const thinkBtn = findBtn(/deepthink|глубок|r1|размышл/i) || (named.length === 2 ? named[0] : null);
  const searchBtn = findBtn(/search|поиск/i) || (named.length === 2 ? named[1] : null);
  const out = {{ thinkingFound: !!thinkBtn, searchFound: !!searchBtn, thinking: null, search: null }};
  if (thinkBtn) out.thinking = setPressed(thinkBtn, {thinking});
  if (searchBtn) out.search = setPressed(searchBtn, {search});
  return out;
}})()"#
    )
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ParsedAnswer {
    pub thinking: String,
    pub content: String,
    pub session_id: Option<String>,
    pub done: bool,
    /// Всего токенов за ход (`accumulated_token_usage`).
    pub token_usage: u64,
    /// Входных токенов (prompt + кэш).
    pub input_tokens: u64,
    /// Выходных токенов (сгенерированный ответ).
    pub output_tokens: u64,
    /// Доля занятого контекстного окна, 0..1 (`footer.progress`).
    pub context_progress: f64,
    fragment_thinking: HashMap<String, bool>,
    active_thinking: Option<bool>,
}

/// Разбирает «2,304 tokens» в число.
fn parse_token_quantity(value: &Value) -> u64 {
    let Some(text) = value.as_str() else {
        return 0;
    };
    let digits: String = text
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u64>().unwrap_or(0)
}

/// Достаёт расход токенов и заполненность контекста из `usage_breakdown`.
///
/// Формат DeepSeek:
/// ```json
/// {"p":"usage_breakdown","v":{"sections":[{"items":[{"title":"Input","quantity":"2,304 tokens"},
///   {"title":"Output","quantity":"44 tokens"}]}],
///   "footer":{"text":"Context usage as of this turn: 0%","progress":0.0034}}}
/// ```
fn apply_usage_breakdown(state: &mut ParsedAnswer, value: &Value) {
    let Some(obj) = value.as_object() else {
        return;
    };

    if let Some(sections) = obj.get("sections").and_then(|s| s.as_array()) {
        for section in sections {
            let Some(items) = section.get("items").and_then(|i| i.as_array()) else {
                continue;
            };
            for item in items {
                let title = item.get("title").and_then(|t| t.as_str()).unwrap_or("");
                let quantity = item.get("quantity").unwrap_or(&Value::Null);
                match title {
                    "Input" => state.input_tokens = parse_token_quantity(quantity),
                    "Output" => state.output_tokens = parse_token_quantity(quantity),
                    _ => {}
                }
            }
        }
    }

    if let Some(progress) = obj
        .get("footer")
        .and_then(|f| f.get("progress"))
        .and_then(|p| p.as_f64())
    {
        state.context_progress = progress;
    }
}

fn fragment_kind(kind: &str) -> Option<bool> {
    match kind.to_ascii_uppercase().as_str() {
        "THINK" | "THINKING" => Some(true),
        "RESPONSE" | "REQUEST" => Some(false),
        _ => None,
    }
}

fn apply_fragment(state: &mut ParsedAnswer, idx: usize, fragment: &Value) {
    let kind = fragment.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let text = fragment
        .get("content")
        .and_then(|c| c.as_str())
        .unwrap_or("");
    let mut is_thinking = state.active_thinking.unwrap_or(false);

    if let Some(flag) = fragment_kind(kind) {
        is_thinking = flag;
        state.active_thinking = Some(flag);
        state
            .fragment_thinking
            .insert(format!("response/fragments/{}/content", idx), flag);
        state
            .fragment_thinking
            .insert("response/fragments/-1/content".to_string(), flag);
    } else if let Some(flag) = state
        .fragment_thinking
        .get(&format!("response/fragments/{}/content", idx))
    {
        is_thinking = *flag;
        state.active_thinking = Some(*flag);
    }

    if !text.is_empty() {
        if is_thinking {
            state.thinking.push_str(text);
        } else {
            state.content.push_str(text);
        }
    }
}

fn collect_event(state: &mut ParsedAnswer, event: &Value, inherited_path: &str) {
    let Some(obj) = event.as_object() else {
        return;
    };
    if state.session_id.is_none() {
        if let Some(sid) = obj.get("chat_session_id").and_then(|v| v.as_str()) {
            if !sid.is_empty() {
                state.session_id = Some(sid.to_string());
            }
        }
    }

    let path = obj.get("p").and_then(|v| v.as_str()).unwrap_or(inherited_path);
    let Some(v) = obj.get("v") else {
        return;
    };

    if obj.get("o").and_then(|o| o.as_str()) == Some("BATCH") {
        if let Some(arr) = v.as_array() {
            for item in arr {
                let item_path = item.get("p").and_then(|p| p.as_str()).unwrap_or(path);
                collect_event(state, item, item_path);
            }
        }
        return;
    }

    if path.contains("status") {
        if let Some(s) = v.as_str() {
            if s.eq_ignore_ascii_case("FINISHED") {
                state.done = true;
            }
        }
        return;
    }
    if path == "response/search" {
        return;
    }

    // Расход токенов и заполненность контекстного окна.
    if path == "accumulated_token_usage" {
        if let Some(total) = v.as_u64() {
            state.token_usage = total;
        }
        return;
    }
    if path == "usage_breakdown" {
        apply_usage_breakdown(state, v);
        return;
    }

    // Full response snapshot: fragments carry their own THINK/RESPONSE type.
    if let Some(resp) = v.get("response") {
        if state.session_id.is_none() {
            if let Some(sid) = resp.get("chat_session_id").and_then(|s| s.as_str()) {
                if !sid.is_empty() {
                    state.session_id = Some(sid.to_string());
                }
            }
        }
        if let Some(fragments) = resp.get("fragments").and_then(|f| f.as_array()) {
            for (idx, fragment) in fragments.iter().enumerate() {
                apply_fragment(state, idx, fragment);
            }
        }
        if let Some(total) = resp.get("accumulated_token_usage").and_then(|v| v.as_u64()) {
            state.token_usage = total;
        }
        return;
    }

    // New fragment appended to the response.
    if path == "response/fragments" {
        if let Some(arr) = v.as_array() {
            for fragment in arr {
                let idx = fragment
                    .get("id")
                    .and_then(|i| i.as_u64())
                    .map(|i| i as usize)
                    .unwrap_or(0);
                apply_fragment(state, idx, fragment);
            }
        }
        return;
    }

    if let Some(text) = v.as_str() {
        if text.is_empty() {
            return;
        }
        let path_thinking = if path.contains("thinking") {
            true
        } else if path.contains("fragments") && path.ends_with("/content") {
            state
                .fragment_thinking
                .get(path)
                .copied()
                .unwrap_or(false)
        } else if path.is_empty() {
            // Bare token deltas continue whichever fragment is active.
            state.active_thinking.unwrap_or(false)
        } else {
            false
        };
        if !path.is_empty() {
            state.active_thinking = Some(path_thinking);
        }
        if path_thinking {
            state.thinking.push_str(text);
        } else {
            state.content.push_str(text);
        }
    }
}

pub fn apply_sse_line(line: &str, state: &mut ParsedAnswer) {
    let Some(rest) = line.strip_prefix("data:") else {
        return;
    };
    let body = rest.trim();
    if body.is_empty() {
        return;
    }
    if body == "[DONE]" {
        state.done = true;
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return;
    };
    collect_event(state, &val, "");
}

#[cfg(test)]
pub fn extract_answer(raw: &str) -> ParsedAnswer {
    let mut state = ParsedAnswer::default();
    for line in raw.lines() {
        apply_sse_line(line, &mut state);
    }
    state
}

#[cfg(test)]
mod tests {
    use super::extract_answer;

    #[test]
    fn parses_fragments_and_plain_deltas() {
        let sse = concat!(
            "data: {\"v\":{\"response\":{\"fragments\":[{\"type\":\"THINK\",\"content\":\"step1\"}]}}}\n",
            "data: {\"p\":\"response/thinking_content\",\"v\":\" step2\"}\n",
            "data: {\"o\":\"BATCH\",\"v\":[{\"p\":\"response/content\",\"v\":\"Hello\"},{\"p\":\"response/status\",\"v\":\"FINISHED\"}]}\n",
            "data: {\"p\":\"response/content\",\"v\":\" world\"}\n",
            "data: [DONE]\n"
        );
        let parsed = extract_answer(sse);
        assert_eq!(parsed.thinking, "step1 step2");
        assert_eq!(parsed.content, "Hello world");
        assert!(parsed.done);
    }

    #[test]
    fn routes_fragment_deltas_and_bare_appends_by_active_fragment() {
        let sse = concat!(
            "data: {\"v\":{\"response\":{\"fragments\":[{\"type\":\"THINK\",\"content\":\"думаю\"}]}}}\n",
            "data: {\"p\":\"response/fragments/-1/content\",\"o\":\"APPEND\",\"v\":\" дальше\"}\n",
            "data: {\"v\":\" ещё\"}\n",
            "data: {\"v\":{\"response\":{\"fragments\":[{\"type\":\"RESPONSE\",\"content\":\"Ответ\"}]}}}\n",
            "data: {\"p\":\"response/fragments/-1/content\",\"o\":\"APPEND\",\"v\":\" готов\"}\n",
            "data: {\"v\":\"!\"}\n"
        );
        let parsed = extract_answer(sse);
        assert_eq!(parsed.thinking, "думаю дальше ещё");
        assert_eq!(parsed.content, "Ответ готов!");
    }

    #[test]
    fn toggles_target_deepseek_toggle_buttons() {
        let expr = super::sync_toggles_expression(true, false);
        assert!(expr.contains(".ds-toggle-button"));
        assert!(expr.contains("aria-pressed"));
        assert!(expr.contains("setPressed(thinkBtn, true)"));
        assert!(expr.contains("setPressed(searchBtn, false)"));
    }

    #[test]
    fn detects_signed_out_state() {
        for expr in [super::PAGE_STATE, super::ALERT_STATE] {
            assert!(expr.contains("signedOut"), "нет признака разлогина");
            assert!(expr.contains("sign[_-]?in"), "нет проверки страницы входа");
            // Поле пароля засчитывается только когда поля ввода чата нет,
            // иначе спрятанная форма даёт ложное срабатывание.
            assert!(
                expr.contains("!hasComposer &&"),
                "пароль проверяется без учёта поля ввода"
            );
        }
    }

    #[test]
    fn parses_token_usage_and_context_progress() {
        // Реальные события DeepSeek: снимок ответа и итоговый usage_breakdown.
        let sse = concat!(
            "data: {\"v\":{\"response\":{\"accumulated_token_usage\":2405,\"fragments\":[{\"type\":\"RESPONSE\",\"content\":\"Hi\"}]}}}\n",
            "data: {\"p\":\"response/content\",\"o\":\"APPEND\",\"v\":\" there\"}\n",
            "data: {\"p\":\"accumulated_token_usage\",\"v\":3466}\n",
            "data: {\"p\":\"usage_breakdown\",\"v\":{\"sections\":[{\"items\":[{\"title\":\"Input\",\"quantity\":\"2,304 tokens\"},{\"title\":\"Output\",\"quantity\":\"44 tokens\"}]}],\"footer\":{\"text\":\"Context usage as of this turn: 34%\",\"progress\":0.3412}}}\n"
        );
        let parsed = extract_answer(sse);
        assert_eq!(parsed.content, "Hi there");
        assert_eq!(parsed.token_usage, 3466);
        assert_eq!(parsed.input_tokens, 2304);
        assert_eq!(parsed.output_tokens, 44);
        assert!((parsed.context_progress - 0.3412).abs() < 1e-9);
    }
}
