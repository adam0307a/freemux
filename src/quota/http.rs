//! Blocking JSON HTTP helpers. Call only inside `tokio::task::spawn_blocking`.

use std::time::Duration;

use serde_json::Value;

use super::FetchError;

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        // Never follow redirects: credential headers must reach only the provider host.
        .max_redirects(0)
        .build()
        .into()
}

fn map_err(err: ureq::Error) -> FetchError {
    match err {
        ureq::Error::StatusCode(401 | 403) => FetchError::TokenExpired,
        ureq::Error::StatusCode(code) => FetchError::Http(code),
        _ => FetchError::Network,
    }
}

/// Redirects are disabled, so a 3xx arrives as a plain response: report it as an HTTP error.
fn check_redirect(code: u16) -> Result<(), FetchError> {
    if (300..400).contains(&code) {
        Err(FetchError::Http(code))
    } else {
        Ok(())
    }
}

pub fn get_json(url: &str, headers: &[(&str, &str)]) -> Result<Value, FetchError> {
    let mut req = agent().get(url);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut resp = req.call().map_err(map_err)?;
    check_redirect(resp.status().as_u16())?;
    resp.body_mut()
        .read_json::<Value>()
        .map_err(|_| FetchError::Format)
}

/// POST a JSON body and read a JSON answer (Connect RPC style endpoints).
pub fn post_json(url: &str, headers: &[(&str, &str)], body: &Value) -> Result<Value, FetchError> {
    let mut req = agent().post(url);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut resp = req.send_json(body).map_err(map_err)?;
    check_redirect(resp.status().as_u16())?;
    resp.body_mut()
        .read_json::<Value>()
        .map_err(|_| FetchError::Format)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_auth_failures_to_token_expired() {
        assert_eq!(
            map_err(ureq::Error::StatusCode(401)),
            FetchError::TokenExpired
        );
        assert_eq!(
            map_err(ureq::Error::StatusCode(403)),
            FetchError::TokenExpired
        );
        assert_eq!(map_err(ureq::Error::StatusCode(500)), FetchError::Http(500));
    }

    #[test]
    fn redirect_status_is_an_http_error() {
        assert_eq!(check_redirect(302), Err(FetchError::Http(302)));
        assert_eq!(check_redirect(200), Ok(()));
    }
}
