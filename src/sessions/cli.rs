//! Local session stores of the worker CLIs (OpenCode, Kilo, Cline, Copilot, Devin, Kiro,
//! DeepSeek Harness). Everything is opened read-only and nothing is cached.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use ruzstd::decoding::StreamingDecoder;
use serde_json::Value;

use super::{
    ContextMode, IdeKind, IdeSession, Turn, file_mtime_unix, redact_secrets, redact_then_cut,
    single_line_preview,
};

/// Base folders the CLIs keep their data under.
pub(super) struct Roots {
    pub home: PathBuf,
    /// `XDG_DATA_HOME`, or `~/.local/share` (OpenCode and Kilo use it on every OS).
    pub data: PathBuf,
    /// `%APPDATA%` on Windows, `Application Support` on macOS (Devin).
    pub app_data: PathBuf,
}

impl Roots {
    pub(super) fn from_env(home: PathBuf) -> Self {
        let data = env_dir("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local").join("share"));
        let app_data = if cfg!(windows) {
            env_dir("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"))
        } else if cfg!(target_os = "macos") {
            home.join("Library").join("Application Support")
        } else {
            data.clone()
        };
        Self {
            home,
            data,
            app_data,
        }
    }

    /// Layout under a throwaway home, ignoring the machine's environment.
    #[cfg(test)]
    pub(super) fn under(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            data: home.join(".local").join("share"),
            app_data: home.join("AppData").join("Roaming"),
        }
    }
}

fn env_dir(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Up to `max` sessions of one worker CLI, newest first. A store that is missing, locked or
/// of an unknown shape yields nothing rather than failing the whole list.
pub(super) fn scan(kind: IdeKind, roots: &Roots, max: usize) -> Vec<IdeSession> {
    let found = match kind {
        IdeKind::Opencode | IdeKind::Kilo => scan_opencode(kind, roots, max),
        IdeKind::Devin => scan_devin(roots, max),
        IdeKind::Cline => Ok(scan_cline(roots, max)),
        IdeKind::Copilot => Ok(scan_copilot(roots, max)),
        IdeKind::Kiro => Ok(scan_kiro(roots, max)),
        IdeKind::Deepseek => Ok(scan_deepseek(roots, max)),
        _ => Ok(Vec::new()),
    };
    let mut sessions = found.unwrap_or_else(|err| {
        tracing::debug!("skipping {} sessions: {err:#}", kind.slug());
        Vec::new()
    });
    sessions.sort_by_key(|x| std::cmp::Reverse(x.modified_unix));
    sessions.truncate(max);
    sessions
}

/// Conversation turns of a worker CLI session, read fresh from its store.
pub(super) fn turns(session: &IdeSession, mode: ContextMode) -> Result<Vec<Turn>> {
    let mut out = Turns {
        mode,
        list: Vec::new(),
    };
    let path = &session.source_path;
    match session.ide {
        IdeKind::Opencode | IdeKind::Kilo => {
            opencode_turns(&open_db(path)?, &session.id, &mut out)?
        }
        IdeKind::Devin => devin_turns(&open_db(path)?, &session.id, &mut out)?,
        IdeKind::Cline => cline_turns(&read_json(path)?, &mut out),
        IdeKind::Copilot => json_lines(path)?.for_each(|v| copilot_record(&v, &mut out)),
        IdeKind::Kiro => json_lines(path)?.for_each(|v| kiro_record(&v, &mut out)),
        IdeKind::Deepseek => {
            for v in parse_lines(&read_zstd(path)?) {
                deepseek_record(&v, &mut out);
            }
        }
        _ => {}
    }
    Ok(out.list)
}

// ----- shared helpers -------------------------------------------------------

struct Turns {
    mode: ContextMode,
    list: Vec<Turn>,
}

impl Turns {
    fn push(&mut self, role: &'static str, text: String) {
        if !text.is_empty() {
            self.list.push(Turn { role, text });
        }
    }

    fn say(&mut self, role: &'static str, text: &str) {
        self.push(role, text.trim().to_string());
    }

    fn tool(&mut self, name: &Value, input: &Value) {
        if self.mode == ContextMode::ChatOnly {
            return;
        }
        let cap = self.mode.entry_cap(240);
        let name = name.as_str().unwrap_or("tool");
        let input = match input {
            Value::Null => String::new(),
            Value::String(s) => redact_then_cut(s, cap),
            other => redact_then_cut(&other.to_string(), cap),
        };
        self.push("Tool", format!("`{name}` {input}"));
    }

    fn output(&mut self, content: &Value) {
        if self.mode == ContextMode::ChatOnly {
            return;
        }
        let text = text_of(content);
        let cap = self.mode.entry_cap(900);
        self.push("Tool Output", redact_then_cut(text.trim(), cap));
    }
}

/// Text held by a string, a content block or a list of them, whatever the CLI calls the field.
fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(text_of)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => ["text", "content", "data"]
            .iter()
            .find_map(|key| map.get(*key))
            .map(text_of)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn non_empty(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn title_line(text: &str) -> String {
    single_line_preview(&redact_secrets(text), 72)
}

/// Short list id. Ids that start with a timestamp are told apart by their tail.
fn short_id(kind: IdeKind, id: &str) -> String {
    let bare = ["ses_", "sess_", "session-"]
        .iter()
        .find_map(|prefix| id.strip_prefix(prefix))
        .unwrap_or(id);
    match kind {
        IdeKind::Opencode | IdeKind::Kilo | IdeKind::Cline => {
            let skip = bare.chars().count().saturating_sub(8);
            bare.chars().skip(skip).collect()
        }
        IdeKind::Devin => bare.chars().take(12).collect(),
        _ => bare.chars().take(8).collect(),
    }
}

fn session(
    kind: IdeKind,
    id: String,
    title: &str,
    cwd: Option<String>,
    source_path: PathBuf,
    modified_unix: u64,
    size_bytes: u64,
) -> IdeSession {
    let title = title_line(title);
    IdeSession {
        ide: kind,
        short_id: short_id(kind, &id),
        title: if title.is_empty() { id.clone() } else { title },
        id,
        cwd,
        source_path,
        modified_unix,
        size_bytes,
    }
}

fn subdirs(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A non-empty session log found on disk, before anything in it has been read.
struct Log {
    modified_unix: u64,
    size_bytes: u64,
    path: PathBuf,
}

/// The logs that exist and are not empty, newest first.
fn newest(paths: impl Iterator<Item = PathBuf>) -> Vec<Log> {
    let mut logs: Vec<Log> = paths
        .filter_map(|path| {
            let meta = fs::metadata(&path).ok()?;
            (meta.is_file() && meta.len() > 0).then(|| Log {
                modified_unix: file_mtime_unix(&meta),
                size_bytes: meta.len(),
                path,
            })
        })
        .collect();
    logs.sort_by_key(|x| std::cmp::Reverse(x.modified_unix));
    logs
}

fn read_json(path: &Path) -> Result<Value> {
    let bytes = fs::read(path).with_context(|| format!("Failed to read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("Invalid JSON in {}", path.display()))
}

fn json_lines(path: &Path) -> Result<impl Iterator<Item = Value>> {
    let file = File::open(path)
        .with_context(|| format!("Failed to read session log {}", path.display()))?;
    Ok(BufReader::new(file)
        .lines()
        .map_while(std::io::Result::ok)
        .filter_map(|line| serde_json::from_str(&line).ok()))
}

fn parse_lines(bytes: &[u8]) -> impl Iterator<Item = Value> {
    bytes
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
}

// ----- OpenCode & Kilo (SQLite) ----------------------------------------------

pub(super) fn open_db(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("Failed to open session database {}", path.display()))?;
    conn.busy_timeout(Duration::from_millis(500))?;
    // A small page cache: these databases can be larger than a gigabyte.
    conn.pragma_update(None, "cache_size", -512)?;
    Ok(conn)
}

fn has_table(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |_| Ok(()),
    )
    .is_ok()
}

/// `(id, title, folder, updated, bytes)` rows of a session query.
type SessionRow = (String, Option<String>, Option<String>, i64, i64);

fn session_rows(conn: &Connection, sql: &str, max: usize) -> Result<Vec<SessionRow>> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement
        .query_map([i64::try_from(max).unwrap_or(i64::MAX)], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn scan_opencode(kind: IdeKind, roots: &Roots, max: usize) -> Result<Vec<IdeSession>> {
    let name = kind.slug();
    let path = roots.data.join(name).join(format!("{name}.db"));
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let conn = open_db(&path)?;

    // Newer OpenCode releases keep a second generation of tables next to the first. A session
    // can be in both; the copy updated last wins (the new one on a tie).
    let mut latest: HashMap<String, SessionRow> = HashMap::new();
    let generations = [
        ("session", "message", "part", ""),
        (
            "session_v2",
            "session_message",
            "session_message",
            " AND m.type = 'user'",
        ),
    ];
    for (sessions, messages, content, only_real) in generations {
        if !has_table(&conn, sessions) {
            continue;
        }
        let sql = format!(
            "SELECT s.id, s.title, s.directory, s.time_updated,
                    (SELECT COALESCE(SUM(octet_length(c.data)), 0) FROM {content} c WHERE c.session_id = s.id)
             FROM {sessions} s
             WHERE s.parent_id IS NULL AND s.time_archived IS NULL
               AND EXISTS (SELECT 1 FROM {messages} m WHERE m.session_id = s.id{only_real})
             ORDER BY s.time_updated DESC LIMIT ?1"
        );
        for row in session_rows(&conn, &sql, max)? {
            if latest.get(&row.0).is_none_or(|old| row.3 >= old.3) {
                latest.insert(row.0.clone(), row);
            }
        }
    }

    Ok(latest
        .into_values()
        .map(|(id, title, cwd, updated_ms, bytes)| {
            session(
                kind,
                id,
                title.as_deref().unwrap_or(""),
                cwd,
                path.clone(),
                u64::try_from(updated_ms / 1000).unwrap_or(0),
                u64::try_from(bytes).unwrap_or(0),
            )
        })
        .collect())
}

fn updated_at(conn: &Connection, table: &str, id: &str) -> Option<i64> {
    let sql = format!("SELECT time_updated FROM {table} WHERE id = ?1");
    conn.query_row(&sql, [id], |r| r.get(0)).ok()
}

fn opencode_turns(conn: &Connection, id: &str, out: &mut Turns) -> Result<()> {
    let has_new_rows = has_table(conn, "session_message")
        && conn
            .query_row(
                "SELECT 1 FROM session_message WHERE session_id = ?1 LIMIT 1",
                [id],
                |_| Ok(()),
            )
            .is_ok();
    if has_new_rows && updated_at(conn, "session_v2", id) >= updated_at(conn, "session", id) {
        let mut statement = conn
            .prepare("SELECT type, data FROM session_message WHERE session_id = ?1 ORDER BY seq")?;
        let mut rows = statement.query([id])?;
        while let Some(row) = rows.next()? {
            let kind: String = row.get(0)?;
            let Ok(data) = serde_json::from_str::<Value>(&row.get::<_, String>(1)?) else {
                continue;
            };
            match kind.as_str() {
                "user" => out.say("User", str_of(&data, "text")),
                "assistant" => {
                    for part in array(&data["content"]) {
                        match str_of(part, "type") {
                            "text" => out.say("Assistant", str_of(part, "text")),
                            "tool" => {
                                let state = &part["state"];
                                out.tool(&part["name"], &state["input"]);
                                let result = state.get("content").unwrap_or(&state["error"]);
                                out.output(result);
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        return Ok(());
    }

    let mut statement = conn.prepare(
        "SELECT json_extract(m.data, '$.role'), p.data
         FROM message m JOIN part p ON p.message_id = m.id
         WHERE m.session_id = ?1
         ORDER BY m.time_created, m.id, p.time_created, p.id",
    )?;
    let mut rows = statement.query([id])?;
    while let Some(row) = rows.next()? {
        let role = match row.get::<_, Option<String>>(0)?.as_deref() {
            Some("user") => "User",
            _ => "Assistant",
        };
        let Ok(part) = serde_json::from_str::<Value>(&row.get::<_, String>(1)?) else {
            continue;
        };
        match str_of(&part, "type") {
            // `synthetic` parts are file contents and reminders the CLI injects itself.
            "text" if part["synthetic"] != true && part["ignored"] != true => {
                out.say(role, str_of(&part, "text"));
            }
            "tool" => {
                let state = &part["state"];
                out.tool(&part["tool"], &state["input"]);
                out.output(state.get("output").unwrap_or(&state["error"]));
            }
            _ => {}
        }
    }
    Ok(())
}

// ----- Devin CLI (SQLite) -----------------------------------------------------

fn scan_devin(roots: &Roots, max: usize) -> Result<Vec<IdeSession>> {
    let path = roots.app_data.join("devin").join("cli").join("sessions.db");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let sql = "SELECT s.id, s.title, s.working_directory, s.last_activity_at,
                      (SELECT COALESCE(SUM(octet_length(n.chat_message)), 0) FROM message_nodes n WHERE n.session_id = s.id)
               FROM sessions s
               WHERE COALESCE(s.hidden, 0) = 0
                 AND EXISTS (SELECT 1 FROM message_nodes n WHERE n.session_id = s.id
                             AND json_extract(n.chat_message, '$.role') = 'user')
               ORDER BY s.last_activity_at DESC LIMIT ?1";
    Ok(session_rows(&open_db(&path)?, sql, max)?
        .into_iter()
        .map(|(id, title, cwd, active, bytes)| {
            session(
                IdeKind::Devin,
                id,
                title.as_deref().unwrap_or(""),
                cwd,
                path.clone(),
                u64::try_from(active).unwrap_or(0),
                u64::try_from(bytes).unwrap_or(0),
            )
        })
        .collect())
}

/// Devin stores a message tree (every retry is a new branch). Only the branch that ends at
/// the session's head node is the conversation.
fn devin_turns(conn: &Connection, id: &str, out: &mut Turns) -> Result<()> {
    let head: Option<i64> = conn
        .query_row(
            "SELECT main_chain_id FROM sessions WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let mut statement = conn.prepare(
        "SELECT node_id, parent_node_id, chat_message FROM message_nodes WHERE session_id = ?1",
    )?;
    let mut nodes: HashMap<i64, (Option<i64>, String)> = statement
        .query_map([id], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
        .collect::<rusqlite::Result<_>>()?;

    let mut next = head.or_else(|| nodes.keys().copied().max());
    let mut branch = Vec::new();
    // `remove` also stops a parent cycle in a damaged database.
    while let Some((parent, message)) = next.and_then(|node| nodes.remove(&node)) {
        branch.push(message);
        next = parent;
    }

    for message in branch.iter().rev() {
        let Ok(v) = serde_json::from_str::<Value>(message) else {
            continue;
        };
        match str_of(&v, "role") {
            "user" if v["metadata"]["is_user_input"] != false => {
                out.say("User", &text_of(&v["content"]));
            }
            "assistant" => {
                out.say("Assistant", &text_of(&v["content"]));
                for call in array(&v["tool_calls"]) {
                    out.tool(&call["name"], &call["arguments"]);
                }
            }
            "tool" => out.output(&v["content"]),
            _ => {}
        }
    }
    Ok(())
}

// ----- Cline (JSON files) -----------------------------------------------------

/// Cline wraps what the user typed in `<user_input mode="...">`.
fn strip_user_input(text: &str) -> &str {
    let trimmed = text.trim();
    trimmed
        .strip_prefix("<user_input")
        .and_then(|rest| rest.split_once('>'))
        .map(|(_, body)| body.rsplit_once("</user_input>").map_or(body, |(b, _)| b))
        .unwrap_or(trimmed)
        .trim()
}

fn scan_cline(roots: &Roots, max: usize) -> Vec<IdeSession> {
    let root = roots.home.join(".cline").join("data").join("sessions");
    let logs =
        newest(subdirs(&root).map(|dir| dir.join(format!("{}.messages.json", file_name(&dir)))));
    logs.into_iter()
        .filter_map(|log| {
            let dir = log.path.parent()?;
            let id = file_name(dir);
            let meta = read_json(&dir.join(format!("{id}.json"))).ok()?;
            let title =
                non_empty(&meta["metadata"]["title"]).or_else(|| non_empty(&meta["prompt"]))?;
            let cwd = non_empty(&meta["cwd"]);
            Some(session(
                IdeKind::Cline,
                id,
                strip_user_input(&title),
                cwd,
                log.path,
                log.modified_unix,
                log.size_bytes,
            ))
        })
        .take(max)
        .collect()
}

fn cline_turns(history: &Value, out: &mut Turns) {
    for message in array(&history["messages"]) {
        let user = str_of(message, "role") == "user";
        let role = if user { "User" } else { "Assistant" };
        let say = |out: &mut Turns, text: &str| {
            out.say(role, if user { strip_user_input(text) } else { text });
        };
        if let Some(text) = message["content"].as_str() {
            say(out, text);
            continue;
        }
        for block in array(&message["content"]) {
            match str_of(block, "type") {
                "text" => say(out, str_of(block, "text")),
                "tool_use" => out.tool(&block["name"], &block["input"]),
                "tool_result" => out.output(&block["content"]),
                _ => {}
            }
        }
    }
}

// ----- GitHub Copilot CLI (JSONL events) -------------------------------------

fn scan_copilot(roots: &Roots, max: usize) -> Vec<IdeSession> {
    let root = roots.home.join(".copilot").join("session-state");
    newest(subdirs(&root).map(|dir| dir.join("events.jsonl")))
        .into_iter()
        .filter_map(|log| {
            let (title, cwd) = peek_copilot(&log.path)?;
            let id = file_name(log.path.parent()?);
            Some(session(
                IdeKind::Copilot,
                id,
                &title,
                cwd,
                log.path,
                log.modified_unix,
                log.size_bytes,
            ))
        })
        .take(max)
        .collect()
}

/// `(last prompt, folder)`, or `None` for a session nobody typed into.
fn peek_copilot(path: &Path) -> Option<(String, Option<String>)> {
    let file = File::open(path).ok()?;
    let (mut title, mut cwd) = (None, None);
    for line in BufReader::new(file).lines().map_while(std::io::Result::ok) {
        // Skip tool output and model replies without parsing them.
        if !line.contains("\"user.message\"") && !(cwd.is_none() && line.contains("\"cwd\"")) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let data = &v["data"];
        match str_of(&v, "type") {
            "user.message" => title = non_empty(&data["content"]).or(title),
            "session.start" => cwd = non_empty(&data["context"]["cwd"]).or(cwd),
            "session.context_changed" => cwd = non_empty(&data["cwd"]).or(cwd),
            _ => {}
        }
    }
    Some((title?, cwd))
}

fn copilot_record(v: &Value, out: &mut Turns) {
    let data = &v["data"];
    match str_of(v, "type") {
        "user.message" => out.say("User", str_of(data, "content")),
        "assistant.message" => out.say("Assistant", str_of(data, "content")),
        "tool.execution_start" => out.tool(&data["toolName"], &data["arguments"]),
        "tool.execution_complete" => {
            out.output(
                data["result"]
                    .get("content")
                    .unwrap_or(&data["error"]["message"]),
            );
        }
        _ => {}
    }
}

// ----- Kiro (IDE and CLI keep separate JSONL stores) --------------------------

fn scan_kiro(roots: &Roots, max: usize) -> Vec<IdeSession> {
    let root = roots.home.join(".kiro").join("sessions");
    let mut logs = Vec::new();
    for group in subdirs(&root) {
        if file_name(&group) == "cli" {
            let files = fs::read_dir(&group).into_iter().flatten().flatten();
            logs.extend(
                files
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().is_some_and(|e| e == "jsonl")),
            );
        } else {
            logs.extend(subdirs(&group).map(|dir| dir.join("messages.jsonl")));
        }
    }

    newest(logs.into_iter())
        .into_iter()
        .filter_map(|log| {
            let ide = log.path.file_name().is_some_and(|n| n == "messages.jsonl");
            let (meta_path, fallback_id) = if ide {
                let dir = log.path.parent()?;
                (dir.join("session.json"), file_name(dir))
            } else {
                let stem = log.path.file_stem()?.to_string_lossy().into_owned();
                (log.path.with_extension("json"), stem)
            };
            let meta = read_json(&meta_path).unwrap_or(Value::Null);
            // A session without a prompt is an empty tab, not a conversation.
            let prompt = first_kiro_prompt(&log.path)?;
            let id = non_empty(&meta["id"]).unwrap_or(fallback_id);
            let title = non_empty(&meta["title"]).unwrap_or(prompt);
            let cwd = non_empty(&meta["cwd"]).or_else(|| non_empty(&meta["workspacePaths"][0]));
            Some(session(
                IdeKind::Kiro,
                id,
                &title,
                cwd,
                log.path,
                log.modified_unix,
                log.size_bytes,
            ))
        })
        .take(max)
        .collect()
}

fn first_kiro_prompt(path: &Path) -> Option<String> {
    json_lines(path).ok()?.find_map(|v| {
        let mut turns = Turns {
            mode: ContextMode::ChatOnly,
            list: Vec::new(),
        };
        kiro_record(&v, &mut turns);
        turns
            .list
            .into_iter()
            .find(|t| t.role == "User")
            .map(|t| t.text)
    })
}

fn kiro_record(v: &Value, out: &mut Turns) {
    if let Some(payload) = v.get("payload") {
        match str_of(payload, "type") {
            "user" => out.say("User", str_of(payload, "content")),
            "assistant" if str_of(payload, "operationType") != "Reasoning" => {
                out.say("Assistant", str_of(payload, "content"));
            }
            "tool_call" => out.tool(&payload["toolName"], &payload["args"]),
            "tool_result" => out.output(&payload["content"]),
            _ => {}
        }
        return;
    }
    for block in array(&v["data"]["content"]) {
        let data = &block["data"];
        match (str_of(v, "kind"), str_of(block, "kind")) {
            ("Prompt", "text") => out.say("User", &text_of(data)),
            ("AssistantMessage", "text") => out.say("Assistant", &text_of(data)),
            ("AssistantMessage", "toolUse") => out.tool(&data["name"], &data["input"]),
            ("ToolResults", "toolResult") => out.output(&data["content"]),
            _ => {}
        }
    }
}

// ----- DeepSeek Harness (zstd-compressed JSONL) ------------------------------

/// The harness appends one zstd frame per flush, so a log is many frames back to back.
fn read_zstd(path: &Path) -> Result<Vec<u8>> {
    let bytes = fs::read(path).with_context(|| format!("Failed to read {}", path.display()))?;
    let mut input = bytes.as_slice();
    let mut out = Vec::new();
    while !input.is_empty() {
        // Stop at a torn frame (a session being written) and keep what came before it.
        let Ok(mut frame) = StreamingDecoder::new(&mut input) else {
            break;
        };
        if frame.read_to_end(&mut out).is_err() {
            break;
        }
    }
    if out.is_empty() && !bytes.is_empty() {
        return Err(anyhow!("Not a zstd session log: {}", path.display()));
    }
    Ok(out)
}

fn scan_deepseek(roots: &Roots, max: usize) -> Vec<IdeSession> {
    let root = roots.home.join(".dsh").join("sessions");
    let logs = subdirs(&root)
        .flat_map(|project| subdirs(&project))
        .map(|dir| {
            let current = dir.join("session.v4.jsonl.zstd");
            if current.is_file() {
                current
            } else {
                dir.join("session.jsonl.zstd")
            }
        });
    newest(logs)
        .into_iter()
        .filter_map(|log| {
            let (title, cwd) = peek_deepseek(&log.path)?;
            let id = file_name(log.path.parent()?);
            Some(session(
                IdeKind::Deepseek,
                id,
                &title,
                cwd,
                log.path,
                log.modified_unix,
                log.size_bytes,
            ))
        })
        .take(max)
        .collect()
}

/// `(title, folder)`, or `None` for a session nobody typed into.
fn peek_deepseek(path: &Path) -> Option<(String, Option<String>)> {
    let log = read_zstd(path).ok()?;
    let (mut title, mut prompt, mut cwd) = (None, None, None);
    for line in log.split(|b| *b == b'\n') {
        // Streamed chunks dominate these logs; parse only the three records needed.
        let line = String::from_utf8_lossy(line);
        if ![
            "\"user/message\"",
            "\"session/title\"",
            "\"type\":\"session\"",
        ]
        .iter()
        .any(|marker| line.contains(marker))
        {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match str_of(&v, "type") {
            "session" => cwd = non_empty(&v["cwd"]),
            "session/title" => title = non_empty(&v["data"]["title"]).or(title),
            "user/message" => {
                let mut turns = Turns {
                    mode: ContextMode::ChatOnly,
                    list: Vec::new(),
                };
                deepseek_record(&v, &mut turns);
                prompt = turns.list.pop().map(|t| t.text).or(prompt);
            }
            _ => {}
        }
    }
    let prompt = prompt?;
    Some((title.unwrap_or(prompt), cwd))
}

fn deepseek_record(v: &Value, out: &mut Turns) {
    let data = &v["data"];
    match str_of(v, "type") {
        // Other sources (`skill-catalog`, `runtime-context`, ...) are injected by the harness.
        "user/message" if data["source"]["kind"] == "user" => {
            out.say("User", &text_of(&data["content"]));
        }
        "assistant/message" => {
            for part in array(&data["message"]["content"]) {
                if str_of(part, "type") == "text" {
                    out.say("Assistant", str_of(part, "text"));
                }
            }
        }
        "tool/call" => out.tool(&data["name"], &data["arguments"]),
        "tool/result" => out.output(&data["message"]["content"]),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn jsonl(path: &Path, records: &[Value]) {
        let text: String = records.iter().map(|r| format!("{r}\n")).collect();
        write(path, &text);
    }

    fn db(path: &Path, schema: &str) -> Connection {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(schema).unwrap();
        conn
    }

    fn said(turns: &[Turn]) -> Vec<(&str, &str)> {
        turns.iter().map(|t| (t.role, t.text.as_str())).collect()
    }

    fn ids(sessions: &[IdeSession]) -> Vec<&str> {
        sessions.iter().map(|s| s.id.as_str()).collect()
    }

    fn roles(turns: &[Turn]) -> Vec<&str> {
        turns.iter().map(|t| t.role).collect()
    }

    const V1: &str = "
        CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT, time_updated INTEGER, time_archived INTEGER);
        CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
        CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, data TEXT);";
    const V2: &str = "
        CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT, time_updated INTEGER, time_archived INTEGER);
        CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, time_created INTEGER, data TEXT);";

    fn v1_session(
        c: &Connection,
        id: &str,
        parent: Option<&str>,
        updated: i64,
        archived: Option<i64>,
    ) {
        c.execute(
            "INSERT INTO session VALUES (?1, ?2, 'E:/proj', ?3, ?4, ?5)",
            rusqlite::params![id, parent, format!("title {id}"), updated, archived],
        )
        .unwrap();
    }

    fn v1_message(c: &Connection, session: &str, id: &str, at: i64, role: &str, parts: &[Value]) {
        c.execute(
            "INSERT INTO message VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![id, session, at, json!({ "role": role }).to_string()],
        )
        .unwrap();
        for (i, part) in parts.iter().enumerate() {
            c.execute(
                "INSERT INTO part VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    format!("{id}-{i}"),
                    id,
                    session,
                    at + i as i64,
                    part.to_string()
                ],
            )
            .unwrap();
        }
    }

    #[test]
    fn kilo_lists_top_level_sessions_and_reads_their_messages() {
        let home = tempfile::tempdir().unwrap();
        let roots = Roots::under(home.path());
        let c = db(&roots.data.join("kilo").join("kilo.db"), V1);
        v1_session(&c, "ses_main", None, 1_700_000_000_000, None);
        v1_session(&c, "ses_child", Some("ses_main"), 1_700_000_001_000, None);
        v1_session(&c, "ses_archived", None, 1_700_000_002_000, Some(1));
        v1_session(&c, "ses_empty", None, 1_700_000_003_000, None);
        v1_message(
            &c,
            "ses_main",
            "m1",
            1,
            "user",
            &[
                json!({"type":"text","text":"fix the bug"}),
                json!({"type":"text","text":"<path>injected file</path>","synthetic":true}),
            ],
        );
        v1_message(
            &c,
            "ses_main",
            "m2",
            10,
            "assistant",
            &[
                json!({"type":"reasoning","text":"hidden"}),
                json!({"type":"tool","tool":"bash","state":{"input":{"command":"ls"},"output":"a.rs"}}),
                json!({"type":"text","text":"done"}),
            ],
        );
        v1_message(
            &c,
            "ses_child",
            "m3",
            20,
            "user",
            &[json!({"type":"text","text":"sub task"})],
        );
        v1_message(
            &c,
            "ses_archived",
            "m4",
            30,
            "user",
            &[json!({"type":"text","text":"old"})],
        );
        drop(c);

        let found = scan(IdeKind::Kilo, &roots, 10);
        assert_eq!(ids(&found), ["ses_main"]);
        assert_eq!(found[0].title, "title ses_main");
        assert_eq!(found[0].cwd.as_deref(), Some("E:/proj"));
        assert_eq!(found[0].modified_unix, 1_700_000_000);
        assert!(found[0].size_bytes > 0);

        let chat = turns(&found[0], ContextMode::ChatOnly).unwrap();
        assert_eq!(
            said(&chat),
            [("User", "fix the bug"), ("Assistant", "done")]
        );
        let full = turns(&found[0], ContextMode::FullTrace).unwrap();
        assert_eq!(roles(&full), ["User", "Tool", "Tool Output", "Assistant"]);
        assert!(full[1].text.contains("bash") && full[1].text.contains("ls"));
        assert_eq!(full[2].text, "a.rs");
    }

    #[test]
    fn opencode_reads_both_database_generations() {
        let home = tempfile::tempdir().unwrap();
        let roots = Roots::under(home.path());
        let c = db(
            &roots.data.join("opencode").join("opencode.db"),
            &format!("{V1}{V2}"),
        );
        v1_session(&c, "ses_old", None, 1_000_000, None);
        v1_message(
            &c,
            "ses_old",
            "m1",
            1,
            "user",
            &[json!({"type":"text","text":"old question"})],
        );
        v1_session(&c, "ses_both", None, 2_000_000, None);
        v1_message(
            &c,
            "ses_both",
            "m2",
            1,
            "user",
            &[json!({"type":"text","text":"stale copy"})],
        );
        for (id, updated) in [("ses_both", 3_000_000), ("ses_new", 4_000_000)] {
            c.execute(
                "INSERT INTO session_v2 VALUES (?1, NULL, 'E:/proj', ?2, ?3, NULL)",
                rusqlite::params![id, format!("title {id}"), updated],
            )
            .unwrap();
            let rows = [
                ("user", json!({"text":"new question"})),
                ("synthetic", json!({"text":"shell finished"})),
                (
                    "assistant",
                    json!({"content":[
                        {"type":"reasoning","text":"hidden"},
                        {"type":"tool","name":"read","state":{"input":{"path":"a.rs"},"content":[{"type":"text","text":"fn main"}]}},
                        {"type":"text","text":"new answer"}
                    ]}),
                ),
            ];
            for (seq, (kind, data)) in rows.iter().enumerate() {
                c.execute(
                    "INSERT INTO session_message VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
                    rusqlite::params![
                        format!("{id}-{seq}"),
                        id,
                        kind,
                        seq as i64,
                        data.to_string()
                    ],
                )
                .unwrap();
            }
        }
        drop(c);

        let found = scan(IdeKind::Opencode, &roots, 10);
        assert_eq!(ids(&found), ["ses_new", "ses_both", "ses_old"]);
        let both = turns(&found[1], ContextMode::ChatOnly).unwrap();
        assert_eq!(
            said(&both),
            [("User", "new question"), ("Assistant", "new answer")]
        );
        let old = turns(&found[2], ContextMode::ChatOnly).unwrap();
        assert_eq!(said(&old), [("User", "old question")]);
        let full = turns(&found[0], ContextMode::FullTrace).unwrap();
        assert_eq!(roles(&full), ["User", "Tool", "Tool Output", "Assistant"]);
        assert_eq!(full[2].text, "fn main");
    }

    #[test]
    fn devin_follows_only_the_active_branch() {
        let home = tempfile::tempdir().unwrap();
        let roots = Roots::under(home.path());
        let c = db(
            &roots.app_data.join("devin").join("cli").join("sessions.db"),
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, working_directory TEXT, title TEXT, last_activity_at INTEGER, main_chain_id INTEGER, hidden INTEGER);
             CREATE TABLE message_nodes (row_id INTEGER PRIMARY KEY, session_id TEXT, node_id INTEGER, parent_node_id INTEGER, chat_message TEXT);",
        );
        c.execute_batch(
            "INSERT INTO sessions VALUES ('quiet-fox', 'E:/proj', 'Fix login', 1700000000, 5, 0);
             INSERT INTO sessions VALUES ('hidden-owl', 'E:/proj', 'Hidden', 1700000001, 0, 1);",
        )
        .unwrap();
        let node = |session: &str, id: i64, parent: Option<i64>, message: Value| {
            c.execute(
                "INSERT INTO message_nodes (session_id, node_id, parent_node_id, chat_message) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![session, id, parent, message.to_string()],
            )
            .unwrap();
        };
        node(
            "quiet-fox",
            0,
            None,
            json!({"role":"system","content":"rules"}),
        );
        node(
            "quiet-fox",
            1,
            Some(0),
            json!({"role":"assistant","content":"abandoned answer"}),
        );
        node(
            "quiet-fox",
            2,
            None,
            json!({"role":"system","content":"rules"}),
        );
        node(
            "quiet-fox",
            3,
            Some(2),
            json!({"role":"user","content":"why does login fail"}),
        );
        node(
            "quiet-fox",
            4,
            Some(3),
            json!({"role":"assistant","content":"","tool_calls":[{"name":"exec","arguments":{"command":"cargo test"}}]}),
        );
        node(
            "quiet-fox",
            6,
            Some(4),
            json!({"role":"tool","content":"1 failed"}),
        );
        node(
            "quiet-fox",
            5,
            Some(6),
            json!({"role":"assistant","content":"token expired"}),
        );
        node(
            "hidden-owl",
            0,
            None,
            json!({"role":"user","content":"secret"}),
        );
        drop(c);

        let found = scan(IdeKind::Devin, &roots, 10);
        assert_eq!(ids(&found), ["quiet-fox"]);
        assert_eq!(found[0].title, "Fix login");
        assert_eq!(found[0].modified_unix, 1_700_000_000);

        let chat = turns(&found[0], ContextMode::ChatOnly).unwrap();
        assert_eq!(
            said(&chat),
            [
                ("User", "why does login fail"),
                ("Assistant", "token expired")
            ]
        );
        let full = turns(&found[0], ContextMode::FullTrace).unwrap();
        assert_eq!(roles(&full), ["User", "Tool", "Tool Output", "Assistant"]);
    }

    #[test]
    fn full_history_keeps_worker_cli_tool_io_whole() {
        let home = tempfile::tempdir().unwrap();
        let roots = Roots::under(home.path());
        let dir = home
            .path()
            .join(".cline")
            .join("data")
            .join("sessions")
            .join("a1");
        let path = format!("{}ARGS_END", "x".repeat(500));
        let output = format!("{}OUTPUT_END", "y".repeat(3_000));
        write(
            &dir.join("a1.json"),
            &json!({"session_id":"a1","cwd":"E:/proj","prompt":"go","metadata":{}}).to_string(),
        );
        write(&dir.join("a1.messages.json"), &json!({"messages":[
            {"role":"user","content":[{"type":"text","text":"go"}]},
            {"role":"assistant","content":[{"type":"tool_use","name":"read_file","input":{"path": path}}]},
            {"role":"user","content":[{"type":"tool_result","content": output}]}
        ]}).to_string());

        let found = scan(IdeKind::Cline, &roots, 10);
        let history = turns(&found[0], ContextMode::FullHistory).unwrap();
        assert_eq!(roles(&history), ["User", "Tool", "Tool Output"]);
        assert!(history[1].text.contains("ARGS_END"));
        assert!(history[2].text.ends_with("OUTPUT_END"));
        let trace = turns(&found[0], ContextMode::FullTrace).unwrap();
        assert!(!trace[1].text.contains("ARGS_END") && !trace[2].text.contains("OUTPUT_END"));
    }

    #[test]
    fn cline_reads_its_history_and_strips_input_wrappers() {
        let home = tempfile::tempdir().unwrap();
        let roots = Roots::under(home.path());
        let dir = home
            .path()
            .join(".cline")
            .join("data")
            .join("sessions")
            .join("a1");
        write(&dir.join("a1.json"), &json!({"session_id":"a1","cwd":"E:/proj","prompt":"<user_input mode=\"act\">add tests</user_input>","metadata":{}}).to_string());
        write(&dir.join("a1.messages.json"), &json!({"messages":[
            {"role":"user","content":[{"type":"text","text":"<user_input mode=\"act\">add tests</user_input>"}]},
            {"role":"assistant","content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":"ok"},{"type":"tool_use","name":"read_file","input":{"path":"a.rs"}}]},
            {"role":"user","content":[{"type":"tool_result","content":"fn main"}]}
        ]}).to_string());

        let found = scan(IdeKind::Cline, &roots, 10);
        assert_eq!(ids(&found), ["a1"]);
        assert_eq!(found[0].title, "add tests");
        assert_eq!(found[0].cwd.as_deref(), Some("E:/proj"));

        let chat = turns(&found[0], ContextMode::ChatOnly).unwrap();
        assert_eq!(said(&chat), [("User", "add tests"), ("Assistant", "ok")]);
        let full = turns(&found[0], ContextMode::FullTrace).unwrap();
        assert_eq!(roles(&full), ["User", "Assistant", "Tool", "Tool Output"]);
    }

    #[test]
    fn copilot_reads_its_event_log() {
        let home = tempfile::tempdir().unwrap();
        let roots = Roots::under(home.path());
        let state = home.path().join(".copilot").join("session-state");
        jsonl(
            &state.join("c1").join("events.jsonl"),
            &[
                json!({"type":"session.start","data":{"context":{"cwd":"E:/proj"}}}),
                json!({"type":"user.message","data":{"content":"hello","transformedContent":"<ctx>hello</ctx>"}}),
                json!({"type":"tool.execution_start","data":{"toolName":"view","arguments":{"path":"a.rs"}}}),
                json!({"type":"tool.execution_complete","data":{"success":true,"result":{"content":"fn main"}}}),
                json!({"type":"assistant.message","data":{"content":""}}),
                json!({"type":"assistant.message","data":{"content":"hi"}}),
            ],
        );
        jsonl(
            &state.join("empty").join("events.jsonl"),
            &[json!({"type":"session.start","data":{}})],
        );

        let found = scan(IdeKind::Copilot, &roots, 10);
        assert_eq!(ids(&found), ["c1"]);
        assert_eq!(found[0].title, "hello");
        assert_eq!(found[0].cwd.as_deref(), Some("E:/proj"));

        let chat = turns(&found[0], ContextMode::ChatOnly).unwrap();
        assert_eq!(said(&chat), [("User", "hello"), ("Assistant", "hi")]);
        let full = turns(&found[0], ContextMode::FullTrace).unwrap();
        assert_eq!(roles(&full), ["User", "Tool", "Tool Output", "Assistant"]);
    }

    #[test]
    fn kiro_reads_both_ide_and_cli_stores() {
        let home = tempfile::tempdir().unwrap();
        let roots = Roots::under(home.path());
        let sessions = home.path().join(".kiro").join("sessions");

        let ide = sessions.join("abc123").join("sess_1");
        write(
            &ide.join("session.json"),
            &json!({"id":"sess_1","title":"IDE chat","workspacePaths":["E:/proj"]}).to_string(),
        );
        jsonl(
            &ide.join("messages.jsonl"),
            &[
                json!({"payload":{"type":"user","content":"ide question"}}),
                json!({"payload":{"type":"assistant","operationType":"Reasoning","content":"hidden"}}),
                json!({"payload":{"type":"tool_call","toolName":"read","args":{"path":"a.rs"}}}),
                json!({"payload":{"type":"tool_result","content":"fn main"}}),
                json!({"payload":{"type":"assistant","operationType":"Say","content":"ide answer"}}),
            ],
        );

        write(
            &sessions.join("cli").join("u1.json"),
            &json!({"session_id":"u1","cwd":"E:/cli","title":"CLI chat"}).to_string(),
        );
        jsonl(
            &sessions.join("cli").join("u1.jsonl"),
            &[
                json!({"kind":"Prompt","data":{"content":[{"kind":"text","data":"cli question"}]}}),
                json!({"kind":"AssistantMessage","data":{"content":[{"kind":"thinking","data":{"text":"hidden"}},{"kind":"text","data":"cli answer"},{"kind":"toolUse","data":{"name":"shell","input":{"cmd":"ls"}}}]}}),
                json!({"kind":"ToolResults","data":{"content":[{"kind":"toolResult","data":{"content":[{"kind":"text","data":"a.rs"}]}}]}}),
            ],
        );
        write(
            &sessions.join("cli").join("u2.json"),
            &json!({"session_id":"u2","title":"never used"}).to_string(),
        );
        write(&sessions.join("cli").join("u2.jsonl"), "");

        let mut found = scan(IdeKind::Kiro, &roots, 10);
        found.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(ids(&found), ["sess_1", "u1"]);
        assert_eq!(
            (found[0].title.as_str(), found[1].title.as_str()),
            ("IDE chat", "CLI chat")
        );
        assert_eq!(found[1].cwd.as_deref(), Some("E:/cli"));

        let chat = turns(&found[0], ContextMode::ChatOnly).unwrap();
        assert_eq!(
            said(&chat),
            [("User", "ide question"), ("Assistant", "ide answer")]
        );
        let cli = turns(&found[1], ContextMode::FullTrace).unwrap();
        assert_eq!(roles(&cli), ["User", "Assistant", "Tool", "Tool Output"]);
        assert_eq!(cli[3].text, "a.rs");
    }

    #[test]
    fn deepseek_reads_logs_made_of_many_compressed_frames() {
        let home = tempfile::tempdir().unwrap();
        let roots = Roots::under(home.path());
        let dir = home
            .path()
            .join(".dsh")
            .join("sessions")
            .join("--proj--")
            .join("session-1");
        let frame = |records: &[Value]| {
            let text: String = records.iter().map(|r| format!("{r}\n")).collect();
            ruzstd::encoding::compress_to_vec(
                text.as_bytes(),
                ruzstd::encoding::CompressionLevel::Fastest,
            )
        };
        let user = |kind: &str, text: &str| json!({"type":"user/message","data":{"source":{"kind":kind},"content":[{"type":"text","text":text}]}});
        let mut log = frame(&[json!({"type":"session","id":"session-1","cwd":"E:/proj"})]);
        log.extend(frame(&[
            user("runtime-context", "injected"),
            user("user", "explain this"),
        ]));
        log.extend(frame(&[
            json!({"type":"assistant/message","data":{"message":{"content":[{"type":"reasoning","text":"hidden"},{"type":"text","text":"it parses"}]}}}),
            json!({"type":"tool/call","data":{"name":"read","arguments":"{\"path\":\"a.rs\"}"}}),
            json!({"type":"tool/result","data":{"message":{"content":[{"type":"text","text":"fn main"}]}}}),
            json!({"type":"session/title","data":{"title":"Explain parser"}}),
        ]));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("session.v4.jsonl.zstd"), log).unwrap();

        let found = scan(IdeKind::Deepseek, &roots, 10);
        assert_eq!(ids(&found), ["session-1"]);
        assert_eq!(found[0].title, "Explain parser");
        assert_eq!(found[0].cwd.as_deref(), Some("E:/proj"));

        let chat = turns(&found[0], ContextMode::ChatOnly).unwrap();
        assert_eq!(
            said(&chat),
            [("User", "explain this"), ("Assistant", "it parses")]
        );
        let full = turns(&found[0], ContextMode::FullTrace).unwrap();
        assert_eq!(roles(&full), ["User", "Assistant", "Tool", "Tool Output"]);
    }

    #[test]
    fn worker_cli_tool_text_is_redacted_before_it_is_cut() {
        let url = "postgres://admin:Zq9vLm2Rt7Kp4Wx8Nc3Bd6Fh1Js5@db.internal/app";
        let mut out = Turns {
            mode: ContextMode::FullTrace,
            list: Vec::new(),
        };
        // Both passwords straddle their entry cap, which would take away the `@` that marks them.
        out.tool(
            &json!("shell"),
            &json!(format!("{} {url}", "x".repeat(200))),
        );
        out.tool(
            &json!("shell"),
            &json!({ "command": format!("{} {url}", "x".repeat(190)) }),
        );
        out.output(&json!(format!("{} {url}", "y".repeat(860))));
        assert_eq!(out.list.len(), 3);
        for turn in out.list {
            assert!(!turn.text.contains("Zq9v"), "{}: {}", turn.role, turn.text);
        }
    }

    #[test]
    fn titles_taken_from_a_database_are_redacted() {
        let home = tempfile::tempdir().unwrap();
        let roots = Roots::under(home.path());
        let c = db(&roots.data.join("kilo").join("kilo.db"), V1);
        c.execute(
            "INSERT INTO session VALUES ('s', NULL, 'E:/proj', 'key sk-ant-abcdefghijklmnop123', 1000, NULL)",
            [],
        )
        .unwrap();
        v1_message(
            &c,
            "s",
            "m1",
            1,
            "user",
            &[json!({"type":"text","text":"hi"})],
        );
        drop(c);

        let found = scan(IdeKind::Kilo, &roots, 10);
        assert_eq!(found[0].title, "key [REDACTED]");
    }
}
