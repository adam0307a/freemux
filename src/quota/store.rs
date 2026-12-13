//! Process-wide quota cache. In memory only, never written to disk.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use tokio::sync::broadcast;

use super::{
    FetchError, ProviderData, QuotaLevel, QuotaStatus, QuotaWindow, cli_name,
    compute_exhausted_until, compute_level, effective_level,
};
use crate::backends::BackendKind;

/// How long a rate-limit error locks a backend out when no reset time is known.
pub const DEFAULT_MARK_SECS: i64 = 15 * 60;

#[derive(Debug, Default)]
struct Entry {
    fetched: Option<QuotaStatus>,
    marked_until: Option<i64>,
    /// Time of the last fetch attempt (success or failure); drives `needs_refresh`.
    last_attempt: Option<i64>,
    runs_day: i64,
    runs: u32,
}

pub struct QuotaStore {
    entries: Mutex<HashMap<BackendKind, Entry>>,
    tx: broadcast::Sender<(BackendKind, QuotaStatus)>,
}

pub static STORE: LazyLock<QuotaStore> = LazyLock::new(QuotaStore::new);

impl Default for QuotaStore {
    fn default() -> Self {
        Self::new()
    }
}

impl QuotaStore {
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(64);
        Self {
            entries: Mutex::new(HashMap::new()),
            tx,
        }
    }

    /// Every status change is broadcast here (the TUI forwards it to its event loop).
    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn subscribe(&self) -> broadcast::Receiver<(BackendKind, QuotaStatus)> {
        self.tx.subscribe()
    }

    pub fn record_run(&self, backend: BackendKind, now: i64) {
        let mut map = self.lock();
        let e = map.entry(backend).or_default();
        let day = now.div_euclid(86_400);
        if e.runs_day != day {
            e.runs_day = day;
            e.runs = 0;
        }
        e.runs += 1;
    }

    pub fn mark_exhausted(&self, backend: BackendKind, reset_at: Option<i64>, now: i64) {
        let status = {
            let mut map = self.lock();
            let e = map.entry(backend).or_default();
            e.marked_until = Some(
                reset_at
                    .filter(|t| *t > now)
                    .unwrap_or(now + DEFAULT_MARK_SECS),
            );
            view(e, now)
        };
        let _ = self.tx.send((backend, status));
    }

    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn clear_marks(&self) {
        for e in self.lock().values_mut() {
            e.marked_until = None;
        }
    }

    pub fn apply_fetch(
        &self,
        backend: BackendKind,
        source: &str,
        result: Result<ProviderData, FetchError>,
        now: i64,
    ) -> QuotaStatus {
        let status = {
            let mut map = self.lock();
            let e = map.entry(backend).or_default();
            let fetched = match result {
                Ok(data) => QuotaStatus {
                    level: compute_level(&data),
                    exhausted_until: (compute_level(&data) == QuotaLevel::Exhausted)
                        .then(|| compute_exhausted_until(&data, now)),
                    windows: data.windows,
                    balance: data.balance,
                    usage: data.usage,
                    runs_today: 0,
                    source: source.to_string(),
                    fetched_at: Some(now),
                    stale: false,
                    error: None,
                },
                Err(err) => {
                    let reason = err.reason(cli_name(backend));
                    match e.fetched.take() {
                        Some(prev)
                            if !prev.windows.is_empty()
                                || prev.balance.is_some()
                                || prev.usage.is_some() =>
                        {
                            // A failed fetch must never keep a backend blocked.
                            let level = if prev.level == QuotaLevel::Exhausted {
                                QuotaLevel::Unknown
                            } else {
                                prev.level
                            };
                            QuotaStatus {
                                level,
                                stale: true,
                                error: Some(reason),
                                ..prev
                            }
                        }
                        _ => QuotaStatus::unknown(source, Some(reason), Some(now)),
                    }
                }
            };
            e.fetched = Some(fetched);
            e.last_attempt = Some(now);
            view(e, now)
        };
        let _ = self.tx.send((backend, status.clone()));
        status
    }

    /// Backends without a quota API: keep only the local counter and marks.
    pub fn apply_local(&self, backend: BackendKind, now: i64) -> QuotaStatus {
        let status = {
            let mut map = self.lock();
            let e = map.entry(backend).or_default();
            e.fetched = Some(QuotaStatus::unknown("local", None, Some(now)));
            e.last_attempt = Some(now);
            view(e, now)
        };
        let _ = self.tx.send((backend, status.clone()));
        status
    }

    /// `None` until anything is known about `backend` in this process.
    pub fn current(&self, backend: BackendKind, now: i64) -> Option<QuotaStatus> {
        self.lock().get(&backend).map(|e| view(e, now))
    }

    pub fn needs_refresh(&self, backend: BackendKind, now: i64, max_age_secs: i64) -> bool {
        match self.lock().get(&backend).and_then(|e| e.last_attempt) {
            Some(t) => now - t >= max_age_secs,
            None => true,
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<BackendKind, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The status a reader sees: fetched data + today's counter + an active mark.
fn view(e: &Entry, now: i64) -> QuotaStatus {
    let mut s = e
        .fetched
        .clone()
        .unwrap_or_else(|| QuotaStatus::unknown("local", None, None));
    s.level = effective_level(&s, now);
    if s.level != QuotaLevel::Exhausted {
        s.exhausted_until = None;
    }
    s.runs_today = if e.runs_day == now.div_euclid(86_400) {
        e.runs
    } else {
        0
    };
    if let Some(until) = e.marked_until.filter(|u| *u > now) {
        // Blocked until the later of the active fetched block and the mark.
        s.exhausted_until = Some(s.exhausted_until.map_or(until, |f| f.max(until)));
        s.level = QuotaLevel::Exhausted;
        s.windows.insert(
            0,
            QuotaWindow {
                label: "rate-limit".to_string(),
                used_percent: Some(100.0),
                resets_at_unix: Some(until),
            },
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::Balance;

    const NOW: i64 = 1_769_072_400;

    fn ok_data(pct: f64) -> ProviderData {
        ProviderData {
            windows: vec![QuotaWindow {
                label: "5h".into(),
                used_percent: Some(pct),
                resets_at_unix: None,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn counts_runs_per_day() {
        let store = QuotaStore::new();
        assert!(store.current(BackendKind::Claude, NOW).is_none());
        store.record_run(BackendKind::Claude, NOW);
        store.record_run(BackendKind::Claude, NOW + 10);
        assert_eq!(
            store
                .current(BackendKind::Claude, NOW + 10)
                .unwrap()
                .runs_today,
            2
        );
        assert_eq!(
            store
                .current(BackendKind::Claude, NOW + 86_400)
                .unwrap()
                .runs_today,
            0
        );
        store.record_run(BackendKind::Claude, NOW + 86_400);
        assert_eq!(
            store
                .current(BackendKind::Claude, NOW + 86_400)
                .unwrap()
                .runs_today,
            1
        );
    }

    #[test]
    fn mark_expires_and_survives_successful_fetch() {
        let store = QuotaStore::new();
        store.mark_exhausted(BackendKind::Codex, None, NOW);
        let s = store.current(BackendKind::Codex, NOW).unwrap();
        assert_eq!(s.level, QuotaLevel::Exhausted);
        assert_eq!(s.windows[0].resets_at_unix, Some(NOW + DEFAULT_MARK_SECS));

        let after_fetch =
            store.apply_fetch(BackendKind::Codex, "wham/usage", Ok(ok_data(30.0)), NOW + 5);
        assert_eq!(after_fetch.level, QuotaLevel::Exhausted);

        let later = store
            .current(BackendKind::Codex, NOW + DEFAULT_MARK_SECS + 1)
            .unwrap();
        assert_eq!(later.level, QuotaLevel::Ok);
    }

    #[test]
    fn clear_marks_unblocks() {
        let store = QuotaStore::new();
        store.mark_exhausted(BackendKind::Codex, Some(NOW + 3600), NOW);
        store.clear_marks();
        assert_eq!(
            store.current(BackendKind::Codex, NOW).unwrap().level,
            QuotaLevel::Unknown
        );
    }

    #[test]
    fn error_keeps_previous_data_as_stale() {
        let store = QuotaStore::new();
        store.apply_fetch(BackendKind::Claude, "oauth/usage", Ok(ok_data(62.0)), NOW);
        let s = store.apply_fetch(
            BackendKind::Claude,
            "oauth/usage",
            Err(FetchError::Network),
            NOW + 60,
        );
        assert!(s.stale);
        assert_eq!(s.windows[0].used_percent, Some(62.0));
        assert_eq!(s.error.as_deref(), Some("network error or timeout"));
    }

    #[test]
    fn error_without_previous_data_is_unknown_with_reason() {
        let store = QuotaStore::new();
        let s = store.apply_fetch(
            BackendKind::Claude,
            "oauth/usage",
            Err(FetchError::TokenExpired),
            NOW,
        );
        assert_eq!(s.level, QuotaLevel::Unknown);
        assert_eq!(
            s.error.as_deref(),
            Some("token expired — refreshes on next `claude` run")
        );
    }

    #[test]
    fn balance_fetch_and_refresh_age() {
        let store = QuotaStore::new();
        assert!(store.needs_refresh(BackendKind::Kilo, NOW, 60));
        let data = ProviderData {
            balance: Some(Balance {
                amount: 4.2,
                currency: "USD".into(),
            }),
            ..Default::default()
        };
        store.apply_fetch(BackendKind::Kilo, "profile/balance", Ok(data), NOW);
        assert!(!store.needs_refresh(BackendKind::Kilo, NOW + 59, 60));
        assert!(store.needs_refresh(BackendKind::Kilo, NOW + 60, 60));
    }

    #[test]
    fn failed_refresh_still_backs_off() {
        let store = QuotaStore::new();
        store.apply_fetch(BackendKind::Claude, "oauth/usage", Ok(ok_data(10.0)), NOW);
        let s = store.apply_fetch(
            BackendKind::Claude,
            "oauth/usage",
            Err(FetchError::Network),
            NOW + 120,
        );
        assert_eq!(s.fetched_at, Some(NOW));
        assert!(s.stale);
        assert!(!store.needs_refresh(BackendKind::Claude, NOW + 130, 60));
        assert!(store.needs_refresh(BackendKind::Claude, NOW + 180, 60));
    }

    fn exhausted_data(reset: Option<i64>) -> ProviderData {
        ProviderData {
            windows: vec![QuotaWindow {
                label: "5h".into(),
                used_percent: Some(100.0),
                resets_at_unix: reset,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn exhausted_with_passed_reset_is_not_exhausted() {
        let store = QuotaStore::new();
        store.apply_fetch(
            BackendKind::Claude,
            "x",
            Ok(exhausted_data(Some(NOW + 600))),
            NOW,
        );
        assert_eq!(
            store.current(BackendKind::Claude, NOW + 599).unwrap().level,
            QuotaLevel::Exhausted
        );
        assert_eq!(
            store.current(BackendKind::Claude, NOW + 600).unwrap().level,
            QuotaLevel::Unknown
        );
    }

    #[test]
    fn exhausted_then_fetch_error_is_not_exhausted() {
        let store = QuotaStore::new();
        store.apply_fetch(
            BackendKind::Claude,
            "x",
            Ok(exhausted_data(Some(NOW + 3600))),
            NOW,
        );
        let s = store.apply_fetch(BackendKind::Claude, "x", Err(FetchError::Network), NOW + 10);
        assert!(s.stale);
        assert_eq!(s.windows[0].used_percent, Some(100.0));
        assert_ne!(s.level, QuotaLevel::Exhausted);
    }

    #[test]
    fn exhausted_without_reset_time_expires_after_900s() {
        let store = QuotaStore::new();
        store.apply_fetch(BackendKind::Claude, "x", Ok(exhausted_data(None)), NOW);
        assert_eq!(
            store.current(BackendKind::Claude, NOW + 899).unwrap().level,
            QuotaLevel::Exhausted
        );
        assert_eq!(
            store.current(BackendKind::Claude, NOW + 900).unwrap().level,
            QuotaLevel::Unknown
        );
    }

    fn w(label: &str, pct: f64, reset: Option<i64>) -> QuotaWindow {
        QuotaWindow {
            label: label.into(),
            used_percent: Some(pct),
            resets_at_unix: reset,
        }
    }

    #[test]
    fn soft_window_does_not_extend_fetched_block() {
        let store = QuotaStore::new();
        let data = ProviderData {
            windows: vec![
                w("5h", 100.0, Some(NOW + 3600)),
                w("7d opus", 100.0, Some(NOW + 5 * 86_400)),
            ],
            soft_labels: vec!["7d opus".into()],
            ..Default::default()
        };
        let s = store.apply_fetch(BackendKind::Claude, "x", Ok(data), NOW);
        assert_eq!(s.level, QuotaLevel::Exhausted);
        assert_eq!(s.exhausted_until, Some(NOW + 3600));
        assert_eq!(
            store
                .current(BackendKind::Claude, NOW + 3599)
                .unwrap()
                .level,
            QuotaLevel::Exhausted
        );
        assert_ne!(
            store
                .current(BackendKind::Claude, NOW + 3601)
                .unwrap()
                .level,
            QuotaLevel::Exhausted
        );
    }

    #[test]
    fn exhaust_when_all_ends_at_earliest_bucket_reset() {
        let store = QuotaStore::new();
        let data = ProviderData {
            windows: vec![
                w("a", 100.0, Some(NOW + 600)),
                w("b", 100.0, Some(NOW + 7200)),
            ],
            exhaust_when_all: true,
            ..Default::default()
        };
        store.apply_fetch(BackendKind::Codex, "x", Ok(data), NOW);
        assert_eq!(
            store.current(BackendKind::Codex, NOW).unwrap().level,
            QuotaLevel::Exhausted
        );
        assert_ne!(
            store.current(BackendKind::Codex, NOW + 601).unwrap().level,
            QuotaLevel::Exhausted
        );
    }

    #[test]
    fn hard_windows_use_latest_reset_and_missing_reset_falls_back() {
        let store = QuotaStore::new();
        let data = ProviderData {
            windows: vec![
                w("5h", 100.0, Some(NOW + 600)),
                w("7d", 100.0, Some(NOW + 7200)),
            ],
            ..Default::default()
        };
        let s = store.apply_fetch(BackendKind::Codex, "x", Ok(data), NOW);
        assert_eq!(s.exhausted_until, Some(NOW + 7200));
        let data = ProviderData {
            limit_reached: true,
            ..Default::default()
        };
        let s = store.apply_fetch(BackendKind::Codex, "x", Ok(data), NOW);
        assert_eq!(s.exhausted_until, Some(NOW + 900));
    }

    #[test]
    fn hint_with_active_mark_shows_future_time_never_now() {
        let store = QuotaStore::new();
        store.apply_fetch(
            BackendKind::Claude,
            "x",
            Ok(exhausted_data(Some(NOW + 600))),
            NOW,
        );
        store.mark_exhausted(BackendKind::Claude, Some(NOW + 3600), NOW);
        // Fetched block has expired, the mark is still active.
        let s = store.current(BackendKind::Claude, NOW + 700).unwrap();
        assert_eq!(s.level, QuotaLevel::Exhausted);
        let hint = crate::quota::exhausted_hint(&s, NOW + 700).unwrap();
        assert!(hint.starts_with("resets in "), "{hint}");
        assert_ne!(hint, "resets in now");
        assert_eq!(hint, "resets in 48m");
    }

    #[test]
    fn broadcasts_updates() {
        let store = QuotaStore::new();
        let mut rx = store.subscribe();
        store.apply_local(BackendKind::Opencode, NOW);
        let (backend, status) = rx.try_recv().unwrap();
        assert_eq!(backend, BackendKind::Opencode);
        assert_eq!(status.source, "local");
    }
}
