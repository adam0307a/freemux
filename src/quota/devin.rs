//! Devin CLI plan quota: daily and weekly windows plus the extra-usage (overage) balance,
//! from the Windsurf seat-management `GetUserStatus` RPC the CLI's `/usage` reads.

use std::path::Path;

use serde_json::{Value, json};

use super::{Balance, FetchError, ProviderData, QuotaWindow, creds, http};

pub const SOURCE: &str = "GetUserStatus";
const METHOD: &str = "/exa.seat_management_pb.SeatManagementService/GetUserStatus";

/// Connect JSON encodes int64 as a string and leaves zero values out.
fn int_at(v: &Value, key: &str) -> Option<i64> {
    let x = v.get(key)?;
    x.as_i64()
        .or_else(|| x.as_f64().map(|f| f as i64))
        .or_else(|| x.as_str()?.trim().parse().ok())
}

fn flag(v: Option<&Value>, key: &str) -> bool {
    v.and_then(|v| v.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn parse(v: &Value, _now: i64) -> Result<ProviderData, FetchError> {
    let status = v
        .pointer("/userStatus/planStatus")
        .filter(|s| s.is_object())
        .ok_or(FetchError::Format)?;
    let plan = status.get("planInfo").or_else(|| v.get("planInfo"));
    let mut windows = Vec::new();
    for (label, pct_key, reset_key, hide_key) in [
        (
            "daily",
            "dailyQuotaRemainingPercent",
            "dailyQuotaResetAtUnix",
            "hideDailyQuota",
        ),
        (
            "weekly",
            "weeklyQuotaRemainingPercent",
            "weeklyQuotaResetAtUnix",
            "hideWeeklyQuota",
        ),
    ] {
        if flag(plan, hide_key) {
            continue;
        }
        let reset = int_at(status, reset_key).filter(|t| *t > 0);
        // A zero remaining percent is omitted from the JSON: a window with a reset time
        // but no percent is fully used.
        let remaining = match (int_at(status, pct_key), reset) {
            (Some(p), _) => p,
            (None, Some(_)) => 0,
            (None, None) => continue,
        };
        windows.push(QuotaWindow {
            label: label.to_string(),
            used_percent: Some((100 - remaining).clamp(0, 100) as f64),
            resets_at_unix: reset,
        });
    }
    let overage_usd = int_at(status, "overageBalanceMicros").unwrap_or(0) as f64 / 1_000_000.0;
    // With extra-usage balance left, an empty daily/weekly window does not stop Devin.
    let soft_labels = if overage_usd > 0.0 {
        windows.iter().map(|w| w.label.clone()).collect()
    } else {
        Vec::new()
    };
    Ok(ProviderData {
        windows,
        balance: Some(Balance {
            amount: overage_usd,
            currency: "USD".to_string(),
        }),
        soft_labels,
        ..Default::default()
    })
}

pub fn fetch(home: &Path, now: i64) -> Result<ProviderData, FetchError> {
    let auth = creds::devin_auth(home, creds::real_env)?;
    let version = env!("CARGO_PKG_VERSION");
    let body = json!({
        "metadata": {
            "apiKey": auth.api_key,
            "ideName": "windsurf",
            "ideVersion": version,
            "extensionVersion": version,
            "locale": "en",
        }
    });
    let v = http::post_json(
        &format!("{}{METHOD}", auth.server_url),
        &[
            ("Connect-Protocol-Version", "1"),
            ("Accept", "application/json"),
            ("User-Agent", "freemux"),
        ],
        &body,
    )?;
    parse(&v, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::{QuotaLevel, compute_level};

    fn response(status: Value) -> Value {
        json!({"userStatus": {"name": "x", "planStatus": status}, "planInfo": {"planName": "Free"}})
    }

    #[test]
    fn parses_windows_and_overage() {
        let v = response(json!({
            "planInfo": {"planName": "Free"},
            "dailyQuotaRemainingPercent": 62,
            "weeklyQuotaRemainingPercent": 100,
            "overageBalanceMicros": "11250000",
            "dailyQuotaResetAtUnix": "1796889600",
            "weeklyQuotaResetAtUnix": "1797148800"
        }));
        let d = parse(&v, 0).unwrap();
        assert_eq!(d.windows.len(), 2);
        assert_eq!(d.windows[0].label, "daily");
        assert_eq!(d.windows[0].used_percent, Some(38.0));
        assert_eq!(d.windows[0].resets_at_unix, Some(1_796_889_600));
        assert_eq!(d.windows[1].used_percent, Some(0.0));
        assert_eq!(d.windows[1].resets_at_unix, Some(1_797_148_800));
        assert_eq!(
            d.balance,
            Some(Balance {
                amount: 11.25,
                currency: "USD".into()
            })
        );
    }

    #[test]
    fn omitted_zero_percent_means_exhausted_unless_overage_left() {
        let empty = response(
            json!({"dailyQuotaResetAtUnix": "1796889600", "weeklyQuotaRemainingPercent": 40}),
        );
        let d = parse(&empty, 0).unwrap();
        assert_eq!(d.windows[0].used_percent, Some(100.0));
        assert_eq!(compute_level(&d), QuotaLevel::Exhausted);

        let with_overage = response(json!({
            "dailyQuotaResetAtUnix": "1796889600",
            "weeklyQuotaRemainingPercent": 40,
            "overageBalanceMicros": "500000"
        }));
        let d = parse(&with_overage, 0).unwrap();
        assert_eq!(d.windows[0].used_percent, Some(100.0));
        assert_eq!(compute_level(&d), QuotaLevel::Low);
    }

    #[test]
    fn hidden_windows_are_skipped() {
        let v = response(json!({
            "planInfo": {"hideDailyQuota": true, "hideWeeklyQuota": true},
            "dailyQuotaRemainingPercent": 10,
            "weeklyQuotaRemainingPercent": 10,
            "overageBalanceMicros": "2000000"
        }));
        let d = parse(&v, 0).unwrap();
        assert!(d.windows.is_empty());
        assert_eq!(compute_level(&d), QuotaLevel::Ok);
    }

    #[test]
    fn missing_plan_status_is_a_format_error() {
        assert_eq!(
            parse(&json!({"userStatus": {}}), 0).unwrap_err(),
            FetchError::Format
        );
        assert_eq!(parse(&json!([]), 0).unwrap_err(), FetchError::Format);
    }
}
