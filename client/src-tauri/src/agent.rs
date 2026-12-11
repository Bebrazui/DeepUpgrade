use crate::accounts;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

const MAX_OUTPUT_CHARS: usize = 12_000;
const SHELL_TIMEOUT_SECS: u64 = 30;
const IGNORED_DIRS: &[&str] = &[".git", "node_modules", "target", ".next", "dist", "__pycache__"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecutionResult {
    pub ok: bool,
    pub tool: String,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub detail: String,
    pub output_for_model: String,
    pub adds: Option<usize>,
    pub dels: Option<usize>,
    pub range: Option<String>,
}

pub fn default_workspace() -> PathBuf {
    accounts::home_dir()
}

fn resolve_base(workspace_dir: Option<&str>) -> PathBuf {
    if let Some(ws) = workspace_dir {
        let trimmed = ws.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.exists() {
                return p;
            }
        }
    }
    default_workspace()
}

pub fn resolve_path(workspace_dir: Option<&str>, raw_path: &str) -> PathBuf {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed == "." {
        return resolve_base(workspace_dir);
    }
    if trimmed == "~" {
        return accounts::home_dir();
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        return accounts::home_dir().join(rest);
    }
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        p
    } else {
        resolve_base(workspace_dir).join(p)
    }
}

fn str_arg<'a>(args: &'a Value, keys: &[&str]) -> String {
    for k in keys {
        if let Some(s) = args.get(*k).and_then(|v| v.as_str()) {
            return s.to_string();
        }
    }
    String::new()
}

fn usize_arg(args: &Value, keys: &[&str]) -> Option<usize> {
    for k in keys {
        if let Some(n) = args.get(*k).and_then(|v| v.as_u64()) {
            return Some(n as usize);
        }
        if let Some(s) = args.get(*k).and_then(|v| v.as_str()) {
            if let Ok(n) = s.trim().parse::<usize>() {
                return Some(n);
            }
        }
    }
    None
}

fn truncate_text(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let head: String = s.chars().take(max_chars).collect();
    format!("{head}\n… [обрезано: показано {max_chars} из {count} симв.]")
}

fn file_basename(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| p.to_string_lossy().to_string())
}

fn exec_read(workspace: Option<&str>, args: &Value) -> ToolExecutionResult {
    let raw_path = str_arg(args, &["path", "filePath", "file_path"]);
    if raw_path.trim().is_empty() {
        return err_result("read", "read", "Ошибка чтения", "Не указан путь к файлу.");
    }
    let path = resolve_path(workspace, &raw_path);
    let content = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => {
            return err_result(
                "read",
                "read",
                &format!("Не удалось прочитать {}", file_basename(&path)),
                &format!("Ошибка чтения '{}': {e}", path.display()),
            )
        }
    };

    let all_lines: Vec<&str> = content.lines().collect();
    let total = all_lines.len();
    let offset = usize_arg(args, &["offset", "start_line"]).unwrap_or(1).max(1);
    let end_line_opt = usize_arg(args, &["end_line", "endLine"]);
    let default_limit = 200;
    let raw_limit = end_line_opt
        .map(|end| end.saturating_sub(offset) + 1)
        .or_else(|| usize_arg(args, &["limit"]))
        .unwrap_or(default_limit);
    let limit = raw_limit.clamp(1, 500);
    let start_idx = (offset - 1).min(total);
    let end_idx = (start_idx + limit).min(total);

    let mut out = String::new();
    for (idx, line) in all_lines[start_idx..end_idx].iter().enumerate() {
        let ln = start_idx + idx + 1;
        let line_clean = if line.chars().count() > 500 {
            let head: String = line.chars().take(500).collect();
            format!("{head}… [строка обрезана]")
        } else {
            (*line).to_string()
        };
        out.push_str(&format!("{ln:>5} | {line_clean}\n"));
    }
    if end_idx < total {
        out.push_str(&format!(
            "... [осталось {} строк, используйте offset={}]\n",
            total - end_idx,
            end_idx + 1
        ));
    }

    let range = if total == 0 {
        Some("пустой".to_string())
    } else {
        Some(format!("L{}-L{}", start_idx + 1, end_idx))
    };
    let name = file_basename(&path);
    let detail = truncate_text(out.trim_end(), MAX_OUTPUT_CHARS);

    ToolExecutionResult {
        ok: true,
        tool: "read".to_string(),
        kind: "read".to_string(),
        title: format!("Прочитан {name}"),
        summary: path.to_string_lossy().to_string(),
        detail: detail.clone(),
        output_for_model: if detail.is_empty() {
            format!("Файл '{}' пуст.", path.display())
        } else {
            format!("Файл: {}\n{}", path.display(), detail)
        },
        adds: None,
        dels: None,
        range,
    }
}

fn exec_write(workspace: Option<&str>, args: &Value) -> ToolExecutionResult {
    let raw_path = str_arg(args, &["path", "filePath", "file_path"]);
    if raw_path.trim().is_empty() {
        return err_result("write", "file", "Ошибка записи", "Не указан путь к файлу.");
    }
    let content = args
        .get("content")
        .or_else(|| args.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let path = resolve_path(workspace, &raw_path);
    if let Some(parent) = path.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            return err_result(
                "write",
                "file",
                &format!("Ошибка записи {}", file_basename(&path)),
                &format!("Не удалось создать папку '{}': {e}", parent.display()),
            );
        }
    }
    if let Err(e) = fs::write(&path, content.as_bytes()) {
        return err_result(
            "write",
            "file",
            &format!("Ошибка записи {}", file_basename(&path)),
            &format!("Не удалось записать '{}': {e}", path.display()),
        );
    }

    let line_count = content.lines().count().max(usize::from(!content.is_empty()));
    let name = file_basename(&path);
    let preview: String = content
        .lines()
        .take(60)
        .map(|l| format!("+ {l}"))
        .collect::<Vec<_>>()
        .join("\n");

    ToolExecutionResult {
        ok: true,
        tool: "write".to_string(),
        kind: "file".to_string(),
        title: format!("Записан {name}"),
        summary: path.to_string_lossy().to_string(),
        detail: truncate_text(&preview, MAX_OUTPUT_CHARS),
        output_for_model: format!(
            "Успешно записано {} байт ({} строк) в '{}'.",
            content.len(),
            line_count,
            path.display()
        ),
        adds: Some(line_count),
        dels: Some(0),
        range: None,
    }
}

fn exec_edit(workspace: Option<&str>, args: &Value) -> ToolExecutionResult {
    let raw_path = str_arg(args, &["path", "filePath", "file_path"]);
    if raw_path.trim().is_empty() {
        return err_result("edit", "file", "Ошибка правки", "Не указан путь к файлу.");
    }
    let replace_all = args.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false);

    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(arr) = args.get("edits").and_then(|v| v.as_array()) {
        for item in arr {
            let o = str_arg(item, &["old_str", "oldStr", "old", "target"]);
            let n = str_arg(item, &["new_str", "newStr", "new", "replacement"]);
            if !o.is_empty() {
                pairs.push((o, n));
            }
        }
    }
    if pairs.is_empty() {
        let old_str = str_arg(args, &["old_str", "oldStr", "old", "target"]);
        let new_str = str_arg(args, &["new_str", "newStr", "new", "replacement"]);
        if old_str.is_empty() {
            return err_result("edit", "file", "Ошибка правки", "Поле old_str не может быть пустым.");
        }
        pairs.push((old_str, new_str));
    }

    let path = resolve_path(workspace, &raw_path);
    let name = file_basename(&path);
    let mut updated = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => {
            return err_result(
                "edit",
                "file",
                &format!("Ошибка правки {name}"),
                &format!("Не удалось прочитать '{}': {e}", path.display()),
            )
        }
    };

    let mut diff_view = String::new();
    let mut total_adds = 0usize;
    let mut total_dels = 0usize;

    for (old_str, new_str) in &pairs {
        let matches = updated.match_indices(old_str).count();
        if matches == 0 {
            return err_result(
                "edit",
                "file",
                &format!("Не найден фрагмент в {name}"),
                &format!("Фрагмент old_str не найден в '{}'. Прочитайте файл заново.", path.display()),
            );
        }
        if matches > 1 && !replace_all {
            return err_result(
                "edit",
                "file",
                &format!("Неоднозначная правка в {name}"),
                &format!("Найдено {matches} совпадений old_str в '{}'. Уточните контекст или передайте replace_all=true.", path.display()),
            );
        }
        let mult = if replace_all { matches } else { 1 };
        updated = if replace_all {
            updated.replace(old_str, new_str)
        } else {
            updated.replacen(old_str, new_str, 1)
        };
        let old_lines: Vec<&str> = old_str.lines().collect();
        let new_lines: Vec<&str> = new_str.lines().collect();
        total_dels += old_lines.len() * mult;
        total_adds += new_lines.len() * mult;
        for l in &old_lines {
            diff_view.push_str(&format!("- {l}\n"));
        }
        for l in &new_lines {
            diff_view.push_str(&format!("+ {l}\n"));
        }
    }

    if let Err(e) = fs::write(&path, updated.as_bytes()) {
        return err_result(
            "edit",
            "file",
            &format!("Ошибка сохранения {name}"),
            &format!("Не удалось записать '{}': {e}", path.display()),
        );
    }

    ToolExecutionResult {
        ok: true,
        tool: "edit".to_string(),
        kind: "file".to_string(),
        title: format!("Изменён {name}"),
        summary: path.to_string_lossy().to_string(),
        detail: truncate_text(diff_view.trim_end(), MAX_OUTPUT_CHARS),
        output_for_model: format!("Изменения применены к '{}' (правок: {}).", path.display(), pairs.len()),
        adds: Some(total_adds),
        dels: Some(total_dels),
        range: None,
    }
}

fn exec_list(workspace: Option<&str>, args: &Value) -> ToolExecutionResult {
    let raw_path = str_arg(args, &["path", "dirPath"]);
    let dir = resolve_path(workspace, &raw_path);
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) => {
            return err_result(
                "list",
                "folder",
                "Ошибка чтения папки",
                &format!("Не удалось открыть '{}': {e}", dir.display()),
            )
        }
    };

    let mut rows = Vec::new();
    for entry in entries.flatten().take(200) {
        let name = entry.file_name().to_string_lossy().to_string();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            rows.push(format!("[DIR]  {name}"));
        } else {
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            rows.push(format!("[FILE] {name} ({size} Б)"));
        }
    }
    rows.sort();
    let text = if rows.is_empty() {
        "(пустая папка)".to_string()
    } else {
        rows.join("\n")
    };

    ToolExecutionResult {
        ok: true,
        tool: "list".to_string(),
        kind: "folder".to_string(),
        title: format!("Список файлов: {}", file_basename(&dir)),
        summary: dir.to_string_lossy().to_string(),
        detail: truncate_text(&text, MAX_OUTPUT_CHARS),
        output_for_model: format!("Содержимое '{}':\n{}", dir.display(), truncate_text(&text, MAX_OUTPUT_CHARS)),
        adds: None,
        dels: None,
        range: None,
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn walk_files(root: &Path, out: &mut Vec<PathBuf>, max_files: usize) {
    if out.len() >= max_files {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= max_files {
            break;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            if IGNORED_DIRS.contains(&name.as_str()) {
                continue;
            }
            walk_files(&path, out, max_files);
        } else {
            out.push(path);
        }
    }
}

fn exec_glob(workspace: Option<&str>, args: &Value) -> ToolExecutionResult {
    let pattern = str_arg(args, &["pattern", "glob"]);
    let raw_path = str_arg(args, &["path"]);
    let root = resolve_path(workspace, &raw_path);
    if pattern.trim().is_empty() {
        return err_result("glob", "web search", "Ошибка поиска файлов", "Не задан шаблон pattern.");
    }

    let mut files = Vec::new();
    walk_files(&root, &mut files, 4000);
    let pat_norm = pattern.replace('\\', "/");
    let match_name_only = !pat_norm.contains('/');
    let clean_pat = pat_norm.trim_start_matches("**/");

    let mut hits = Vec::new();
    for f in files {
        let rel = f
            .strip_prefix(&root)
            .unwrap_or(&f)
            .to_string_lossy()
            .replace('\\', "/");
        let candidate = if match_name_only {
            file_basename(&f)
        } else {
            rel.clone()
        };
        if wildcard_match(clean_pat, &candidate) || wildcard_match(&pat_norm, &rel) {
            hits.push(rel);
            if hits.len() >= 100 {
                break;
            }
        }
    }

    let text = if hits.is_empty() {
        "Совпадений не найдено.".to_string()
    } else {
        hits.join("\n")
    };

    ToolExecutionResult {
        ok: true,
        tool: "glob".to_string(),
        kind: "web search".to_string(),
        title: format!("Поиск файлов ({})", hits.len()),
        summary: pattern.clone(),
        detail: truncate_text(&text, MAX_OUTPUT_CHARS),
        output_for_model: truncate_text(&text, MAX_OUTPUT_CHARS),
        adds: None,
        dels: None,
        range: None,
    }
}

fn exec_grep(workspace: Option<&str>, args: &Value) -> ToolExecutionResult {
    let query = str_arg(args, &["pattern", "query", "text"]);
    if query.is_empty() {
        return err_result("grep", "web search", "Ошибка поиска текста", "Не задан шаблон pattern.");
    }
    let raw_path = str_arg(args, &["path"]);
    let include = str_arg(args, &["include"]);
    let root = resolve_path(workspace, &raw_path);
    let q_lower = query.to_lowercase();

    let mut files = Vec::new();
    if root.is_file() {
        files.push(root.clone());
    } else {
        walk_files(&root, &mut files, 3000);
    }

    let mut hits = Vec::new();
    for f in files {
        if !include.is_empty() && !wildcard_match(&include, &file_basename(&f)) {
            continue;
        }
        let Ok(meta) = fs::metadata(&f) else {
            continue;
        };
        if meta.len() > 1_000_000 {
            continue;
        }
        let Ok(content) = fs::read_to_string(&f) else {
            continue;
        };
        let rel = f
            .strip_prefix(&root)
            .unwrap_or(&f)
            .to_string_lossy()
            .replace('\\', "/");
        for (idx, line) in content.lines().enumerate() {
            if line.to_lowercase().contains(&q_lower) {
                let snippet: String = line.trim().chars().take(180).collect();
                hits.push(format!("{rel}:{}: {snippet}", idx + 1));
                if hits.len() >= 80 {
                    break;
                }
            }
        }
        if hits.len() >= 80 {
            break;
        }
    }

    let text = if hits.is_empty() {
        "Совпадений не найдено.".to_string()
    } else {
        hits.join("\n")
    };

    ToolExecutionResult {
        ok: true,
        tool: "grep".to_string(),
        kind: "web search".to_string(),
        title: format!("Поиск по тексту ({})", hits.len()),
        summary: query,
        detail: truncate_text(&text, MAX_OUTPUT_CHARS),
        output_for_model: truncate_text(&text, MAX_OUTPUT_CHARS),
        adds: None,
        dels: None,
        range: None,
    }
}

async fn run_process_with_timeout(
    mut cmd: Command,
    tool: &str,
    kind: &str,
    title_ok: &str,
    summary: String,
    header_in_detail: &str,
) -> ToolExecutionResult {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return err_result(
                tool,
                kind,
                "Ошибка запуска процесса",
                &format!("Не удалось запустить процесс ({tool}): {e}"),
            )
        }
    };

    let output = match tokio::time::timeout(Duration::from_secs(SHELL_TIMEOUT_SECS), child.wait_with_output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            return err_result(tool, kind, "Ошибка выполнения", &format!("Сбой выполнения: {e}"))
        }
        Err(_) => {
            return err_result(
                tool,
                kind,
                "Таймаут выполнения",
                &format!("Задача не завершилась за {SHELL_TIMEOUT_SECS} с и была остановлена."),
            )
        }
    };

    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let mut combined = String::new();
    if !stdout.trim().is_empty() {
        combined.push_str(stdout.trim_end());
    }
    if !stderr.trim().is_empty() {
        if !combined.is_empty() {
            combined.push_str("\n\n");
        }
        combined.push_str("STDERR:\n");
        combined.push_str(stderr.trim_end());
    }
    if combined.is_empty() {
        combined = "(выполнено без вывода)".to_string();
    }
    let detail = truncate_text(&format!("{header_in_detail}\n\n{combined}"), MAX_OUTPUT_CHARS);
    let model_out = truncate_text(&format!("exit_code: {code}\n{combined}"), MAX_OUTPUT_CHARS);

    ToolExecutionResult {
        ok: output.status.success(),
        tool: tool.to_string(),
        kind: kind.to_string(),
        title: if output.status.success() {
            title_ok.to_string()
        } else {
            format!("Ошибка (код {code})")
        },
        summary,
        detail,
        output_for_model: model_out,
        adds: None,
        dels: None,
        range: None,
    }
}

async fn exec_shell(workspace: Option<&str>, args: &Value) -> ToolExecutionResult {
    let command = str_arg(args, &["command", "cmd", "code", "script"]);
    if command.trim().is_empty() {
        return err_result("shell", "terminal", "Ошибка команды", "Пустая команда.");
    }
    let cwd_raw = str_arg(args, &["cwd"]);
    let cwd = if cwd_raw.trim().is_empty() {
        resolve_base(workspace)
    } else {
        resolve_path(workspace, &cwd_raw)
    };

    let mut cmd = if cfg!(target_os = "windows") {
        let mut c = Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-Command", &command]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-lc", &command]);
        c
    };
    cmd.current_dir(&cwd);
    let header = format!("$ {command}");
    run_process_with_timeout(cmd, "shell", "terminal", "Выполнена команда", command, &header).await
}

fn exec_todowrite(args: &Value) -> ToolExecutionResult {
    let items = args
        .get("todos")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut lines = Vec::new();
    let mut done_count = 0usize;
    for item in &items {
        let content = item.get("content").and_then(|v| v.as_str()).unwrap_or("").trim();
        let status = item.get("status").and_then(|v| v.as_str()).unwrap_or("pending");
        if status == "completed" {
            done_count += 1;
        }
        let mark = match status {
            "completed" => "[x]",
            "in_progress" => "[~]",
            "cancelled" => "[-]",
            _ => "[ ]",
        };
        if !content.is_empty() {
            lines.push(format!("{mark} {content}"));
        }
    }
    let detail = if lines.is_empty() {
        "Список задач пуст.".to_string()
    } else {
        lines.join("\n")
    };
    ToolExecutionResult {
        ok: true,
        tool: "todowrite".to_string(),
        kind: "list".to_string(),
        title: format!("План задач ({done_count}/{})", items.len()),
        summary: items
            .iter()
            .find(|i| i.get("status").and_then(|v| v.as_str()) == Some("in_progress"))
            .and_then(|i| i.get("content").and_then(|v| v.as_str()))
            .unwrap_or("Обновлён прогресс")
            .to_string(),
        detail: detail.clone(),
        output_for_model: format!("Список задач обновлён:\n{detail}"),
        adds: None,
        dels: None,
        range: None,
    }
}

fn err_result(tool: &str, kind: &str, title: &str, msg: &str) -> ToolExecutionResult {
    ToolExecutionResult {
        ok: false,
        tool: tool.to_string(),
        kind: kind.to_string(),
        title: title.to_string(),
        summary: msg.to_string(),
        detail: msg.to_string(),
        output_for_model: msg.to_string(),
        adds: None,
        dels: None,
        range: None,
    }
}

pub async fn execute_tool_with_limit(
    workspace: Option<&str>,
    tool_name: &str,
    args: &Value,
    output_limit: usize,
) -> ToolExecutionResult {
    let mut res = match tool_name.to_lowercase().as_str() {
        "read" | "read_file" | "view_file" => exec_read(workspace, args),
        "write" | "write_file" | "create_file" => exec_write(workspace, args),
        "edit" | "edit_file" => exec_edit(workspace, args),
        "list" | "list_files" | "ls" => exec_list(workspace, args),
        "glob" => exec_glob(workspace, args),
        "grep" | "search" => exec_grep(workspace, args),
        "shell" | "bash" | "sh" | "powershell" | "cmd" | "exec" | "terminal" => {
            exec_shell(workspace, args).await
        }
        "todowrite" | "todo" => exec_todowrite(args),
        other => err_result(other, "default", "Неизвестный инструмент", &format!("Инструмент '{other}' не поддерживается.")),
    };
    if output_limit > 0 {
        res.output_for_model = truncate_text(&res.output_for_model, output_limit);
    }
    res
}

#[cfg(test)]
pub async fn execute_tool(
    workspace: Option<&str>,
    tool_name: &str,
    args: &Value,
) -> ToolExecutionResult {
    execute_tool_with_limit(workspace, tool_name, args, MAX_OUTPUT_CHARS).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn read_write_edit_and_grep_work_on_real_fs() {
        let dir = std::env::temp_dir().join(format!("du-agent-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ws = dir.to_string_lossy().to_string();

        let w = execute_tool(Some(&ws), "write", &json!({ "path": "a.txt", "content": "alpha\nbeta\n" })).await;
        assert!(w.ok);
        assert_eq!(w.adds, Some(2));

        let e = execute_tool(Some(&ws), "edit", &json!({ "path": "a.txt", "old_str": "beta", "new_str": "gamma" })).await;
        assert!(e.ok);
        assert_eq!(e.adds, Some(1));
        assert_eq!(e.dels, Some(1));

        let r = execute_tool(Some(&ws), "read", &json!({ "path": "a.txt", "offset": 1, "limit": 10 })).await;
        assert!(r.ok);
        assert!(r.detail.contains("gamma"));
        assert_eq!(r.range.as_deref(), Some("L1-L2"));

        let g = execute_tool(Some(&ws), "grep", &json!({ "pattern": "gamma" })).await;
        assert!(g.ok);
        assert!(g.detail.contains("a.txt:2:"));

        let e2 = execute_tool(
            Some(&ws),
            "edit",
            &json!({ "path": "a.txt", "edits": [
                { "old_str": "alpha", "new_str": "ALPHA" },
                { "old_str": "gamma", "new_str": "GAMMA" }
            ] }),
        ).await;
        assert!(e2.ok);
        assert_eq!(e2.adds, Some(2));

        let r2 = execute_tool(Some(&ws), "read", &json!({ "path": "a.txt", "offset": 2, "end_line": 2 })).await;
        assert!(r2.ok);
        assert!(r2.detail.contains("GAMMA"));
        assert!(!r2.detail.contains("ALPHA"));

        let t = execute_tool(Some(&ws), "todowrite", &json!({ "todos": [{ "content": "step1", "status": "completed" }] })).await;
        assert!(t.ok);
        assert!(t.title.contains("1/1"));

        let _ = fs::remove_dir_all(&dir);
    }
}
