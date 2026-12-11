//! Разбор DSML-разметки DeepSeek.
//!
//! DeepSeek отдаёт вызовы инструментов не только в fenced-блоке ```json:tool,
//! но и в нативной разметке DSML. Написание тегов нестабильно:
//!
//! ```text
//! <｜｜DSML｜｜ calls>     полноширинные разделители (U+FF5C)
//! <|DSML||calls>           ASCII-разделители
//! < | | DSML | | calls>    разделители с пробелами
//! <｜DSML｜calls>           по одному разделителю
//! ```
//!
//! Имя контейнера тоже гуляет: `calls` / `function_calls` / `tool_calls`.
//! Внутри бывает либо обычный инструмент с тегами `<parameter>`, либо
//! `invoke name="json:tool"`, где тело — готовый JSON-объект вызова.
//!
//! Модуль самодостаточен: зависит только от `serde_json`, без регулярных выражений.

use serde_json::{Map, Value};

/// Разобранный вызов инструмента.
#[derive(Debug, Clone, PartialEq)]
pub struct DsmlCall {
    pub tool: String,
    pub args: Value,
}

/// Полноширинный разделитель `｜`.
const FULLWIDTH_BAR: &str = "｜";

/// Приводит любой вариант написания DSML-тегов к каноническому виду
/// `<|DSML||name ...>` / `</|DSML||name>`.
///
/// Голова тега: необязательные пробелы, необязательный `/`, один или несколько
/// разделителей (`|` или `｜`), `DSML`, снова разделители. Пробелы между
/// разделителями допустимы.
pub fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;

    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(end) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let inner = &after[1..end];
        match dsml_head_len(inner) {
            Some(head) => {
                let closing = inner.trim_start().starts_with('/');
                out.push('<');
                if closing {
                    out.push('/');
                }
                out.push_str("|DSML||");
                out.push_str(&inner[head..]);
                out.push('>');
            }
            None => out.push_str(&after[..end + 1]),
        }
        rest = &after[end + 1..];
    }

    out.push_str(rest);
    out
}

/// Длина головы DSML-тега внутри `inner` (в байтах) либо `None`.
fn dsml_head_len(inner: &str) -> Option<usize> {
    let bytes = inner.as_bytes();
    let mut i = 0usize;

    let skip_ws = |i: &mut usize| {
        while *i < bytes.len() && (bytes[*i] as char).is_whitespace() {
            *i += 1;
        }
    };

    skip_ws(&mut i);
    if i < bytes.len() && bytes[i] == b'/' {
        i += 1;
    }
    skip_ws(&mut i);

    if skip_separators(inner, &mut i) == 0 {
        return None;
    }

    let tail = &inner[i..];
    if tail.len() < 4 || !tail.is_char_boundary(4) || !tail[..4].eq_ignore_ascii_case("DSML") {
        return None;
    }
    i += 4;
    skip_ws(&mut i);

    if skip_separators(inner, &mut i) == 0 {
        return None;
    }

    Some(i)
}

/// Пропускает разделители (`|` или `｜`) с необязательными пробелами.
/// Возвращает, сколько разделителей пропущено.
fn skip_separators(text: &str, i: &mut usize) -> usize {
    let bytes = text.as_bytes();
    let mut count = 0usize;
    loop {
        if *i < bytes.len() && bytes[*i] == b'|' {
            *i += 1;
        } else if text[*i..].starts_with(FULLWIDTH_BAR) {
            *i += FULLWIDTH_BAR.len();
        } else {
            break;
        }
        count += 1;
        while *i < bytes.len() && (bytes[*i] as char).is_whitespace() {
            *i += 1;
        }
    }
    count
}

/// Ищет подстроку без учёта регистра.
fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let hay = haystack.to_ascii_lowercase();
    let pat = needle.to_ascii_lowercase();
    hay.find(&pat)
}

/// Читает атрибуты вида `name="value"` / `name='value'` / `name=value`.
fn parse_attributes(source: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = source.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        // Ищем начало имени атрибута.
        let start = i;
        while i < bytes.len() && (bytes[i] as char).is_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && ((bytes[i] as char).is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
        {
            i += 1;
        }
        if i == name_start {
            i = start + 1;
            continue;
        }
        let name = source[name_start..i].to_ascii_lowercase();

        let mut j = i;
        while j < bytes.len() && (bytes[j] as char).is_whitespace() {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b'=' {
            continue;
        }
        j += 1;
        while j < bytes.len() && (bytes[j] as char).is_whitespace() {
            j += 1;
        }
        if j >= bytes.len() {
            break;
        }

        let value = match bytes[j] {
            b'"' | b'\'' => {
                let quote = bytes[j];
                j += 1;
                let value_start = j;
                while j < bytes.len() && bytes[j] != quote {
                    j += 1;
                }
                let value = source[value_start..j].to_string();
                if j < bytes.len() {
                    j += 1;
                }
                value
            }
            _ => {
                let value_start = j;
                while j < bytes.len()
                    && !(bytes[j] as char).is_whitespace()
                    && bytes[j] != b'>'
                    && bytes[j] != b'"'
                    && bytes[j] != b'\''
                {
                    j += 1;
                }
                source[value_start..j].to_string()
            }
        };

        attrs.push((name, value));
        i = j;
    }

    attrs
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Значение параметра: `string="true"` — сырой текст, иначе пробуем JSON.
fn argument_value(raw: &str, is_string: bool) -> Value {
    if is_string {
        // Убираем только перевод строки, которым отформатирован блок.
        let mut text = raw;
        if let Some(rest) = text.strip_prefix("\r\n") {
            text = rest;
        } else if let Some(rest) = text.strip_prefix('\n') {
            text = rest;
        }
        if let Some(rest) = text.strip_suffix("\r\n") {
            text = rest;
        } else if let Some(rest) = text.strip_suffix('\n') {
            text = rest;
        }
        return Value::String(text.to_string());
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Value::String(String::new());
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(value) => value,
        Err(_) => Value::String(raw.to_string()),
    }
}

/// Убирает из тела вызова теги параметров (включая «висячий» закрывающий).
fn strip_parameter_tags(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;

    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(end) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let inner = &after[1..end];
        let is_parameter = {
            let trimmed = inner.trim_start();
            let trimmed = trimmed.strip_prefix('/').unwrap_or(trimmed).trim_start();
            let lowered = trimmed.to_ascii_lowercase();
            lowered.starts_with("|dsml||parameter")
        };
        if !is_parameter {
            out.push_str(&after[..end + 1]);
        }
        rest = &after[end + 1..];
    }

    out.push_str(rest);
    out
}

/// Разбирает теги `<parameter>` тела вызова в карту аргументов.
fn parse_parameters(body: &str) -> Map<String, Value> {
    let mut params = Map::new();
    let lower = body.to_ascii_lowercase();
    let mut cursor = 0usize;

    while let Some(rel) = lower[cursor..].find("<|dsml||parameter") {
        let start = cursor + rel;
        let after_open = start + "<|dsml||parameter".len();
        if after_open < lower.len() {
            let next = lower.as_bytes()[after_open];
            if next.is_ascii_alphanumeric() || next == b'_' {
                cursor = start + 1;
                continue;
            }
        }
        let Some(attrs_end) = body[after_open..].find('>') else {
            break;
        };
        let attrs = parse_attributes(&body[after_open..after_open + attrs_end]);
        let body_start = after_open + attrs_end + 1;

        let Some(close_rel) = find_ci(&body[body_start..], "</|dsml||parameter") else {
            break;
        };
        let close = body_start + close_rel;
        let raw = &body[body_start..close];

        if let Some(name) = attr(&attrs, "name") {
            if !name.trim().is_empty() {
                let is_string = attr(&attrs, "string")
                    .map(|v| v.trim().eq_ignore_ascii_case("true"))
                    .unwrap_or(false);
                params.insert(name.trim().to_string(), argument_value(raw, is_string));
            }
        }

        cursor = close + "</|dsml||parameter".len();
    }

    params
}

/// Приводит JSON-объект вызова к виду { tool, args }.
fn call_from_json(parsed: &Value) -> Option<DsmlCall> {
    let map = parsed.as_object()?;
    let tool = map.get("tool")?.as_str()?.trim().to_ascii_lowercase();
    if tool.is_empty() {
        return None;
    }

    let mut args = Map::new();
    for (key, value) in map {
        if key == "tool" || key == "args" {
            continue;
        }
        args.insert(key.clone(), value.clone());
    }
    if let Some(nested) = map.get("args").and_then(|v| v.as_object()) {
        for (key, value) in nested {
            args.insert(key.clone(), value.clone());
        }
    }

    Some(DsmlCall {
        tool,
        args: Value::Object(args),
    })
}

/// Разбирает один `<invoke>` в вызов инструмента.
fn parse_invoke(attrs: &[(String, String)], body: &str) -> Option<DsmlCall> {
    let invoke_name = attr(attrs, "name")?.trim().to_string();
    if invoke_name.is_empty() {
        return None;
    }

    if invoke_name.eq_ignore_ascii_case("json:tool") {
        let json_body = strip_parameter_tags(body);
        if let Ok(parsed) = serde_json::from_str::<Value>(json_body.trim()) {
            if let Some(call) = call_from_json(&parsed) {
                return Some(call);
            }
        }
        // JSON может лежать внутри параметра.
        for value in parse_parameters(body).values() {
            if let Some(call) = call_from_json(value) {
                return Some(call);
            }
        }
        return None;
    }

    let mut params = parse_parameters(body);
    if params.is_empty() {
        let raw_body = strip_parameter_tags(body);
        let trimmed = raw_body.trim();
        if trimmed.starts_with('{') {
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
                for (key, value) in obj {
                    params.insert(key, value);
                }
            }
        }
    }

    Some(DsmlCall {
        tool: invoke_name.to_ascii_lowercase(),
        args: Value::Object(params),
    })
}

/// Разбирает текст ответа модели и возвращает все найденные вызовы инструментов.
pub fn parse_calls(text: &str) -> Vec<DsmlCall> {
    let source = normalize(text);
    let lower = source.to_ascii_lowercase();
    let mut calls = Vec::new();
    let mut cursor = 0usize;

    while let Some(rel) = lower[cursor..].find("<|dsml||invoke") {
        let start = cursor + rel;
        let after_open = start + "<|dsml||invoke".len();
        if after_open < lower.len() {
            let next = lower.as_bytes()[after_open];
            if next.is_ascii_alphanumeric() || next == b'_' {
                cursor = start + 1;
                continue;
            }
        }
        let Some(attrs_end) = source[after_open..].find('>') else {
            break;
        };
        let attrs = parse_attributes(&source[after_open..after_open + attrs_end]);
        let body_start = after_open + attrs_end + 1;

        let Some(close_rel) = find_ci(&source[body_start..], "</|dsml||invoke") else {
            break;
        };
        let body = &source[body_start..body_start + close_rel];

        if let Some(call) = parse_invoke(&attrs, body) {
            calls.push(call);
        }

        cursor = body_start + close_rel + "</|dsml||invoke".len();
    }

    calls
}

/// Читает DSML-тег, начиная с позиции `start` (где стоит `<|DSML||`).
/// Возвращает (закрывающий ли тег, имя тега, позиция сразу за `>`).
fn read_tag(source: &str, start: usize) -> (bool, String, usize) {
    let bytes = source.as_bytes();
    let mut i = start + "<|DSML||".len();
    let mut closing = false;
    if i < bytes.len() && bytes[i] == b'/' {
        closing = true;
        i += 1;
    }
    let name_start = i;
    while i < bytes.len() && ((bytes[i] as char).is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    let name = source[name_start..i].to_ascii_lowercase();
    let end = source[start..]
        .find('>')
        .map(|p| start + p + 1)
        .unwrap_or(source.len());
    (closing, name, end)
}

fn is_name_char(byte: Option<u8>) -> bool {
    match byte {
        Some(b) => b.is_ascii_alphanumeric() || b == b'_',
        None => false,
    }
}

/// Ищет закрывающий тег, соответствующий открытому (с учётом вложенности).
fn find_matching_close(source: &str, from: usize, name: &str) -> Option<usize> {
    let lower = source.to_ascii_lowercase();
    let open = format!("<|dsml||{name}");
    let close = format!("</|dsml||{name}");

    let mut depth = 0usize;
    let mut i = from;
    while i < source.len() {
        let next_open = lower[i..].find(&open).map(|p| i + p);
        let next_close = lower[i..].find(&close).map(|p| i + p);

        match (next_open, next_close) {
            (Some(o), Some(c)) if o <= c => {
                if is_name_char(lower.as_bytes().get(o + open.len()).copied()) {
                    i = o + 1;
                    continue;
                }
                depth += 1;
                i = o + open.len();
            }
            (_, Some(c)) => {
                if is_name_char(lower.as_bytes().get(c + close.len()).copied()) {
                    i = c + 1;
                    continue;
                }
                if depth == 0 {
                    return Some(c);
                }
                depth -= 1;
                if depth == 0 {
                    return Some(c);
                }
                i = c + close.len();
            }
            _ => break,
        }
    }

    None
}

/// Убирает DSML-разметку из текста, который показывают пользователю.
pub fn strip_markup(text: &str) -> String {
    let source = normalize(text);
    let lower = source.to_ascii_lowercase();
    let mut out = String::with_capacity(source.len());
    let mut i = 0usize;

    while i < source.len() {
        let Some(rel) = lower[i..].find("<|dsml||") else {
            out.push_str(&source[i..]);
            break;
        };
        let start = i + rel;
        out.push_str(&source[i..start]);

        let (closing, name, after_tag) = read_tag(&source, start);
        let is_block = !closing
            && (name == "calls"
                || name == "function_calls"
                || name == "tool_calls"
                || name == "invoke");

        if is_block {
            if let Some(close) = find_matching_close(&source, after_tag, &name) {
                let end = source[close..]
                    .find('>')
                    .map(|p| close + p + 1)
                    .unwrap_or(source.len());
                i = end;
                continue;
            }
        }

        i = after_tag;
    }

    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Точный ответ DeepSeek из ~/.deepupgrade-web/logs/send-last.log.
    const REAL: &str = r#"<｜｜DSML｜｜ calls>
<｜｜DSML｜｜ invoke name="json:tool">
{"tool":"read","path":"README.md","offset":1,"limit":120}
</｜｜DSML｜｜ parameter>
</｜｜DSML｜｜ invoke>
</｜｜DSML｜｜ calls>"#;

    #[test]
    fn parses_real_deepseek_payload() {
        let calls = parse_calls(REAL);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].tool, "read");
        assert_eq!(calls[0].args["path"], "README.md");
        assert_eq!(calls[0].args["offset"], 1);
        assert_eq!(calls[0].args["limit"], 120);
    }

    #[test]
    fn parses_named_tool_with_parameters() {
        let text = "<|DSML||invoke name=\"read\">\
<|DSML||parameter name=\"path\">a.md</|DSML||parameter>\
<|DSML||parameter name=\"offset\">3</|DSML||parameter>\
</|DSML||invoke>";
        let calls = parse_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].tool, "read");
        assert_eq!(calls[0].args["path"], "a.md");
        assert_eq!(calls[0].args["offset"], 3);
    }

    #[test]
    fn parses_all_tag_variants() {
        for text in [
            "<|DSML||calls><|DSML||invoke name=\"read\"><|DSML||parameter name=\"path\">a.md</|DSML||parameter></|DSML||invoke></|DSML||calls>",
            "<|DSML|calls><|DSML|invoke name=\"read\"><|DSML|parameter name=\"path\">a.md</|DSML|parameter></|DSML|invoke></|DSML|calls>",
            "<｜DSML｜calls><｜DSML｜invoke name=\"read\"><｜DSML｜parameter name=\"path\">a.md</｜DSML｜parameter></｜DSML｜invoke></｜DSML｜calls>",
            "< | | DSML | | calls>\n< | | DSML | | invoke name=\"read\">\n< | | DSML | | parameter name=\"path\">a.md< / | | DSML | | parameter>\n</ | | DSML | | invoke>\n</ | | DSML | | calls>",
            "<|DSML||function_calls><|DSML||invoke name=\"read\"><|DSML||parameter name=\"path\">a.md</|DSML||parameter></|DSML||invoke></|DSML||function_calls>",
            "<|DSML||tool_calls><|DSML||invoke name=\"read\"><|DSML||parameter name=\"path\">a.md</|DSML||parameter></|DSML||invoke></|DSML||tool_calls>",
            "<|DSML||invoke name=\"read\"><|DSML||parameter name=\"path\">a.md</|DSML||parameter></|DSML||invoke>",
        ] {
            let calls = parse_calls(text);
            assert_eq!(calls.len(), 1, "не разобран: {text}");
            assert_eq!(calls[0].tool, "read");
            assert_eq!(calls[0].args["path"], "a.md");
        }
    }

    #[test]
    fn parses_several_calls_in_one_block() {
        let text = "<|DSML||calls>\
<|DSML||invoke name=\"read\"><|DSML||parameter name=\"path\">a.md</|DSML||parameter></|DSML||invoke>\
<|DSML||invoke name=\"read\"><|DSML||parameter name=\"path\">b.md</|DSML||parameter></|DSML||invoke>\
<|DSML||invoke name=\"glob\"><|DSML||parameter name=\"pattern\">*.rs</|DSML||parameter></|DSML||invoke>\
</|DSML||calls>";
        let calls = parse_calls(text);
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].args["path"], "a.md");
        assert_eq!(calls[1].args["path"], "b.md");
        assert_eq!(calls[2].args["pattern"], "*.rs");
    }

    #[test]
    fn keeps_string_parameters_as_text() {
        let text = "<|DSML||invoke name=\"shell\">\
<|DSML||parameter name=\"code\" string=\"true\">ls -la && echo \"hi\"</|DSML||parameter>\
</|DSML||invoke>";
        let calls = parse_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].args["code"], "ls -la && echo \"hi\"");
    }

    #[test]
    fn unclosed_block_yields_no_call() {
        let text = "<|DSML||calls>\n<|DSML||invoke name=\"read\">\n<|DSML||parameter name=\"path\">RE";
        assert!(parse_calls(text).is_empty());
    }

    #[test]
    fn strips_markup_from_display_text() {
        assert_eq!(strip_markup(REAL).trim(), "");
        let text = "Сначала текст.\n\n<|DSML||invoke name=\"read\"><|DSML||parameter name=\"path\">a.md</|DSML||parameter></|DSML||invoke>";
        assert_eq!(strip_markup(text), "Сначала текст.");
    }
}
