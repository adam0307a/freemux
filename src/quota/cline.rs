//! Cline account credit balance (USD). Informational, like Kilo: other providers and free
//! models keep working at $0.

use std::path::Path;

use serde_json::Value;

use super::{Balance, FetchError, ProviderData, creds, http};

pub const SOURCE: &str = "users/balance";
const API: &str = "https://api.cline.bot";
/// The API counts credits in millionths of a dollar.
const MICROS_PER_USD: f64 = 1_000_000.0;

/// `{"success": true, "data": {"balance": 9831}}` → $0.009831.
pub fn parse(v: &Value, _now: i64) -> Result<ProviderData, FetchError> {
    if v.get("success").and_then(Value::as_bool) == Some(false) {
        return Err(FetchError::Format);
    }
    let data = v.get("data").unwrap_or(v);
    let micros = data
        .get("balance")
        .and_then(Value::as_f64)
        .ok_or(FetchError::Format)?;
    Ok(ProviderData {
        balance: Some(Balance {
            amount: micros / MICROS_PER_USD,
            currency: "USD".to_string(),
        }),
        ..Default::default()
    })
}

pub fn fetch(home: &Path, now: i64) -> Result<ProviderData, FetchError> {
    let auth = creds::cline_auth(home, now)?;
    let bearer = format!("Bearer {}", auth.access_token);
    let url = format!(
        "{API}/api/v1/users/{}/balance",
        encode_path_segment(&auth.account_id)
    );
    let v = http::get_json(
        &url,
        &[
            ("Authorization", bearer.as_str()),
            ("User-Agent", "freemux"),
        ],
    )?;
    parse(&v, now)
}

/// Percent-encode everything outside the unreserved set, so an odd id stays one segment.
fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_micro_dollar_balance() {
        let d = parse(
            &json!({"success": true, "data": {"userId": "usr-1", "balance": 9831}}),
            0,
        )
        .unwrap();
        let b = d.balance.unwrap();
        assert!((b.amount - 0.009831).abs() < 1e-12);
        assert_eq!(b.currency, "USD");
        assert!(d.windows.is_empty());
    }

    #[test]
    fn rejects_failed_or_unknown_shapes() {
        assert_eq!(
            parse(&json!({"success": false, "error": "x"}), 0).unwrap_err(),
            FetchError::Format
        );
        assert_eq!(
            parse(&json!({"success": true, "data": {}}), 0).unwrap_err(),
            FetchError::Format
        );
    }

    #[test]
    fn account_id_is_one_path_segment() {
        assert_eq!(encode_path_segment("usr-01JZ_x.y~"), "usr-01JZ_x.y~");
        assert_eq!(encode_path_segment("a/b?c"), "a%2Fb%3Fc");
    }
}
