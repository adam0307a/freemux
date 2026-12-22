//! Question bridge for OpenCode / Kilo.
//!
//! `opencode run` handles the `question` tool only in its own interactive UI: in
//! `--format json` mode a pending question never reaches stdout, so the agent waits
//! forever (or the question is auto-denied). To let the user answer, freemux starts
//! a private `opencode serve` on 127.0.0.1 (random password), points
//! `opencode run --attach` at it, polls `GET /question` for pending requests,
//! forwards them to a [`QuestionSink`] and posts the user's reply back.

use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

use crate::backends::BackendKind;
use crate::process_tree::ProcessTree;
use crate::question::{QuestionAsk, QuestionPrompt, QuestionReply, QuestionSink};
use crate::resolver::ResolvedCommand;

/// How long `opencode serve` may take to print its listening URL.
const SERVE_START_TIMEOUT: Duration = Duration::from_secs(30);
/// How often pending questions, cancellation and the time budget are checked.
const POLL_INTERVAL: Duration = Duration::from_millis(400);
/// Per-request timeout for the local HTTP API.
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
/// Basic-auth user name, set through `*_SERVER_USERNAME` (Kilo defaults to `kilo`).
const SERVER_USER: &str = "freemux";

/// A private `opencode serve` process plus the session the run will use.
pub struct ServeBridge {
    child: Child,
    tree: ProcessTree,
    pub client: ServeClient,
    pub password: String,
    pub session_id: String,
}

impl ServeBridge {
    /// Start `serve` with `env`, wait for its URL, and open (or reuse) a session.
    pub async fn start(
        resolved: &ResolvedCommand,
        cwd: &Path,
        env: &[(String, String)],
        session_id: Option<&str>,
    ) -> Result<Self> {
        let password = Uuid::new_v4().simple().to_string();
        let mut cmd = Command::new(&resolved.program);
        cmd.args(&resolved.prefix_args)
            .args(["serve", "--port", "0", "--hostname", "127.0.0.1"])
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        for (k, v) in env {
            cmd.env(k, v);
        }
        for (k, v) in server_auth_env(&password) {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to start {} serve", resolved.program.display()))?;
        let mut tree = ProcessTree::attach(&child);

        match Self::handshake(&mut child, cwd, &password, session_id).await {
            Ok((client, session_id)) => Ok(Self {
                child,
                tree,
                client,
                password,
                session_id,
            }),
            Err(err) => {
                tree.terminate(&mut child).await;
                Err(err)
            }
        }
    }

    async fn handshake(
        child: &mut Child,
        cwd: &Path,
        password: &str,
        session_id: Option<&str>,
    ) -> Result<(ServeClient, String)> {
        let stdout = child.stdout.take().context("missing serve stdout")?;
        let mut lines = BufReader::new(stdout).lines();
        let url = tokio::time::timeout(SERVE_START_TIMEOUT, async {
            while let Some(line) = lines.next_line().await? {
                if let Some(url) = parse_listen_url(&line) {
                    return Ok(url);
                }
            }
            Err(anyhow!("server exited before it started listening"))
        })
        .await
        .map_err(|_| {
            anyhow!(
                "server did not start within {}s",
                SERVE_START_TIMEOUT.as_secs()
            )
        })??;
        // Keep draining stdout so the server never blocks on a full pipe.
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });

        let client = ServeClient::new(url, password, cwd);
        let session_id = match session_id {
            Some(id) => id.to_string(),
            None => {
                let c = client.clone();
                tokio::task::spawn_blocking(move || c.create_session())
                    .await
                    .context("session task failed")??
            }
        };
        Ok((client, session_id))
    }

    /// Stop the server and its child processes.
    pub async fn shutdown(mut self) {
        self.tree.terminate(&mut self.child).await;
    }
}

/// Basic-auth credentials for `serve` and `run --attach` (OpenCode and Kilo names).
pub fn server_auth_env(password: &str) -> Vec<(String, String)> {
    [
        ("OPENCODE_SERVER_USERNAME", SERVER_USER),
        ("KILO_SERVER_USERNAME", SERVER_USER),
        ("OPENCODE_SERVER_PASSWORD", password),
        ("KILO_SERVER_PASSWORD", password),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

/// Extract `http://host:port` from the `... listening on http://...` banner.
pub fn parse_listen_url(line: &str) -> Option<String> {
    let idx = line.find("listening on ")?;
    let url = line[idx + "listening on ".len()..].trim();
    let url = url.split_whitespace().next()?;
    (url.starts_with("http://") || url.starts_with("https://"))
        .then(|| url.trim_end_matches('/').to_string())
}

/// One pending question request as returned by `GET /question`.
#[derive(Debug, Clone, Deserialize)]
pub struct PendingQuestion {
    pub id: String,
    #[serde(default)]
    pub questions: Vec<QuestionPrompt>,
}

/// Blocking client for the local server API. Call only inside `spawn_blocking`.
#[derive(Clone)]
pub struct ServeClient {
    base: String,
    auth: String,
    dir_query: String,
}

impl ServeClient {
    fn new(base: String, password: &str, cwd: &Path) -> Self {
        Self {
            base,
            auth: format!(
                "Basic {}",
                base64_encode(format!("{SERVER_USER}:{password}").as_bytes())
            ),
            dir_query: format!("directory={}", percent_encode(&cwd.to_string_lossy())),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    fn agent() -> ureq::Agent {
        ureq::Agent::config_builder()
            .timeout_global(Some(HTTP_TIMEOUT))
            .max_redirects(0)
            .proxy(None)
            .build()
            .into()
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}?{}", self.base, self.dir_query)
    }

    fn create_session(&self) -> Result<String> {
        // Unlike `opencode run`, do not deny `question`: answering it is the point.
        // Plan-mode switches stay denied because they need OpenCode's own UI.
        let body = json!({
            "permission": [
                {"permission": "plan_enter", "action": "deny", "pattern": "*"},
                {"permission": "plan_exit", "action": "deny", "pattern": "*"},
            ]
        });
        let mut resp = Self::agent()
            .post(&self.url("/session"))
            .header("Authorization", &self.auth)
            .send_json(&body)
            .map_err(|e| anyhow!("create session: {e}"))?;
        let val: Value = resp
            .body_mut()
            .read_json()
            .map_err(|e| anyhow!("create session: {e}"))?;
        val.get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| anyhow!("create session: response has no id"))
    }

    /// The agent's last turn as stored on the server.
    ///
    /// `opencode run --attach` exits as soon as its prompt call returns, often before
    /// the final `text` events reach stdout, so the result is read back from here.
    pub fn final_turn(&self, session_id: &str) -> Result<FinalTurn> {
        let mut resp = Self::agent()
            .get(&self.url(&format!("/session/{}/message", percent_encode(session_id))))
            .header("Authorization", &self.auth)
            .call()
            .map_err(|e| anyhow!("read messages: {e}"))?;
        let val: Value = resp
            .body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_json()
            .map_err(|e| anyhow!("read messages: {e}"))?;
        Ok(final_turn_from(&val))
    }

    pub fn list_questions(&self) -> Result<Vec<PendingQuestion>> {
        let mut resp = Self::agent()
            .get(&self.url("/question"))
            .header("Authorization", &self.auth)
            .call()
            .map_err(|e| anyhow!("list questions: {e}"))?;
        resp.body_mut()
            .read_json::<Vec<PendingQuestion>>()
            .map_err(|e| anyhow!("list questions: {e}"))
    }

    pub fn answer(&self, id: &str, reply: &QuestionReply) -> Result<()> {
        let id = percent_encode(id);
        let req = Self::agent();
        let result = match reply {
            QuestionReply::Answers(answers) => req
                .post(&self.url(&format!("/question/{id}/reply")))
                .header("Authorization", &self.auth)
                .send_json(json!({ "answers": answers })),
            QuestionReply::Dismiss => req
                .post(&self.url(&format!("/question/{id}/reject")))
                .header("Authorization", &self.auth)
                .send_empty(),
        };
        result
            .map(|_| ())
            .map_err(|e| anyhow!("answer question: {e}"))
    }
}

/// Text and error of the assistant messages after the last user message.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FinalTurn {
    pub text: String,
    pub error: Option<String>,
}

pub fn final_turn_from(messages: &Value) -> FinalTurn {
    let Some(list) = messages.as_array() else {
        return FinalTurn::default();
    };
    let role = |m: &Value| {
        m.get("info")
            .and_then(|i| i.get("role"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let start = list
        .iter()
        .rposition(|m| role(m).as_deref() == Some("user"))
        .map_or(0, |i| i + 1);
    let mut texts = Vec::new();
    let mut error = None;
    for msg in &list[start..] {
        if role(msg).as_deref() != Some("assistant") {
            continue;
        }
        let text: String = msg
            .get("parts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
            .filter(|p| p.get("synthetic").and_then(Value::as_bool) != Some(true))
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect();
        if !text.trim().is_empty() {
            texts.push(text);
        }
        if let Some(err) = msg.get("info").and_then(|i| i.get("error")) {
            let message = err
                .get("data")
                .and_then(|d| d.get("message"))
                .and_then(Value::as_str)
                .or_else(|| err.get("message").and_then(Value::as_str))
                .or_else(|| err.get("name").and_then(Value::as_str))
                .map_or_else(|| err.to_string(), str::to_string);
            error = Some(message);
        }
    }
    FinalTurn {
        text: texts.join(
            "

",
        ),
        error,
    }
}

/// Watch the server while the attached run is going.
///
/// Forwards new questions to `sink`, posts the replies back, relays user
/// cancellation into `proc_cancel`, and enforces `budget` (time spent waiting on
/// the user does not count). Returns `true` when the budget ran out.
pub async fn watch_questions(
    client: ServeClient,
    backend: BackendKind,
    sink: QuestionSink,
    user_cancel: Option<watch::Receiver<bool>>,
    budget: Duration,
    proc_cancel: watch::Sender<bool>,
    mut stop: watch::Receiver<bool>,
) -> bool {
    let waiting = Arc::new(AtomicUsize::new(0));
    let mut seen: HashSet<String> = HashSet::new();
    let mut used = Duration::ZERO;
    let mut last = Instant::now();
    let mut ticker = tokio::time::interval(POLL_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    return false;
                }
            }
        }
        if *stop.borrow() {
            return false;
        }

        let now = Instant::now();
        if waiting.load(Ordering::SeqCst) == 0 {
            used += now - last;
        }
        last = now;

        if user_cancel.as_ref().is_some_and(|rx| *rx.borrow()) {
            let _ = proc_cancel.send(true);
            return false;
        }
        if !budget.is_zero() && used >= budget {
            let _ = proc_cancel.send(true);
            return true;
        }

        let c = client.clone();
        let pending = tokio::task::spawn_blocking(move || c.list_questions())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();

        for question in pending {
            if !seen.insert(question.id.clone()) {
                continue;
            }
            let (tx, rx) = oneshot::channel();
            waiting.fetch_add(1, Ordering::SeqCst);
            // With nobody listening the request is dismissed right away (rx sees a closed channel).
            let _ = sink.send(QuestionAsk {
                backend,
                questions: question.questions,
                reply: tx,
            });
            let c = client.clone();
            let waiting = Arc::clone(&waiting);
            tokio::spawn(async move {
                let reply = rx.await.unwrap_or(QuestionReply::Dismiss);
                let id = question.id;
                let _ = tokio::task::spawn_blocking(move || c.answer(&id, &reply)).await;
                waiting.fetch_sub(1, Ordering::SeqCst);
            });
        }
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = match chunk.len() {
            3 => (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]),
            2 => (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8),
            _ => u32::from(chunk[0]) << 16,
        };
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_listen_banner() {
        assert_eq!(
            parse_listen_url("opencode server listening on http://127.0.0.1:4096").as_deref(),
            Some("http://127.0.0.1:4096")
        );
        assert_eq!(
            parse_listen_url("kilo server listening on http://127.0.0.1:51234/\r").as_deref(),
            Some("http://127.0.0.1:51234")
        );
        assert_eq!(
            parse_listen_url("Warning: OPENCODE_SERVER_PASSWORD is not set"),
            None
        );
    }

    #[test]
    fn base64_matches_reference() {
        assert_eq!(
            base64_encode(b"opencode:testpw123"),
            "b3BlbmNvZGU6dGVzdHB3MTIz"
        );
        assert_eq!(base64_encode(b"freemux:pw"), "ZnJlZW11eDpwdw==");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_encode(b""), "");
    }

    #[test]
    fn percent_encodes_windows_paths() {
        assert_eq!(
            percent_encode(r"C:\Temp\çalış"),
            "C%3A%5CTemp%5C%C3%A7al%C4%B1%C5%9F"
        );
    }

    #[test]
    fn final_turn_reads_assistant_text_after_last_user_message() {
        let raw = json!([
            {"info": {"role": "user"}, "parts": [{"type": "text", "text": "old"}]},
            {"info": {"role": "assistant"}, "parts": [{"type": "text", "text": "old answer"}]},
            {"info": {"role": "user"}, "parts": [{"type": "text", "text": "ask me"}]},
            {"info": {"role": "assistant"}, "parts": [{"type": "step-start"}, {"type": "tool"}]},
            {"info": {"role": "assistant"}, "parts": [
                {"type": "text", "text": "ANSWER=", "synthetic": false},
                {"type": "text", "text": "Rust"},
                {"type": "text", "text": "hidden", "synthetic": true}
            ]}
        ]);
        assert_eq!(
            final_turn_from(&raw),
            FinalTurn {
                text: "ANSWER=Rust".into(),
                error: None
            }
        );
        let failed = json!([
            {"info": {"role": "user"}, "parts": []},
            {"info": {"role": "assistant", "error": {"name": "APIError", "data": {"message": "Invalid key"}}}, "parts": []}
        ]);
        assert_eq!(
            final_turn_from(&failed).error.as_deref(),
            Some("Invalid key")
        );
    }

    #[test]
    fn pending_question_json_parses() {
        let raw = r#"[{"id":"que_1","sessionID":"ses_1","questions":[{"question":"Favorite?","header":"Lang","options":[{"label":"Rust","description":"fast"}]}],"tool":{"messageID":"m","callID":"c"}}]"#;
        let list: Vec<PendingQuestion> = serde_json::from_str(raw).unwrap();
        assert_eq!(list[0].id, "que_1");
        let q = &list[0].questions[0];
        assert_eq!(q.header, "Lang");
        assert!(!q.multiple);
        assert!(q.custom);
        assert_eq!(q.options[0].description, "fast");
    }
}
