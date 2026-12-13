//! Kiro monthly credits, read from `kiro-cli chat --no-interactive /usage`.

use std::process::Stdio;
use std::time::Duration;

use super::time::parse_rfc3339;
use super::{FetchError, ProviderData, QuotaWindow};

pub const SOURCE: &str = "kiro-cli /usage";

pub(super) fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Parses lines like `Estimated Usage | resets on 2027-01-01 | KIRO FREE`
/// and `Credits (0.59 of 50 covered in plan), 1.2%`.
pub fn parse(text: &str) -> Result<ProviderData, FetchError> {
    let clean = strip_ansi(text);
    let (mut reset, mut used, mut limit, mut pct) = (None, None, None, None);
    for line in clean.lines().map(str::trim) {
        if let Some(idx) = line.find("resets on ") {
            reset = line[idx + "resets on ".len()..]
                .split(|c: char| c.is_whitespace() || c == '|')
                .next()
                .and_then(parse_rfc3339);
        }
        if line.to_ascii_lowercase().starts_with("credits") {
            if let Some(open) = line.find('(') {
                let mut words = line[open + 1..].split_whitespace();
                used = words.next().and_then(|s| s.parse::<f64>().ok());
                if words.next() == Some("of") {
                    limit = words
                        .next()
                        .and_then(|s| s.trim_end_matches(')').parse::<f64>().ok());
                }
            }
            pct = line
                .rsplit(',')
                .next()
                .and_then(|s| s.trim().trim_end_matches('%').parse::<f64>().ok());
        }
    }
    let used_percent = match (used, limit) {
        (Some(u), Some(l)) if l > 0.0 => Some(u / l * 100.0),
        _ => pct,
    }
    .ok_or(FetchError::Format)?
    .clamp(0.0, 100.0);
    Ok(ProviderData {
        windows: vec![QuotaWindow {
            label: "monthly".to_string(),
            used_percent: Some(used_percent),
            resets_at_unix: reset,
        }],
        ..Default::default()
    })
}

pub async fn fetch() -> Result<ProviderData, FetchError> {
    let cmd = crate::backends::kiro::resolve_kiro_cli().ok_or(FetchError::NotLoggedIn)?;
    let mut c = tokio::process::Command::new(&cmd.program);
    c.args(&cmd.prefix_args)
        .args(["chat", "--no-interactive", "/usage"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(10), c.output())
        .await
        .map_err(|_| FetchError::Network)?
        .map_err(|_| FetchError::Network)?;
    parse(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Estimated Usage | resets on 2027-01-01 | KIRO FREE\n\
        \u{1b}[1mCredits (0.59 of 50 covered in plan), 1.2%\u{1b}[0m\n\
        Manage your plan at https://app.kiro.dev/account/usage\n";

    #[test]
    fn parses_real_usage_output() {
        let d = parse(SAMPLE).unwrap();
        let w = &d.windows[0];
        assert_eq!(w.label, "monthly");
        assert!((w.used_percent.unwrap() - 1.18).abs() < 0.01);
        assert_eq!(w.resets_at_unix, Some(1_798_761_600));
    }

    #[test]
    fn used_over_limit_is_clamped_to_100() {
        let d = parse("Credits (55 of 50 covered in plan), 110%").unwrap();
        assert_eq!(d.windows[0].used_percent, Some(100.0));
    }

    #[test]
    fn falls_back_to_percent_and_rejects_noise() {
        assert_eq!(
            parse("Credits used, 85%").unwrap().windows[0].used_percent,
            Some(85.0)
        );
        assert_eq!(
            parse("That path doesn't exist.").unwrap_err(),
            FetchError::Format
        );
    }
}
