//! GitHub Copilot premium-request quota.

use std::path::Path;

use serde_json::Value;

use super::time::parse_rfc3339;
use super::{FetchError, ProviderData, QuotaWindow, creds, http};

pub const SOURCE: &str = "copilot_internal/user";
const URL: &str = "https://api.github.com/copilot_internal/user";

pub fn parse(v: &Value, _now: i64) -> Result<ProviderData, FetchError> {
    let snaps = v
        .get("quota_snapshots")
        .filter(|s| s.is_object())
        .ok_or(FetchError::Unsupported)?;
    let reset = v
        .get("quota_reset_date")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339);
    let mut windows = Vec::new();
    let mut any_unlimited = false;
    let mut soft_labels = Vec::new();
    for (key, label) in [("premium_interactions", "premium"), ("chat", "chat")] {
        let Some(s) = snaps.get(key).filter(|s| s.is_object()) else {
            continue;
        };
        if s.get("unlimited").and_then(Value::as_bool).unwrap_or(false) {
            any_unlimited = true;
            continue;
        }
        // An entitlement of 0 means the plan has no such quota (e.g. premium on Copilot Free).
        if s.get("entitlement").and_then(Value::as_f64) == Some(0.0) {
            continue;
        }
        let Some(remaining) = s.get("percent_remaining").and_then(Value::as_f64) else {
            continue;
        };
        // With overage permitted, hitting 100% bills extra instead of blocking.
        if s.get("overage_permitted")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            soft_labels.push(label.to_string());
        }
        windows.push(QuotaWindow {
            label: label.to_string(),
            used_percent: Some((100.0 - remaining).clamp(0.0, 100.0)),
            resets_at_unix: reset,
        });
    }
    if windows.is_empty() && any_unlimited {
        windows.push(QuotaWindow {
            label: "unlimited".to_string(),
            used_percent: Some(0.0),
            resets_at_unix: None,
        });
    }
    if windows.is_empty() {
        return Err(FetchError::Unsupported);
    }
    Ok(ProviderData {
        windows,
        soft_labels,
        ..Default::default()
    })
}

pub fn fetch(_home: &Path, now: i64) -> Result<ProviderData, FetchError> {
    let token = creds::copilot_token(creds::real_env, creds::gh_auth_token)?;
    let auth = format!("token {token}");
    let v = http::get_json(
        URL,
        &[
            ("Authorization", auth.as_str()),
            ("Accept", "application/json"),
            ("Editor-Version", "vscode/1.96.2"),
            ("X-Github-Api-Version", "2025-04-01"),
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
    fn parses_premium_and_skips_unlimited_chat() {
        let v = json!({
            "quota_reset_date": "2027-01-01",
            "quota_snapshots": {
                "premium_interactions": {"entitlement": 300, "remaining": 90, "percent_remaining": 30.0, "unlimited": false},
                "chat": {"unlimited": true},
                "completions": {"unlimited": true}
            }
        });
        let d = parse(&v, 0).unwrap();
        assert_eq!(d.windows.len(), 1);
        assert_eq!(d.windows[0].label, "premium");
        assert_eq!(d.windows[0].used_percent, Some(70.0));
        assert_eq!(d.windows[0].resets_at_unix, Some(1_798_761_600));
    }

    #[test]
    fn free_plan_ignores_zero_entitlement_premium() {
        let v = json!({
            "copilot_plan": "individual",
            "quota_reset_date": "2027-01-01",
            "quota_snapshots": {
                "chat": {"entitlement": 200, "remaining": 198, "percent_remaining": 99.0, "unlimited": false},
                "completions": {"entitlement": 2000, "remaining": 2000, "percent_remaining": 100.0, "unlimited": false},
                "premium_interactions": {"entitlement": 0, "remaining": 0, "percent_remaining": 0.0, "unlimited": false}
            }
        });
        let d = parse(&v, 0).unwrap();
        assert_eq!(d.windows.len(), 1);
        assert_eq!(d.windows[0].label, "chat");
        assert_eq!(d.windows[0].used_percent, Some(1.0));
    }

    #[test]
    fn overage_permitted_cannot_exhaust() {
        use crate::quota::{QuotaLevel, compute_level};
        let mk = |overage: bool| {
            json!({"quota_snapshots": {"premium_interactions": {
                "entitlement": 300, "percent_remaining": 0.0, "unlimited": false, "overage_permitted": overage
            }}})
        };
        assert_eq!(
            compute_level(&parse(&mk(true), 0).unwrap()),
            QuotaLevel::Low
        );
        assert_eq!(
            compute_level(&parse(&mk(false), 0).unwrap()),
            QuotaLevel::Exhausted
        );
    }

    #[test]
    fn all_unlimited_and_missing() {
        let v = json!({"quota_snapshots": {"premium_interactions": {"unlimited": true}}});
        assert_eq!(parse(&v, 0).unwrap().windows[0].label, "unlimited");
        assert_eq!(parse(&json!({}), 0).unwrap_err(), FetchError::Unsupported);
    }
}
