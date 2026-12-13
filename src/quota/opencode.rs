//! OpenCode message counts from `opencode stats`. OpenCode has no quota of its own (free
//! Zen models are limited server-side), so this is informational: it never blocks a run.

use std::process::Stdio;
use std::time::Duration;

use super::kiro::strip_ansi;
use super::{FetchError, MessageUsage, ProviderData};
use crate::backends::BackendKind;

pub const SOURCE: &str = "opencode stats";
/// Days counted; shown as the period label (`7d`).
const DAYS: u32 = 7;
/// Models named on the Detail panel's one `models` line.
const TOP_MODELS: usize = 3;

const BOX_CHARS: &str = "│┌┐└┘├┤┬┴┼─";

/// Last whitespace-separated token as a count: `Messages     12` → ("Messages", 12).
fn key_count(line: &str) -> Option<(&str, u64)> {
    let (key, val) = line.rsplit_once(char::is_whitespace)?;
    Some((key.trim(), val.parse().ok()?))
}

/// Section titles (`OVERVIEW`, `MODEL USAGE`, ...) have letters and no lowercase.
fn is_section_title(line: &str) -> bool {
    line.chars().any(|c| c.is_ascii_alphabetic()) && !line.chars().any(|c| c.is_lowercase())
}

/// Parses the box tables `opencode stats --models` prints: under MODEL USAGE, a
/// `provider/model` line followed by its own `Messages` row. The OVERVIEW `Messages` row
/// also counts the user's own prompts, so the total is the sum of model replies; the
/// OVERVIEW row only proves the output is a stats report.
pub fn parse(text: &str, period: &str) -> Result<ProviderData, FetchError> {
    let clean = strip_ansi(text);
    let (mut overview, mut in_models, mut current) = (false, false, None::<String>);
    let mut by_model: Vec<(String, u64)> = Vec::new();
    for raw in clean.lines() {
        let line = raw.trim_matches(|c: char| c.is_whitespace() || BOX_CHARS.contains(c));
        if line.is_empty() {
            continue;
        }
        if is_section_title(line) {
            in_models = line.eq_ignore_ascii_case("MODEL USAGE");
            current = None;
            continue;
        }
        if let Some(("Messages", n)) = key_count(line) {
            if in_models {
                if let Some(model) = current.take() {
                    by_model.push((model, n));
                }
            } else {
                overview = true;
            }
            continue;
        }
        if in_models && !line.contains(char::is_whitespace) && line.contains('/') {
            current = Some(line.to_string());
        }
    }
    if !overview {
        return Err(FetchError::Format);
    }
    let total = by_model.iter().map(|(_, n)| n).sum();
    by_model.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    by_model.truncate(TOP_MODELS);
    Ok(ProviderData {
        usage: Some(MessageUsage {
            period: period.to_string(),
            total,
            by_model,
        }),
        ..Default::default()
    })
}

pub async fn fetch() -> Result<ProviderData, FetchError> {
    let cmd = crate::resolver::resolve_cli(BackendKind::Opencode.binary_candidates())
        .ok_or(FetchError::NotLoggedIn)?;
    let mut c = tokio::process::Command::new(&cmd.program);
    c.args(&cmd.prefix_args)
        // `--models` without a number lists every model, so the total covers all of them.
        .args([
            "stats",
            "--days",
            &DAYS.to_string(),
            "--tools",
            "0",
            "--models",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(15), c.output())
        .await
        .map_err(|_| FetchError::Network)?
        .map_err(|_| FetchError::Network)?;
    parse(&String::from_utf8_lossy(&out.stdout), &format!("{DAYS}d"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::{QuotaLevel, compute_level};

    const SAMPLE: &str = "\
┌────────────────────────────────────────────────────────┐
│                       OVERVIEW                         │
├────────────────────────────────────────────────────────┤
│Sessions                                              3 │
│Messages                                              6 │
│Days                                                  7 │
└────────────────────────────────────────────────────────┘

┌────────────────────────────────────────────────────────┐
│                    COST & TOKENS                       │
├────────────────────────────────────────────────────────┤
│Total Cost                                        $0.00 │
│Input                                             23.5K │
└────────────────────────────────────────────────────────┘

┌────────────────────────────────────────────────────────┐
│                      MODEL USAGE                       │
├────────────────────────────────────────────────────────┤
│ opencode/deepseek-v4.1-flash-free                      │
│  Messages                                            1 │
│  Input Tokens                                        0 │
├────────────────────────────────────────────────────────┤
│ opencode/big-pickle                                    │
│  Messages                                            2 │
│  Cost                                          $0.0000 │
├────────────────────────────────────────────────────────┤
\u{1b}[1A└────────────────────────────────────────────────────────┘
";

    #[test]
    fn parses_total_and_models_busiest_first() {
        let d = parse(SAMPLE, "7d").unwrap();
        let u = d.usage.unwrap();
        assert_eq!(u.period, "7d");
        assert_eq!(u.total, 3);
        assert_eq!(
            u.by_model,
            vec![
                ("opencode/big-pickle".to_string(), 2),
                ("opencode/deepseek-v4.1-flash-free".to_string(), 1)
            ]
        );
    }

    #[test]
    fn empty_period_has_no_models_and_never_blocks() {
        let text = "│                       OVERVIEW                         │\n\
                    │Messages                                              0 │\n";
        let d = parse(text, "7d").unwrap();
        assert_eq!(d.usage.as_ref().unwrap().total, 0);
        assert!(d.usage.as_ref().unwrap().by_model.is_empty());
        assert_eq!(compute_level(&d), QuotaLevel::Unknown);
    }

    #[test]
    fn total_counts_every_model_but_lists_the_top_three() {
        let mut text = String::from(
            "│Messages   99 │
│ MODEL USAGE │
",
        );
        for i in 1..=7u64 {
            text.push_str(&format!(
                "│ p/m{i} │
│  Messages   {i} │
"
            ));
        }
        let u = parse(&text, "7d").unwrap().usage.unwrap();
        assert_eq!(u.total, 28);
        assert_eq!(u.by_model.len(), 3);
        assert_eq!(u.by_model[0], ("p/m7".to_string(), 7));
    }

    #[test]
    fn noise_is_a_format_error() {
        assert_eq!(
            parse("Error: database is locked", "7d").unwrap_err(),
            FetchError::Format
        );
    }
}
