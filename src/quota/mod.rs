//! Per-backend quota visibility.
//! Design: docs/superpowers/specs/2026-12-09-agent-quota-design.md

pub mod agy;
pub mod claude;
pub mod cline;
pub mod codex;
pub mod copilot;
pub mod creds;
pub mod deepseek;
pub mod devin;
pub mod display;
pub mod http;
pub mod kilo;
pub mod kiro;
pub mod opencode;
pub mod store;
pub mod time;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;

pub use time::now_unix;

pub use store::STORE;

use crate::backends::BackendKind;

/// The executable name a user would run to re-login (`claude`, `kiro-cli`, ...).
pub fn cli_name(backend: BackendKind) -> &'static str {
    backend
        .binary_candidates()
        .first()
        .copied()
        .unwrap_or("cli")
}

/// Traffic-light level for one backend's quota.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum QuotaLevel {
    Ok,
    Low,
    Exhausted,
    Unknown,
}

/// One usage window (5h, 7d, monthly, a model bucket, ...).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuotaWindow {
    pub label: String,
    pub used_percent: Option<f64>,
    #[serde(rename = "resets_at", serialize_with = "time::ser_opt_rfc3339")]
    pub resets_at_unix: Option<i64>,
}

/// Prepaid balance (Kilo, DeepSeek, Cline, Devin extra usage). Informational only.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Balance {
    pub amount: f64,
    pub currency: String,
}

/// Messages a CLI reports for a recent period (OpenCode `stats`). Informational only:
/// it never changes the level.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MessageUsage {
    /// The period the counts cover, e.g. `7d`.
    pub period: String,
    pub total: u64,
    /// Busiest models first, as `(provider/model, messages)`.
    pub by_model: Vec<(String, u64)>,
}

/// What freemux knows about one backend's quota. Holds no credential.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuotaStatus {
    pub level: QuotaLevel,
    pub windows: Vec<QuotaWindow>,
    pub balance: Option<Balance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<MessageUsage>,
    pub runs_today: u32,
    pub source: String,
    #[serde(serialize_with = "time::ser_opt_rfc3339")]
    pub fetched_at: Option<i64>,
    pub stale: bool,
    pub error: Option<String>,
    /// When a fetched Exhausted level stops blocking (unix seconds); only set for fetched
    /// Exhausted data, computed from the windows that can actually block.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "time::ser_opt_rfc3339"
    )]
    pub exhausted_until: Option<i64>,
}

impl QuotaStatus {
    pub fn unknown(source: &str, error: Option<String>, fetched_at: Option<i64>) -> Self {
        Self {
            level: QuotaLevel::Unknown,
            windows: Vec::new(),
            balance: None,
            usage: None,
            runs_today: 0,
            source: source.to_string(),
            fetched_at,
            stale: false,
            error,
            exhausted_until: None,
        }
    }
}

/// Raw data one provider returned, before level rules are applied.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProviderData {
    pub windows: Vec<QuotaWindow>,
    pub balance: Option<Balance>,
    pub usage: Option<MessageUsage>,
    /// The provider says the limit is reached even if no window shows 100%.
    pub limit_reached: bool,
    /// Exhausted only when every window is at 100% (per-model buckets, e.g. Gemini).
    pub exhaust_when_all: bool,
    /// Labels of windows that can never exhaust the backend (capped at Low); their
    /// displayed percent stays truthful.
    pub soft_labels: Vec<String>,
}

/// Why a quota fetch produced no data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    NotLoggedIn,
    TokenExpired,
    Http(u16),
    Network,
    Format,
    Unsupported,
}

impl FetchError {
    /// Short human reason shown in the Detail panel and JSON `error`.
    pub fn reason(self, cli: &str) -> String {
        match self {
            FetchError::NotLoggedIn => "not logged in".to_string(),
            FetchError::TokenExpired => format!("token expired — refreshes on next `{cli}` run"),
            FetchError::Http(code) => format!("http {code}"),
            FetchError::Network => "network error or timeout".to_string(),
            FetchError::Format => "format changed".to_string(),
            FetchError::Unsupported => "no quota data available".to_string(),
        }
    }
}

/// Apply the spec's level rules to one provider result.
pub fn compute_level(data: &ProviderData) -> QuotaLevel {
    if data.limit_reached {
        return QuotaLevel::Exhausted;
    }
    let used: Vec<f64> = data
        .windows
        .iter()
        .filter_map(|w| {
            let p = w.used_percent?;
            Some(if data.soft_labels.contains(&w.label) {
                p.min(99.0)
            } else {
                p
            })
        })
        .collect();
    if used.is_empty() {
        return match &data.balance {
            Some(b) if b.amount <= 0.0 => QuotaLevel::Low,
            Some(_) => QuotaLevel::Ok,
            None => QuotaLevel::Unknown,
        };
    }
    let max = used.iter().copied().fold(f64::MIN, f64::max);
    let min = used.iter().copied().fold(f64::MAX, f64::min);
    // A window with no reading counts as "not exhausted" under the all-windows rule.
    let unread = data.windows.iter().any(|w| w.used_percent.is_none());
    let exhausted = if data.exhaust_when_all {
        !unread && min >= 100.0
    } else {
        max >= 100.0
    };
    if exhausted {
        QuotaLevel::Exhausted
    } else if max >= 80.0 {
        QuotaLevel::Low
    } else {
        QuotaLevel::Ok
    }
}

/// When a fetched Exhausted result stops blocking: the latest reset among the hard windows
/// that are full (or, for all-windows providers, the earliest full window). Unknown reset
/// times fall back to `fetched_at + EXHAUSTED_TTL_SECS`.
pub fn compute_exhausted_until(data: &ProviderData, fetched_at: i64) -> i64 {
    let fallback = fetched_at + EXHAUSTED_TTL_SECS;
    let full: Vec<&QuotaWindow> = data
        .windows
        .iter()
        .filter(|w| w.used_percent.is_some_and(|p| p >= 100.0))
        .filter(|w| data.exhaust_when_all || !data.soft_labels.contains(&w.label))
        .collect();
    if full.is_empty() || full.iter().any(|w| w.resets_at_unix.is_none()) {
        return fallback;
    }
    let resets = full.iter().filter_map(|w| w.resets_at_unix);
    let end = if data.exhaust_when_all {
        resets.min()
    } else {
        resets.max()
    };
    end.unwrap_or(fallback)
}

type FetchFn = fn(&Path, i64) -> Result<ProviderData, FetchError>;

/// Fetch raw data for `backend`. `None` for backends without a quota API.
async fn fetch_provider(
    backend: BackendKind,
) -> Option<(&'static str, Result<ProviderData, FetchError>)> {
    let now = now_unix();
    let (source, f): (&'static str, FetchFn) = match backend {
        BackendKind::Claude => (claude::SOURCE, claude::fetch),
        BackendKind::Codex => (codex::SOURCE, codex::fetch),
        BackendKind::Copilot => (copilot::SOURCE, copilot::fetch),
        BackendKind::Kilo => (kilo::SOURCE, kilo::fetch),
        BackendKind::Deepseek => (deepseek::SOURCE, deepseek::fetch),
        BackendKind::Cline => (cline::SOURCE, cline::fetch),
        BackendKind::Devin => (devin::SOURCE, devin::fetch),
        BackendKind::Kiro => return Some((kiro::SOURCE, kiro::fetch().await)),
        BackendKind::Agy => return Some((agy::SOURCE, agy::fetch().await)),
        BackendKind::Opencode => return Some((opencode::SOURCE, opencode::fetch().await)),
    };
    let result = match crate::config::home_dir() {
        Some(home) => tokio::task::spawn_blocking(move || f(&home, now))
            .await
            .unwrap_or(Err(FetchError::Network)),
        None => Err(FetchError::NotLoggedIn),
    };
    Some((source, result))
}

/// Fetch one backend's quota and store it. Tests and disabled quota never touch the network.
pub async fn refresh(backend: BackendKind) -> QuotaStatus {
    if cfg!(test) || !is_enabled() {
        return STORE.apply_local(backend, now_unix());
    }
    match fetch_provider(backend).await {
        Some((source, result)) => STORE.apply_fetch(backend, source, result, now_unix()),
        None => STORE.apply_local(backend, now_unix()),
    }
}

/// Refresh several backends in parallel; each fetch has its own timeout.
pub async fn refresh_many(backends: &[BackendKind]) {
    let mut set = tokio::task::JoinSet::new();
    for &backend in backends {
        set.spawn(refresh(backend));
    }
    while set.join_next().await.is_some() {}
}

const RATE_LIMIT_MARKERS: &[&str] = &[
    "rate limit",
    "rate_limit",
    "ratelimit",
    "too many requests",
    "quota exceeded",
    "usage limit",
    "insufficient balance",
    "insufficient_quota",
    "payment required",
    "credit balance is too low",
];

/// True when `t` contains "429" as a standalone number (not adjacent to another ASCII digit).
fn has_status_429(t: &str) -> bool {
    let bytes = t.as_bytes();
    t.match_indices("429").any(|(i, _)| {
        let before_ok = i == 0 || !bytes[i - 1].is_ascii_digit();
        let after = i + 3;
        let after_ok = after >= bytes.len() || !bytes[after].is_ascii_digit();
        before_ok && after_ok
    })
}

pub fn looks_rate_limited(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    RATE_LIMIT_MARKERS.iter().any(|m| t.contains(m)) || has_status_429(&t)
}

static BACKGROUND_REFRESH: AtomicBool = AtomicBool::new(false);
static QUOTA_DISABLED: AtomicBool = AtomicBool::new(false);

fn is_truthy_env(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn env_disables_quota() -> bool {
    std::env::var("FREEMUX_NO_QUOTA")
        .ok()
        .is_some_and(|v| is_truthy_env(&v))
}

/// Apply `[quota] enabled` from config at process startup (`tui`, `serve`).
pub fn set_enabled(enabled: bool) {
    QUOTA_DISABLED.store(!enabled, Ordering::Relaxed);
}

/// False when disabled via `[quota] enabled = false` or `FREEMUX_NO_QUOTA=1`.
pub fn is_enabled() -> bool {
    !QUOTA_DISABLED.load(Ordering::Relaxed) && !env_disables_quota()
}

/// True when `FREEMUX_NO_QUOTA` forces quota lookups off for the whole process.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn env_forces_disabled() -> bool {
    env_disables_quota()
}

fn quota_pref_path() -> Option<std::path::PathBuf> {
    crate::config::home_dir().map(|h| h.join(".freemux").join("quota"))
}

/// Load the TUI user's persisted `Q` quota toggle (`Some(true)` / `Some(false)` / `None`).
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn load_quota_pref() -> Option<bool> {
    quota_pref_path().and_then(|p| load_quota_pref_from(&p))
}

/// Persist the TUI `Q` quota toggle next to `~/.freemux/theme`; errors are ignored.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn save_quota_pref(enabled: bool) {
    if let Some(path) = quota_pref_path() {
        let _ = save_quota_pref_to(&path, enabled);
    }
}

#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn load_quota_pref_from(path: &Path) -> Option<bool> {
    let raw = std::fs::read_to_string(path).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "1" | "true" | "yes" => Some(true),
        "off" | "0" | "false" | "no" => Some(false),
        _ => None,
    }
}

#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn save_quota_pref_to(path: &Path, enabled: bool) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, if enabled { "on\n" } else { "off\n" })
}

/// Long-lived processes (TUI, MCP server) call this so `after_run` refreshes quota in the
/// background; one-shot CLI runs skip the pointless fetch.
pub fn enable_background_refresh() {
    BACKGROUND_REFRESH.store(true, Ordering::Relaxed);
}

/// Called after every backend attempt: count it, mark rate limits, refresh in background.
pub fn after_run(backend: BackendKind, failure: Option<&str>) {
    let now = now_unix();
    STORE.record_run(backend, now);
    if failure.is_some_and(looks_rate_limited) {
        STORE.mark_exhausted(backend, None, now);
    }
    if BACKGROUND_REFRESH.load(Ordering::Relaxed)
        && is_enabled()
        && let Ok(handle) = tokio::runtime::Handle::try_current()
    {
        handle.spawn(refresh(backend));
    }
}

/// Without a known reset time, a fetched "exhausted" reading is trusted this long.
pub const EXHAUSTED_TTL_SECS: i64 = 15 * 60;

/// The level to act on: a fetched Exhausted that has outlived its reset time (or, with no
/// reset time known, `EXHAUSTED_TTL_SECS`) is outdated data and becomes Unknown.
pub fn effective_level(status: &QuotaStatus, now: i64) -> QuotaLevel {
    if status.level != QuotaLevel::Exhausted {
        return status.level;
    }
    let until = status
        .exhausted_until
        .or(status.fetched_at.map(|f| f + EXHAUSTED_TTL_SECS));
    if until.is_some_and(|u| u <= now) {
        QuotaLevel::Unknown
    } else {
        QuotaLevel::Exhausted
    }
}

/// `Some("resets in 2h14m")` when the status blocks the backend.
pub fn exhausted_hint(status: &QuotaStatus, now: i64) -> Option<String> {
    if effective_level(status, now) != QuotaLevel::Exhausted {
        return None;
    }
    // `exhausted_until` is the effective block end (the store folds an active rate-limit
    // mark into it); statuses built without it fall back to the earliest full window.
    let reset = status.exhausted_until.filter(|t| *t > now).or_else(|| {
        status
            .windows
            .iter()
            .filter(|w| w.used_percent.is_some_and(|p| p >= 100.0))
            .filter_map(|w| w.resets_at_unix)
            .filter(|t| *t > now)
            .min()
    });
    Some(match reset {
        Some(t) => format!("resets in {}", time::format_until(t, now)),
        None => "reset time unknown".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(pct: f64) -> QuotaWindow {
        QuotaWindow {
            label: "5h".into(),
            used_percent: Some(pct),
            resets_at_unix: None,
        }
    }

    fn data(windows: Vec<QuotaWindow>) -> ProviderData {
        ProviderData {
            windows,
            ..Default::default()
        }
    }

    #[test]
    fn level_thresholds() {
        assert_eq!(compute_level(&data(vec![win(0.0)])), QuotaLevel::Ok);
        assert_eq!(compute_level(&data(vec![win(79.0)])), QuotaLevel::Ok);
        assert_eq!(compute_level(&data(vec![win(80.0)])), QuotaLevel::Low);
        assert_eq!(
            compute_level(&data(vec![win(100.0)])),
            QuotaLevel::Exhausted
        );
        assert_eq!(
            compute_level(&data(vec![win(10.0), win(100.0)])),
            QuotaLevel::Exhausted
        );
        assert_eq!(compute_level(&ProviderData::default()), QuotaLevel::Unknown);
    }

    #[test]
    fn limit_reached_and_all_windows_rule() {
        let mut d = data(vec![win(5.0)]);
        d.limit_reached = true;
        assert_eq!(compute_level(&d), QuotaLevel::Exhausted);

        let mut per_model = data(vec![win(100.0), win(40.0)]);
        per_model.exhaust_when_all = true;
        assert_eq!(compute_level(&per_model), QuotaLevel::Low);
        per_model.windows[1] = win(100.0);
        assert_eq!(compute_level(&per_model), QuotaLevel::Exhausted);
    }

    #[test]
    fn balance_is_informational() {
        let mut d = ProviderData {
            balance: Some(Balance {
                amount: 0.0,
                currency: "USD".into(),
            }),
            ..Default::default()
        };
        assert_eq!(compute_level(&d), QuotaLevel::Low);
        d.balance = Some(Balance {
            amount: 4.2,
            currency: "USD".into(),
        });
        assert_eq!(compute_level(&d), QuotaLevel::Ok);
    }

    #[test]
    fn serializes_level_lowercase_and_times_as_rfc3339() {
        let mut s = QuotaStatus::unknown("oauth/usage", None, Some(1_769_072_400));
        s.level = QuotaLevel::Exhausted;
        s.windows.push(QuotaWindow {
            label: "5h".into(),
            used_percent: Some(100.0),
            resets_at_unix: Some(1_769_072_400),
        });
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["level"], "exhausted");
        assert_eq!(json["fetched_at"], "2026-01-22T09:00:00Z");
        assert_eq!(json["windows"][0]["resets_at"], "2026-01-22T09:00:00Z");
        assert!(json.get("exhausted_until").is_none());
        s.exhausted_until = Some(1_769_072_400);
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["exhausted_until"], "2026-01-22T09:00:00Z");
    }

    #[test]
    fn detects_rate_limit_text() {
        assert!(looks_rate_limited("Error: 429 Too Many Requests"));
        assert!(looks_rate_limited("Claude usage limit reached. Resets 5pm"));
        assert!(looks_rate_limited("API error: Insufficient Balance"));
        assert!(!looks_rate_limited("compile error in main.rs"));
    }

    #[test]
    fn bare_429_inside_numbers_is_not_a_rate_limit() {
        assert!(!looks_rate_limited("error at src/foo.rs:4291"));
        assert!(!looks_rate_limited("listening on port 14290"));
        assert!(!looks_rate_limited("used 1429 tokens"));
        assert!(looks_rate_limited("HTTP 429"));
        assert!(looks_rate_limited("status=429, retry later"));
        assert!(looks_rate_limited("429"));
    }

    #[test]
    fn exhausted_hint_uses_earliest_full_window() {
        let mut s = QuotaStatus::unknown("x", None, None);
        assert_eq!(exhausted_hint(&s, 0), None);
        s.level = QuotaLevel::Exhausted;
        assert_eq!(exhausted_hint(&s, 0).as_deref(), Some("reset time unknown"));
        s.windows = vec![
            QuotaWindow {
                label: "7d".into(),
                used_percent: Some(100.0),
                resets_at_unix: Some(7200),
            },
            QuotaWindow {
                label: "5h".into(),
                used_percent: Some(100.0),
                resets_at_unix: Some(2460),
            },
            QuotaWindow {
                label: "x".into(),
                used_percent: Some(10.0),
                resets_at_unix: Some(60),
            },
        ];
        assert_eq!(exhausted_hint(&s, 0).as_deref(), Some("resets in 41m"));
    }

    #[test]
    fn soft_windows_never_exhaust_and_unread_blocks_all_rule() {
        let mut d = data(vec![
            QuotaWindow {
                label: "7d opus".into(),
                used_percent: Some(100.0),
                resets_at_unix: None,
            },
            win(10.0),
        ]);
        d.soft_labels = vec!["7d opus".into()];
        assert_eq!(compute_level(&d), QuotaLevel::Low);
        d.windows[1] = win(100.0);
        assert_eq!(compute_level(&d), QuotaLevel::Exhausted);

        let mut g = data(vec![
            win(100.0),
            QuotaWindow {
                label: "unread".into(),
                used_percent: None,
                resets_at_unix: None,
            },
        ]);
        g.exhaust_when_all = true;
        assert_ne!(compute_level(&g), QuotaLevel::Exhausted);
    }

    #[test]
    fn effective_level_expires_stale_exhaustion() {
        let mut s = QuotaStatus::unknown("x", None, Some(1000));
        s.level = QuotaLevel::Exhausted;
        s.windows = vec![QuotaWindow {
            label: "5h".into(),
            used_percent: Some(100.0),
            resets_at_unix: Some(2000),
        }];
        s.exhausted_until = Some(2000);
        assert_eq!(effective_level(&s, 1999), QuotaLevel::Exhausted);
        assert_eq!(effective_level(&s, 2000), QuotaLevel::Unknown);
        assert_eq!(exhausted_hint(&s, 2000), None);
        s.windows[0].resets_at_unix = None;
        s.exhausted_until = None;
        assert_eq!(effective_level(&s, 1000 + 899), QuotaLevel::Exhausted);
        assert_eq!(effective_level(&s, 1000 + 900), QuotaLevel::Unknown);
    }

    #[tokio::test]
    async fn refresh_in_tests_stays_local() {
        let s = refresh(BackendKind::Claude).await;
        assert_eq!(s.source, "local");
    }

    #[test]
    fn status_never_contains_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let secret = "sk-ant-oat01-SECRET-TOKEN-VALUE";
        let path = dir.path().join(".claude");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join(".credentials.json"),
            format!(r#"{{"claudeAiOauth":{{"accessToken":"{secret}","expiresAt":1}}}}"#),
        )
        .unwrap();
        let err = creds::claude_token(dir.path(), now_unix()).unwrap_err();
        let store = store::QuotaStore::new();
        let status = store.apply_fetch(BackendKind::Claude, claude::SOURCE, Err(err), now_unix());
        let json = serde_json::to_string(&status).unwrap();
        assert!(!json.contains(secret));
        assert!(!format!("{status:?}").contains(secret));
    }

    #[test]
    fn truthy_env_recognizes_quota_disable_values() {
        for v in ["1", "true", "TRUE", " yes ", "on"] {
            assert!(is_truthy_env(v), "{v}");
        }
        for v in ["", "0", "false", "no", "off"] {
            assert!(!is_truthy_env(v), "{v}");
        }
    }

    #[test]
    fn quota_pref_roundtrips_and_handles_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quota");
        assert_eq!(load_quota_pref_from(&path), None);

        save_quota_pref_to(&path, false).unwrap();
        assert_eq!(load_quota_pref_from(&path), Some(false));

        save_quota_pref_to(&path, true).unwrap();
        assert_eq!(load_quota_pref_from(&path), Some(true));

        std::fs::write(&path, "unexpected\n").unwrap();
        assert_eq!(load_quota_pref_from(&path), None);
    }
}
