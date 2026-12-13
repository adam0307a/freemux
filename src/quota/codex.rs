//! Codex (ChatGPT login) rate limits: primary (5h) and secondary (weekly) windows.

use std::path::Path;

use serde_json::Value;

use super::{FetchError, ProviderData, QuotaWindow, creds, http};

pub const SOURCE: &str = "wham/usage";
const URL: &str = "https://chatgpt.com/backend-api/wham/usage";

fn window_label(secs: i64) -> String {
    if secs >= 86_400 {
        format!("{}d", secs / 86_400)
    } else {
        format!("{}h", (secs / 3600).max(1))
    }
}

pub fn parse(v: &Value, now: i64) -> Result<ProviderData, FetchError> {
    let rl = v
        .get("rate_limit")
        .filter(|r| r.is_object())
        .ok_or(FetchError::Format)?;
    let mut windows = Vec::new();
    for (key, default_label) in [("primary_window", "5h"), ("secondary_window", "weekly")] {
        let Some(w) = rl.get(key).filter(|w| w.is_object()) else {
            continue;
        };
        let label = w
            .get("limit_window_seconds")
            .and_then(Value::as_i64)
            .map(window_label)
            .unwrap_or_else(|| default_label.to_string());
        let reset = w.get("reset_at").and_then(Value::as_i64).or_else(|| {
            w.get("reset_after_seconds")
                .and_then(Value::as_i64)
                .map(|s| now + s)
        });
        windows.push(QuotaWindow {
            label,
            used_percent: w.get("used_percent").and_then(Value::as_f64),
            resets_at_unix: reset,
        });
    }
    if windows.is_empty() {
        return Err(FetchError::Unsupported);
    }
    Ok(ProviderData {
        windows,
        limit_reached: rl
            .get("limit_reached")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ..Default::default()
    })
}

pub fn fetch(home: &Path, now: i64) -> Result<ProviderData, FetchError> {
    let auth = creds::codex_auth(home)?;
    let bearer = format!("Bearer {}", auth.access_token);
    let mut headers: Vec<(&str, &str)> = vec![
        ("Authorization", bearer.as_str()),
        ("Accept", "application/json"),
        ("User-Agent", "freemux"),
    ];
    if let Some(id) = auth.account_id.as_deref() {
        headers.push(("chatgpt-account-id", id));
    }
    let v = http::get_json(URL, &headers)?;
    parse(&v, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_primary_and_secondary() {
        let v = json!({
            "plan_type": "plus",
            "rate_limit": {
                "allowed": true,
                "limit_reached": false,
                "primary_window": {"used_percent": 42, "limit_window_seconds": 18000, "reset_after_seconds": 600, "reset_at": 1769072400},
                "secondary_window": {"used_percent": 12.5, "limit_window_seconds": 604800, "reset_after_seconds": 3600}
            }
        });
        let d = parse(&v, 1_000).unwrap();
        assert_eq!(d.windows[0].label, "5h");
        assert_eq!(d.windows[0].used_percent, Some(42.0));
        assert_eq!(d.windows[0].resets_at_unix, Some(1_769_072_400));
        assert_eq!(d.windows[1].label, "7d");
        assert_eq!(d.windows[1].resets_at_unix, Some(4_600));
        assert!(!d.limit_reached);
    }

    #[test]
    fn limit_reached_flag_and_missing_shape() {
        let v =
            json!({"rate_limit": {"limit_reached": true, "primary_window": {"used_percent": 99}}});
        assert!(parse(&v, 0).unwrap().limit_reached);
        assert_eq!(
            parse(&json!({"plan_type": "free"}), 0).unwrap_err(),
            FetchError::Format
        );
        assert_eq!(
            parse(&json!({"rate_limit": {}}), 0).unwrap_err(),
            FetchError::Unsupported
        );
    }
}
