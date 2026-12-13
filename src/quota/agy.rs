//! Antigravity CLI quota, read from `agy usage --json` (spends no credits).

use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;

use super::time::parse_rfc3339;
use super::{FetchError, ProviderData, QuotaWindow};

pub const SOURCE: &str = "agy usage";

/// Short display name for a model-pool group.
fn group_short(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("gemini") {
        "gemini".to_string()
    } else if lower.starts_with("claude and gpt") {
        "claude/gpt".to_string()
    } else {
        lower
    }
}

/// Each group is a separate model pool with its own weekly and 5-hour buckets. All windows are
/// soft (a single pool cannot exhaust the backend); `limit_reached` is set only when every
/// pool that was read has a full bucket.
pub fn parse(v: &Value, _now: i64) -> Result<ProviderData, FetchError> {
    let groups = v
        .pointer("/command/data/groups")
        .ok_or(FetchError::Unsupported)?
        .as_array()
        .filter(|g| !g.is_empty())
        .ok_or(FetchError::Format)?;
    let mut windows = Vec::new();
    // Per group that has at least one read bucket: does it have a full bucket?
    let mut pools_full = Vec::new();
    for group in groups {
        let short = group_short(group.get("name").and_then(Value::as_str).unwrap_or("agy"));
        let mut read = false;
        let mut full = false;
        for bucket in group
            .get("buckets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let window = bucket
                .get("window")
                .and_then(Value::as_str)
                .unwrap_or("limit");
            let used_percent = bucket
                .get("remaining_fraction")
                .and_then(Value::as_f64)
                .map(|r| ((1.0 - r) * 100.0).clamp(0.0, 100.0));
            if let Some(p) = used_percent {
                read = true;
                full |= p >= 100.0;
            }
            windows.push(QuotaWindow {
                label: format!("{short} {window}"),
                used_percent,
                resets_at_unix: bucket
                    .get("reset_time")
                    .and_then(Value::as_str)
                    .and_then(parse_rfc3339),
            });
        }
        if read {
            pools_full.push(full);
        }
    }
    let soft_labels = windows.iter().map(|w| w.label.clone()).collect();
    Ok(ProviderData {
        limit_reached: !pools_full.is_empty() && pools_full.iter().all(|&f| f),
        windows,
        soft_labels,
        ..Default::default()
    })
}

pub async fn fetch() -> Result<ProviderData, FetchError> {
    let cmd = crate::backends::agy::resolve_agy_cli().ok_or(FetchError::NotLoggedIn)?;
    let mut c = tokio::process::Command::new(&cmd.program);
    c.args(&cmd.prefix_args)
        .args(["usage", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(10), c.output())
        .await
        .map_err(|_| FetchError::Network)?
        .map_err(|_| FetchError::Network)?;
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| FetchError::Format)?;
    parse(&v, super::now_unix())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::{QuotaLevel, compute_level};
    use super::*;

    fn usage(groups: Value) -> Value {
        json!({"status":"SUCCESS","command":{"name":"usage","data":{"groups":groups}}})
    }

    fn sample() -> Value {
        usage(json!([
            {"name":"Gemini Models","buckets":[
                {"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.0296,"reset_time":"2026-12-12T21:55:11Z"},
                {"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":0.99,"reset_time":"2026-12-10T04:29:58Z"}]},
            {"name":"Claude and GPT models","buckets":[
                {"id":"c-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1.0},
                {"id":"c-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":1.0}]}
        ]))
    }

    #[test]
    fn parses_sample_and_is_low_not_exhausted() {
        let d = parse(&sample(), 0).unwrap();
        let labels: Vec<&str> = d.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "gemini weekly",
                "gemini 5h",
                "claude/gpt weekly",
                "claude/gpt 5h"
            ]
        );
        let w = &d.windows[0];
        assert!((w.used_percent.unwrap() - 97.04).abs() < 0.01);
        assert_eq!(w.resets_at_unix, parse_rfc3339("2026-12-12T21:55:11Z"));
        assert!(w.resets_at_unix.is_some());
        assert_eq!(d.windows[2].used_percent, Some(0.0));
        assert_eq!(d.windows[2].resets_at_unix, None);
        assert!(!d.limit_reached);
        assert_eq!(compute_level(&d), QuotaLevel::Low);
    }

    #[test]
    fn one_exhausted_group_does_not_exhaust_backend() {
        let v = usage(json!([
            {"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.0}]},
            {"name":"Claude and GPT models","buckets":[{"window":"weekly","remaining_fraction":0.5}]}
        ]));
        let d = parse(&v, 0).unwrap();
        assert!(!d.limit_reached);
        assert_ne!(compute_level(&d), QuotaLevel::Exhausted);
    }

    #[test]
    fn all_groups_full_is_exhausted() {
        let v = usage(json!([
            {"name":"Gemini Models","buckets":[
                {"window":"weekly","remaining_fraction":0.5},
                {"window":"5h","remaining_fraction":0.0}]},
            {"name":"Claude and GPT models","buckets":[{"window":"weekly","remaining_fraction":0.0}]}
        ]));
        let d = parse(&v, 0).unwrap();
        assert!(d.limit_reached);
        assert_eq!(compute_level(&d), QuotaLevel::Exhausted);
    }

    #[test]
    fn missing_remaining_fraction_is_unread() {
        let v = usage(json!([
            {"name":"Gemini Models","buckets":[{"window":"weekly"}]}
        ]));
        let d = parse(&v, 0).unwrap();
        assert_eq!(d.windows[0].used_percent, None);
        assert!(!d.limit_reached);
    }

    #[test]
    fn missing_data_or_groups_is_error() {
        assert_eq!(
            parse(&json!({"status":"SUCCESS"}), 0).unwrap_err(),
            FetchError::Unsupported
        );
        assert_eq!(parse(&usage(json!([])), 0).unwrap_err(), FetchError::Format);
    }
}
