//! Turn raw backend stdout/stderr lines into compact activity log entries.
//!
//! Every supported backend emits newline-delimited JSON events; showing them
//! verbatim would drown the log, so each event is reduced to one short line.

use serde_json::Value;

const MAX_LINE_CHARS: usize = 220;
const MAX_THINKING_CHARS: usize = 1200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityKind {
    Info,
    Event,
    Text,
    Thinking,
    Tool,
    Warn,
    Error,
}

/// Reasoning / chain-of-thought text (newlines preserved; the TUI wraps it into dim lines).
fn thinking_entry(text: &str) -> Option<(ActivityKind, String)> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut kept: String = trimmed.chars().take(MAX_THINKING_CHARS).collect();
    if trimmed.chars().count() > MAX_THINKING_CHARS {
        kept.push('…');
    }
    Some((ActivityKind::Thinking, kept))
}

/// Summarize one line of backend stdout. Returns `None` for blank lines.
pub fn summarize_stdout_line(line: &str) -> Option<(ActivityKind, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.starts_with('{') {
        if trimmed.starts_with("[chain") {
            return Some((ActivityKind::Info, truncate(trimmed)));
        }
        return Some((ActivityKind::Event, truncate(trimmed)));
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(val) => summarize_json(&val),
        Err(_) => Some((ActivityKind::Event, truncate(trimmed))),
    }
}

/// Summarize one line of backend stderr.
pub fn summarize_stderr_line(line: &str) -> Option<(ActivityKind, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let kind = if lower.contains("error") || lower.contains("fatal") {
        ActivityKind::Error
    } else {
        ActivityKind::Warn
    };
    Some((kind, truncate(trimmed)))
}

fn summarize_json(val: &Value) -> Option<(ActivityKind, String)> {
    let ty = val.get("type").and_then(Value::as_str).unwrap_or("event");

    // opencode / kilo (`--thinking`) emit `reasoning` events carrying the thought text.
    if ty == "reasoning" {
        let text = val
            .get("part")
            .and_then(|p| p.get("text"))
            .or_else(|| val.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("");
        return thinking_entry(text);
    }

    // opencode / kilo wrap payloads in `part`.
    if let Some(part) = val.get("part") {
        if let Some(text) = part.get("text").and_then(Value::as_str)
            && !text.trim().is_empty()
        {
            return Some((ActivityKind::Text, truncate(text.trim())));
        }
        if let Some(tool) = part.get("tool").and_then(Value::as_str) {
            let state = part.get("state");
            let status = state
                .and_then(|s| s.get("status"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let title = state
                .and_then(|s| s.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let mut line = format!("tool: {tool}");
            if !status.is_empty() {
                line.push_str(&format!(" [{status}]"));
            }
            if !title.is_empty() {
                line.push(' ');
                line.push_str(title);
            }
            return Some((ActivityKind::Tool, truncate(&line)));
        }
    }

    match ty {
        "hook_event" => None,
        "thinking" => {
            let text = val
                .get("thinking")
                .or_else(|| val.get("text"))
                .or_else(|| val.get("delta"))
                .or_else(|| val.get("content"))
                .and_then(Value::as_str)
                .unwrap_or("");
            thinking_entry(text)
        }
        "agent_event" => summarize_cline_agent_event(val),
        "run_result" => summarize_cline_run_result(val),
        "session" => {
            let sid = val
                .get("sessionId")
                .or_else(|| val.get("session_id"))
                .or_else(|| val.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if sid.is_empty() {
                Some((ActivityKind::Info, "session".to_string()))
            } else {
                Some((ActivityKind::Info, format!("session: {sid}")))
            }
        }
        "status" => summarize_deepseek_status(val),
        "tool_call" => summarize_deepseek_tool_call(val),
        "tool_result" => summarize_deepseek_tool_result(val),
        "text" => {
            let text = val
                .get("text")
                .or_else(|| val.get("delta"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if text.is_empty() {
                None
            } else {
                Some((ActivityKind::Text, truncate(text)))
            }
        }
        "final" => summarize_deepseek_final(val),
        "error" => Some((
            ActivityKind::Error,
            truncate(&format!("error: {}", error_message(val))),
        )),
        "step_start" => Some((ActivityKind::Info, "step start".to_string())),
        "step_finish" => {
            let reason = val
                .get("part")
                .and_then(|p| p.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if reason.is_empty() {
                Some((ActivityKind::Info, "step finish".to_string()))
            } else {
                Some((ActivityKind::Info, format!("step finish ({reason})")))
            }
        }
        "message" => {
            let role = val.get("role").and_then(Value::as_str).unwrap_or("");
            if role == "assistant"
                && let Some(content) = val.get("content").and_then(Value::as_str)
                && !content.trim().is_empty()
            {
                return Some((ActivityKind::Text, truncate(content.trim())));
            }
            Some((ActivityKind::Info, format!("message ({role})")))
        }
        "assistant" => {
            let text = val
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|i| i.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            if text.trim().is_empty() {
                // Claude Code `stream-json` carries reasoning as `thinking` content blocks.
                let thought = val
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|i| i.get("thinking").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                if let Some(entry) = thinking_entry(&thought) {
                    return Some(entry);
                }
                Some((ActivityKind::Event, "assistant".to_string()))
            } else {
                Some((ActivityKind::Text, truncate(text.trim())))
            }
        }
        "result" => {
            let is_error = val
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let text = val.get("result").and_then(Value::as_str).unwrap_or("");
            let kind = if is_error {
                ActivityKind::Error
            } else {
                ActivityKind::Info
            };
            Some((kind, truncate(&format!("result: {text}"))))
        }
        "item.completed" => Some(summarize_codex_item(val)),
        "thread.started" | "session.created" | "init" => {
            let sid = val
                .get("thread_id")
                .or_else(|| val.get("session_id"))
                .or_else(|| val.get("sessionID"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if sid.is_empty() {
                Some((ActivityKind::Info, ty.to_string()))
            } else {
                Some((ActivityKind::Info, format!("{ty}: {sid}")))
            }
        }
        other => Some((
            ActivityKind::Event,
            truncate(&format!("{other}: {}", compact(val))),
        )),
    }
}

fn summarize_cline_agent_event(val: &Value) -> Option<(ActivityKind, String)> {
    let ev = val.get("event")?;
    let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
    match ev_type {
        "iteration_start" => {
            let n = ev.get("iteration").and_then(Value::as_u64).unwrap_or(1);
            Some((ActivityKind::Info, format!("step start (iteration {n})")))
        }
        "iteration_end" | "usage" => None,
        "content_start" => {
            let ct = ev.get("contentType").and_then(Value::as_str).unwrap_or("");
            if ct == "tool" {
                let tool = ev.get("toolName").and_then(Value::as_str).unwrap_or("tool");
                let hint = ev
                    .get("input")
                    .map(cline_tool_input_hint)
                    .unwrap_or_default();
                let line = if hint.is_empty() {
                    format!("tool: {tool}")
                } else {
                    format!("tool: {tool} {hint}")
                };
                Some((ActivityKind::Tool, truncate(&line)))
            } else {
                // Skip token-by-token reasoning/text deltas; wait for `content_end`.
                None
            }
        }
        "content_end" => {
            let ct = ev.get("contentType").and_then(Value::as_str).unwrap_or("");
            if ct == "text" {
                let text = ev.get("text").and_then(Value::as_str).unwrap_or("").trim();
                if text.is_empty() {
                    None
                } else {
                    Some((ActivityKind::Text, truncate(text)))
                }
            } else if ct == "reasoning" {
                let text = ev
                    .get("reasoning")
                    .or_else(|| ev.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                thinking_entry(text)
            } else {
                None
            }
        }
        "done" => {
            let reason = ev
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("completed");
            let kind = if matches!(reason, "error" | "failed" | "aborted") {
                ActivityKind::Error
            } else {
                ActivityKind::Info
            };
            Some((kind, format!("done ({reason})")))
        }
        "error" => Some((
            ActivityKind::Error,
            truncate(&format!("error: {}", error_message(ev))),
        )),
        _ => None,
    }
}

fn summarize_cline_run_result(val: &Value) -> Option<(ActivityKind, String)> {
    let reason = val
        .get("finishReason")
        .and_then(Value::as_str)
        .unwrap_or("completed");
    let model = val
        .get("model")
        .and_then(|m| m.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let kind = if matches!(reason, "error" | "failed" | "aborted" | "max_mistakes") {
        ActivityKind::Error
    } else {
        ActivityKind::Info
    };
    let line = if model.is_empty() {
        format!("result: {reason}")
    } else {
        format!("result: {reason} ({model})")
    };
    Some((kind, truncate(&line)))
}

fn cline_tool_input_hint(input: &Value) -> String {
    if let Some(cmd) = input.get("command").and_then(Value::as_str) {
        return cmd.to_string();
    }
    if let Some(path) = input.get("path").and_then(Value::as_str) {
        return path.to_string();
    }
    if let Some(files) = input.get("files").and_then(Value::as_array) {
        let paths: Vec<&str> = files
            .iter()
            .filter_map(|f| f.get("path").and_then(Value::as_str).or_else(|| f.as_str()))
            .collect();
        if !paths.is_empty() {
            return paths.join(", ");
        }
    }
    if let Some(pattern) = input
        .get("pattern")
        .or_else(|| input.get("query"))
        .and_then(Value::as_str)
    {
        return pattern.to_string();
    }
    String::new()
}

fn summarize_deepseek_status(val: &Value) -> Option<(ActivityKind, String)> {
    let phase = val.get("phase").and_then(Value::as_str).unwrap_or("");
    match phase {
        "step_start" => {
            let step = val.get("step").and_then(Value::as_u64).unwrap_or(1);
            Some((ActivityKind::Info, format!("step start (step {step})")))
        }
        "turn_end" => {
            if let Some(reason) = val.get("reason")
                && reason.get("kind").and_then(Value::as_str) == Some("error")
            {
                let msg = reason
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("error");
                return Some((ActivityKind::Error, truncate(&format!("error: {msg}"))));
            }
            None
        }
        _ => None,
    }
}

fn summarize_deepseek_tool_call(val: &Value) -> Option<(ActivityKind, String)> {
    let tool = val
        .get("tool")
        .or_else(|| val.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("tool");
    let input = val.get("input").or_else(|| val.get("arguments"));
    let hint = input
        .map(|v| {
            if let Some(fp) = v.get("file_path").and_then(Value::as_str) {
                fp.to_string()
            } else {
                cline_tool_input_hint(v)
            }
        })
        .unwrap_or_default();
    let line = if hint.is_empty() {
        format!("tool: {tool}")
    } else {
        format!("tool: {tool} {hint}")
    };
    Some((ActivityKind::Tool, truncate(&line)))
}

fn summarize_deepseek_tool_result(val: &Value) -> Option<(ActivityKind, String)> {
    let status = val.get("status").and_then(Value::as_str).unwrap_or("");
    if matches!(status, "error" | "failed") {
        let msg = val
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| val.get("result").and_then(Value::as_str))
            .unwrap_or("tool failed");
        Some((ActivityKind::Error, truncate(&format!("tool error: {msg}"))))
    } else {
        None
    }
}

fn summarize_deepseek_final(val: &Value) -> Option<(ActivityKind, String)> {
    let kind = val
        .get("reason")
        .and_then(|r| r.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("completed");
    if matches!(kind, "error" | "failed" | "aborted") {
        let msg = val
            .get("reason")
            .and_then(|r| r.get("error"))
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or(kind);
        Some((ActivityKind::Error, truncate(&format!("error: {msg}"))))
    } else {
        Some((ActivityKind::Info, format!("result: {kind}")))
    }
}

fn summarize_codex_item(val: &Value) -> (ActivityKind, String) {
    let item = val.get("item");
    let item_type = item
        .and_then(|i| i.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match item_type {
        "agent_message" => {
            let text = item
                .and_then(|i| i.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            (ActivityKind::Text, truncate(text.trim()))
        }
        "reasoning"
            if item
                .and_then(|i| i.get("text"))
                .and_then(Value::as_str)
                .is_some_and(|t| !t.trim().is_empty()) =>
        {
            let text = item
                .and_then(|i| i.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            thinking_entry(text).unwrap_or((ActivityKind::Event, String::new()))
        }
        "command_execution" => {
            let command = item
                .and_then(|i| i.get("command"))
                .and_then(Value::as_str)
                .unwrap_or("");
            (ActivityKind::Tool, truncate(&format!("tool: {command}")))
        }
        other => (
            ActivityKind::Event,
            truncate(&format!("item.completed: {other}")),
        ),
    }
}

fn error_message(val: &Value) -> String {
    if let Some(err) = val.get("error") {
        if let Some(msg) = err
            .get("data")
            .and_then(|d| d.get("message"))
            .and_then(Value::as_str)
        {
            return msg.to_string();
        }
        if let Some(msg) = err.get("message").and_then(Value::as_str) {
            return msg.to_string();
        }
        if let Some(s) = err.as_str() {
            return s.to_string();
        }
        return compact(err);
    }
    val.get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| compact(val))
}

fn compact(val: &Value) -> String {
    serde_json::to_string(val).unwrap_or_default()
}

fn truncate(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= MAX_LINE_CHARS {
        return trimmed.to_string();
    }
    let kept: String = trimmed.chars().take(MAX_LINE_CHARS - 1).collect();
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_opencode_events() {
        let (kind, text) =
            summarize_stdout_line(r#"{"type":"text","part":{"text":"Merhaba"}}"#).unwrap();
        assert_eq!(kind, ActivityKind::Text);
        assert_eq!(text, "Merhaba");

        let (kind, text) = summarize_stdout_line(
            r#"{"type":"tool_use","part":{"tool":"read","state":{"status":"completed","title":"src/main.rs"}}}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Tool);
        assert_eq!(text, "tool: read [completed] src/main.rs");

        let (kind, text) =
            summarize_stdout_line(r#"{"type":"error","error":{"data":{"message":"Invalid key"}}}"#)
                .unwrap();
        assert_eq!(kind, ActivityKind::Error);
        assert_eq!(text, "error: Invalid key");
    }

    #[test]
    fn summarizes_claude_gemini_and_codex_events() {
        let (kind, text) = summarize_stdout_line(
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"draft"}]}}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Text);
        assert_eq!(text, "draft");

        let (kind, text) =
            summarize_stdout_line(r#"{"type":"message","role":"assistant","content":"hello"}"#)
                .unwrap();
        assert_eq!(kind, ActivityKind::Text);
        assert_eq!(text, "hello");

        let (kind, text) = summarize_stdout_line(
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"done"}}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Text);
        assert_eq!(text, "done");
    }

    #[test]
    fn summarizes_cline_events_and_skips_token_deltas() {
        assert!(
            summarize_stdout_line(
                r#"{"type":"agent_event","event":{"type":"content_start","contentType":"reasoning","reasoning":"The"}}"#,
            )
            .is_none()
        );
        assert!(
            summarize_stdout_line(r#"{"type":"hook_event","hookEventName":"agent_start"}"#)
                .is_none()
        );

        let (kind, text) = summarize_stdout_line(
            r#"{"type":"agent_event","event":{"type":"content_start","contentType":"tool","toolName":"read_files","input":{"files":[{"path":"Cargo.toml"}]}}}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Tool);
        assert_eq!(text, "tool: read_files Cargo.toml");

        let (kind, text) = summarize_stdout_line(
            r#"{"type":"agent_event","event":{"type":"content_end","contentType":"text","text":"0.1.0"}}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Text);
        assert_eq!(text, "0.1.0");

        let (kind, text) = summarize_stdout_line(
            r#"{"type":"run_result","finishReason":"completed","model":{"id":"cline-free/nemotron-3.5-super-vl"}}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Info);
        assert_eq!(text, "result: completed (cline-free/nemotron-3.5-super-vl)");
    }

    #[test]
    fn summarizes_deepseek_events() {
        let (kind, text) = summarize_stdout_line(
            r#"{"type":"session","sessionId":"session-abc","cwd":"E:\\freemux"}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Info);
        assert_eq!(text, "session: session-abc");

        let (kind, text) = summarize_stdout_line(
            r#"{"type":"tool_call","callId":"call-1","tool":"read","input":{"file_path":"Cargo.toml"}}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Tool);
        assert_eq!(text, "tool: read Cargo.toml");

        assert!(
            summarize_stdout_line(
                r#"{"type":"tool_result","callId":"call-1","status":"completed"}"#
            )
            .is_none()
        );

        let (kind, text) = summarize_stdout_line(r#"{"type":"text","text":"0.1.0"}"#).unwrap();
        assert_eq!(kind, ActivityKind::Text);
        assert_eq!(text, "0.1.0");

        let (kind, text) = summarize_stdout_line(
            r#"{"type":"final","sessionId":"session-abc","reason":{"kind":"completed"},"text":"0.1.0"}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Info);
        assert_eq!(text, "result: completed");
    }

    #[test]
    fn summarizes_reasoning_from_every_backend() {
        let (kind, text) = summarize_stdout_line(
            r#"{"type":"reasoning","part":{"type":"reasoning","text":"Let me check the config first."}}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Thinking);
        assert_eq!(text, "Let me check the config first.");

        let (kind, text) = summarize_stdout_line(
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"plan: read Cargo.toml"}]}}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Thinking);
        assert_eq!(text, "plan: read Cargo.toml");

        let (kind, text) = summarize_stdout_line(
            r#"{"type":"agent_event","event":{"type":"content_end","contentType":"reasoning","reasoning":"weighing options"}}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Thinking);
        assert_eq!(text, "weighing options");

        let (kind, text) = summarize_stdout_line(
            r#"{"type":"item.completed","item":{"type":"reasoning","text":"checking tests"}}"#,
        )
        .unwrap();
        assert_eq!(kind, ActivityKind::Thinking);
        assert_eq!(text, "checking tests");

        let (kind, text) = summarize_stdout_line(r#"{"type":"thinking","text":"hmm"}"#).unwrap();
        assert_eq!(kind, ActivityKind::Thinking);
        assert_eq!(text, "hmm");
        assert!(summarize_stdout_line(r#"{"type":"thinking"}"#).is_none());
    }

    #[test]
    fn handles_plain_lines_and_stderr() {
        assert!(summarize_stdout_line("   ").is_none());
        let (kind, text) = summarize_stdout_line("plain output").unwrap();
        assert_eq!(kind, ActivityKind::Event);
        assert_eq!(text, "plain output");

        let (kind, text) =
            summarize_stdout_line("[chain 1/2] deepseek (deepseek) — starting").unwrap();
        assert_eq!(kind, ActivityKind::Info);
        assert!(text.starts_with("[chain 1/2]"));

        let (kind, _) = summarize_stderr_line("Error: model not found").unwrap();
        assert_eq!(kind, ActivityKind::Error);
        let (kind, _) = summarize_stderr_line("warning: slow").unwrap();
        assert_eq!(kind, ActivityKind::Warn);
        assert!(summarize_stderr_line("").is_none());
    }

    #[test]
    fn truncates_long_lines() {
        let long = "x".repeat(MAX_LINE_CHARS + 50);
        let (_, text) = summarize_stdout_line(&long).unwrap();
        assert_eq!(text.chars().count(), MAX_LINE_CHARS);
        assert!(text.ends_with('…'));
    }
}
