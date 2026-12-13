//! Kilo gateway balance (USD). Informational: free models still run at $0.

use std::path::Path;

use serde_json::Value;

use super::{Balance, FetchError, ProviderData, creds, http};

pub const SOURCE: &str = "profile/balance";

fn base_url() -> String {
    creds::real_env("KILO_API_URL")
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://api.kilo.ai".to_string())
}

pub fn parse(v: &Value, _now: i64) -> Result<ProviderData, FetchError> {
    let amount = v
        .get("balance")
        .and_then(Value::as_f64)
        .ok_or(FetchError::Format)?;
    Ok(ProviderData {
        balance: Some(Balance {
            amount,
            currency: "USD".to_string(),
        }),
        ..Default::default()
    })
}

pub fn fetch(home: &Path, now: i64) -> Result<ProviderData, FetchError> {
    let token = creds::kilo_token(home, now)?;
    let bearer = format!("Bearer {token}");
    let v = http::get_json(
        &format!("{}/api/profile/balance", base_url()),
        &[
            ("Authorization", bearer.as_str()),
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
    fn parses_balance() {
        let d = parse(&json!({"balance": 4.2}), 0).unwrap();
        assert_eq!(
            d.balance,
            Some(Balance {
                amount: 4.2,
                currency: "USD".into()
            })
        );
        assert_eq!(parse(&json!({}), 0).unwrap_err(), FetchError::Format);
    }
}
