//! DeepSeek account balance (official API). Informational.

use std::path::Path;

use serde_json::Value;

use super::{Balance, FetchError, ProviderData, creds, http};

pub const SOURCE: &str = "user/balance";
const URL: &str = "https://api.deepseek.com/user/balance";

pub fn parse(v: &Value, _now: i64) -> Result<ProviderData, FetchError> {
    let info = v
        .get("balance_infos")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .ok_or(FetchError::Format)?;
    let amount = info
        .get("total_balance")
        .and_then(|t| {
            t.as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .or_else(|| t.as_f64())
        })
        .ok_or(FetchError::Format)?;
    let currency = info
        .get("currency")
        .and_then(Value::as_str)
        .unwrap_or("USD")
        .to_string();
    Ok(ProviderData {
        balance: Some(Balance { amount, currency }),
        ..Default::default()
    })
}

pub fn fetch(_home: &Path, now: i64) -> Result<ProviderData, FetchError> {
    let key = creds::deepseek_key(creds::real_env)?;
    let bearer = format!("Bearer {key}");
    let v = http::get_json(
        URL,
        &[
            ("Authorization", bearer.as_str()),
            ("Accept", "application/json"),
        ],
    )?;
    parse(&v, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_first_balance_entry() {
        let v = json!({"is_available": true, "balance_infos": [
            {"currency": "CNY", "total_balance": "110.00", "granted_balance": "10.00", "topped_up_balance": "100.00"}
        ]});
        let d = parse(&v, 0).unwrap();
        assert_eq!(
            d.balance,
            Some(Balance {
                amount: 110.0,
                currency: "CNY".into()
            })
        );
        assert_eq!(
            parse(&json!({"balance_infos": []}), 0).unwrap_err(),
            FetchError::Format
        );
    }
}
