//! Claude Code subscription usage (5h / 7d windows).

use std::path::Path;

use serde_json::Value;

use super::time::parse_rfc3339;
use super::{FetchError, ProviderData, QuotaWindow, creds, http};

pub const SOURCE: &str = "oauth/usage";
const URL: &str = "https://api.anthropic.com/api/oauth/usage";

pub fn parse(v: &Value, _now: i64) -> Result<ProviderData, FetchError> {
    let obj = v.as_object().ok_or(FetchError::Format)?;
    let mut windows = Vec::new();
    for (key, label) in [
        ("five_hour", "5h"),
        ("seven_day", "7d"),
        ("seven_day_opus", "7d opus"),
        ("seven_day_sonnet", "7d sonnet"),
    ] {
        let Some(w) = obj.get(key).filter(|w| w.is_object()) else {
            continue;
        };
        windows.push(QuotaWindow {
            label: label.to_string(),
            used_percent: w.get("utilization").and_then(Value::as_f64),
            resets_at_unix: w
                .get("resets_at")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339),
        });
    }
    if windows.is_empty() {
        // Enterprise plans answer with no windows.
        return Err(FetchError::Unsupported);
    }
    // Only the 5h and 7d windows can block the backend; per-model windows are capped at Low,
    // and so is everything when extra usage (paid overage) is enabled.
    let extra = v
        .pointer("/extra_usage/is_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let soft_labels = windows
        .iter()
        .filter(|w| extra || !matches!(w.label.as_str(), "5h" | "7d"))
        .map(|w| w.label.clone())
        .collect();
    Ok(ProviderData {
        windows,
        soft_labels,
        ..Default::default()
    })
}

pub fn fetch(home: &Path, now: i64) -> Result<ProviderData, FetchError> {
    let token = creds::claude_token(home, now)?;
    let auth = format!("Bearer {token}");
    let v = http::get_json(
        URL,
        &[
            ("Authorization", auth.as_str()),
            ("anthropic-beta", "oauth-2025-04-20"),
            ("Accept", "application/json"),
            ("User-Agent", "freemux"),
        ],
    )?;
    parse(&v, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_windows_and_skips_null_ones() {
        let v = json!({
            "five_hour": {"utilization": 8.0, "resets_at": "2026-01-22T09:00:00Z"},
            "seven_day": {"utilization": 77.0, "resets_at": "2026-01-25T00:00:00Z"},
            "seven_day_opus": null,
            "extra_usage": {"is_enabled": false}
        });
        let d = parse(&v, 0).unwrap();
        assert_eq!(d.windows.len(), 2);
        assert_eq!(d.windows[0].label, "5h");
        assert_eq!(d.windows[0].used_percent, Some(8.0));
        assert_eq!(d.windows[0].resets_at_unix, Some(1_769_072_400));
        assert_eq!(d.windows[1].used_percent, Some(77.0));
    }

    #[test]
    fn per_model_and_extra_usage_never_exhaust() {
        use crate::quota::{QuotaLevel, compute_level};
        let per_model = json!({
            "five_hour": {"utilization": 10.0},
            "seven_day_opus": {"utilization": 100.0}
        });
        let d = parse(&per_model, 0).unwrap();
        assert_eq!(d.windows[1].used_percent, Some(100.0));
        assert_eq!(compute_level(&d), QuotaLevel::Low);

        let blocking = json!({"five_hour": {"utilization": 100.0}});
        assert_eq!(
            compute_level(&parse(&blocking, 0).unwrap()),
            QuotaLevel::Exhausted
        );

        let extra =
            json!({"five_hour": {"utilization": 100.0}, "extra_usage": {"is_enabled": true}});
        assert_eq!(compute_level(&parse(&extra, 0).unwrap()), QuotaLevel::Low);
    }

    #[test]
    fn empty_or_wrong_shape() {
        assert_eq!(parse(&json!({}), 0).unwrap_err(), FetchError::Unsupported);
        assert_eq!(parse(&json!([1, 2]), 0).unwrap_err(), FetchError::Format);
    }
}
