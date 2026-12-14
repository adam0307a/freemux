//! Blocking JSON HTTP helpers. Call only inside `tokio::task::spawn_blocking`.

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;

use super::FetchError;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_RETRY_BACKOFF: Duration = Duration::from_millis(300);
const MAX_RETRY_AFTER: Duration = Duration::from_secs(2);

static HTTP_AGENT: OnceLock<ureq::Agent> = OnceLock::new();

fn build_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        // Never follow redirects: credential headers must reach only the provider host.
        .max_redirects(0)
        // Return non-2xx responses intact so 429 Retry-After headers and 4xx codes are handled uniformly.
        .http_status_as_error(false)
        .build()
        .into()
}

fn shared_agent() -> &'static ureq::Agent {
    HTTP_AGENT.get_or_init(build_agent)
}

fn map_status(code: u16) -> Option<FetchError> {
    match code {
        401 | 403 => Some(FetchError::TokenExpired),
        300.. => Some(FetchError::Http(code)),
        _ => None,
    }
}

fn map_transport_err(err: ureq::Error) -> FetchError {
    match err {
        ureq::Error::StatusCode(code) => map_status(code).unwrap_or(FetchError::Http(code)),
        _ => FetchError::Network,
    }
}

fn parse_retry_after(header: Option<&str>, default_delay: Duration) -> Duration {
    match header.and_then(|raw| raw.trim().parse::<u64>().ok()) {
        Some(secs) => Duration::from_secs(secs).min(MAX_RETRY_AFTER),
        None => default_delay,
    }
}

#[derive(Clone, Copy)]
enum RequestMethod<'a> {
    Get,
    Post(&'a Value),
}

fn execute_once(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(&str, &str)],
    method: RequestMethod<'_>,
) -> Result<ureq::http::Response<ureq::Body>, FetchError> {
    match method {
        RequestMethod::Get => {
            let mut req = agent.get(url);
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            req.call().map_err(map_transport_err)
        }
        RequestMethod::Post(body) => {
            let mut req = agent.post(url);
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            req.send_json(body).map_err(map_transport_err)
        }
    }
}

fn request_json_with(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(&str, &str)],
    method: RequestMethod<'_>,
    default_backoff: Duration,
) -> Result<Value, FetchError> {
    for attempt in 0..=1 {
        let mut resp = execute_once(agent, url, headers, method)?;
        let code = resp.status().as_u16();
        if code == 429 && attempt == 0 {
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok());
            std::thread::sleep(parse_retry_after(retry_after, default_backoff));
            continue;
        }
        if let Some(err) = map_status(code) {
            return Err(err);
        }
        return resp
            .body_mut()
            .read_json::<Value>()
            .map_err(|_| FetchError::Format);
    }
    Err(FetchError::Http(429))
}

pub fn get_json(url: &str, headers: &[(&str, &str)]) -> Result<Value, FetchError> {
    request_json_with(
        shared_agent(),
        url,
        headers,
        RequestMethod::Get,
        DEFAULT_RETRY_BACKOFF,
    )
}

/// POST a JSON body and read a JSON answer (Connect RPC style endpoints).
pub fn post_json(url: &str, headers: &[(&str, &str)], body: &Value) -> Result<Value, FetchError> {
    request_json_with(
        shared_agent(),
        url,
        headers,
        RequestMethod::Post(body),
        DEFAULT_RETRY_BACKOFF,
    )
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;

    struct TestResponse {
        status_line: &'static str,
        headers: Vec<(&'static str, &'static str)>,
        body: String,
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut raw = Vec::new();
        let mut buf = [0u8; 1024];
        let mut header_end = None;
        let mut content_len = 0usize;
        let mut is_chunked = false;

        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            if header_end.is_none()
                && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let end = pos + 4;
                header_end = Some(end);
                let headers_str = String::from_utf8_lossy(&raw[..end]);
                for line in headers_str.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        } else if k.trim().eq_ignore_ascii_case("transfer-encoding")
                            && v.to_ascii_lowercase().contains("chunked")
                        {
                            is_chunked = true;
                        }
                    }
                }
            }
            if let Some(end) = header_end {
                let done = if is_chunked {
                    raw[end..].ends_with(b"0\r\n\r\n")
                } else {
                    raw.len() >= end + content_len
                };
                if done {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&raw).into_owned()
    }

    fn spawn_mock_server(
        responses: Vec<TestResponse>,
    ) -> (
        String,
        Arc<AtomicUsize>,
        std::thread::JoinHandle<Vec<String>>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let count_bg = Arc::clone(&count);
        let handle = std::thread::spawn(move || {
            let mut recorded = Vec::with_capacity(responses.len());
            for resp in responses {
                let (mut stream, _) = listener.accept().unwrap();
                recorded.push(read_http_request(&mut stream));
                count_bg.fetch_add(1, Ordering::SeqCst);

                let mut raw = format!(
                    "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp.status_line,
                    resp.body.len()
                );
                for (k, v) in resp.headers {
                    raw.push_str(&format!("{k}: {v}\r\n"));
                }
                raw.push_str("\r\n");
                raw.push_str(&resp.body);
                let _ = stream.write_all(raw.as_bytes());
                let _ = stream.flush();
            }
            recorded
        });
        (format!("http://{addr}"), count, handle)
    }

    #[test]
    fn maps_auth_and_redirect_status_codes() {
        assert_eq!(map_status(401), Some(FetchError::TokenExpired));
        assert_eq!(map_status(403), Some(FetchError::TokenExpired));
        assert_eq!(map_status(302), Some(FetchError::Http(302)));
        assert_eq!(map_status(500), Some(FetchError::Http(500)));
        assert_eq!(map_status(200), None);
    }

    #[test]
    fn retry_after_parser_caps_large_delays_and_uses_default() {
        let default = Duration::from_millis(25);
        assert_eq!(parse_retry_after(None, default), default);
        assert_eq!(parse_retry_after(Some("invalid"), default), default);
        assert_eq!(parse_retry_after(Some("0"), default), Duration::ZERO);
        assert_eq!(parse_retry_after(Some("10"), default), MAX_RETRY_AFTER);
    }

    #[test]
    fn get_json_sends_headers_and_parses_response() {
        let (base, count, handle) = spawn_mock_server(vec![TestResponse {
            status_line: "200 OK",
            headers: vec![],
            body: r#"{"remaining": 84}"#.to_string(),
        }]);
        let val = request_json_with(
            shared_agent(),
            &format!("{base}/quota"),
            &[("Authorization", "Bearer tok-123")],
            RequestMethod::Get,
            Duration::from_millis(5),
        )
        .unwrap();
        assert_eq!(val["remaining"], 84);
        assert_eq!(count.load(Ordering::SeqCst), 1);

        let requests = handle.join().unwrap();
        assert!(requests[0].contains("GET /quota"));
        assert!(
            requests[0]
                .to_ascii_lowercase()
                .contains("authorization: bearer tok-123")
        );
    }

    #[test]
    fn post_json_sends_body_and_parses_response() {
        let (base, count, handle) = spawn_mock_server(vec![TestResponse {
            status_line: "200 OK",
            headers: vec![],
            body: r#"{"ok": true}"#.to_string(),
        }]);
        let payload = json!({ "model": "codex" });
        let val = request_json_with(
            shared_agent(),
            &format!("{base}/rpc"),
            &[("X-Custom", "abc")],
            RequestMethod::Post(&payload),
            Duration::from_millis(5),
        )
        .unwrap();
        assert_eq!(val["ok"], true);
        assert_eq!(count.load(Ordering::SeqCst), 1);

        let requests = handle.join().unwrap();
        assert!(requests[0].contains("POST /rpc"), "request={}", requests[0]);
        let (_, body_raw) = requests[0].split_once("\r\n\r\n").unwrap();
        let parsed: Value = serde_json::from_str(body_raw).unwrap();
        assert_eq!(parsed["model"], "codex", "request={}", requests[0]);
    }

    #[test]
    fn http_401_and_302_fail_without_following_redirects() {
        let (base, count, handle) = spawn_mock_server(vec![
            TestResponse {
                status_line: "401 Unauthorized",
                headers: vec![],
                body: "{}".to_string(),
            },
            TestResponse {
                status_line: "302 Found",
                headers: vec![("Location", "http://127.0.0.1:9/evil")],
                body: String::new(),
            },
        ]);
        let err_401 = request_json_with(
            shared_agent(),
            &base,
            &[],
            RequestMethod::Get,
            Duration::from_millis(5),
        )
        .unwrap_err();
        assert_eq!(err_401, FetchError::TokenExpired);

        let err_302 = request_json_with(
            shared_agent(),
            &base,
            &[],
            RequestMethod::Get,
            Duration::from_millis(5),
        )
        .unwrap_err();
        assert_eq!(err_302, FetchError::Http(302));
        assert_eq!(count.load(Ordering::SeqCst), 2);
        handle.join().unwrap();
    }

    #[test]
    fn http_429_retries_once_and_propagates_persistent_limit() {
        let (base, count, handle) = spawn_mock_server(vec![
            TestResponse {
                status_line: "429 Too Many Requests",
                headers: vec![("Retry-After", "0")],
                body: "{}".to_string(),
            },
            TestResponse {
                status_line: "200 OK",
                headers: vec![],
                body: r#"{"recovered": true}"#.to_string(),
            },
            TestResponse {
                status_line: "429 Too Many Requests",
                headers: vec![],
                body: "{}".to_string(),
            },
            TestResponse {
                status_line: "429 Too Many Requests",
                headers: vec![],
                body: "{}".to_string(),
            },
        ]);

        let recovered = request_json_with(
            shared_agent(),
            &base,
            &[],
            RequestMethod::Get,
            Duration::from_millis(5),
        )
        .unwrap();
        assert_eq!(recovered["recovered"], true);

        let persistent = request_json_with(
            shared_agent(),
            &base,
            &[],
            RequestMethod::Get,
            Duration::from_millis(5),
        )
        .unwrap_err();
        assert_eq!(persistent, FetchError::Http(429));
        assert_eq!(count.load(Ordering::SeqCst), 4);
        handle.join().unwrap();
    }
}
