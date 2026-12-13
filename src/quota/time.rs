//! Small time helpers so the quota module needs no date-time crate.

use std::time::{SystemTime, UNIX_EPOCH};

/// Current time as unix seconds (0 if the clock is before 1970).
pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Parse a non-empty string of ASCII digits only (rejects signs and whitespace).
fn digits(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Parse `YYYY-MM-DD`, or `YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)`, into unix seconds.
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let s = s.trim();
    let date = s.get(0..10)?;
    if date.get(4..5)? != "-" || date.get(7..8)? != "-" {
        return None;
    }
    let y = digits(date.get(0..4)?)?;
    let m = digits(date.get(5..7)?)? as u32;
    let d = digits(date.get(8..10)?)? as u32;
    if !(1..=12).contains(&m) || !(1..=days_in_month(y, m)).contains(&d) {
        return None;
    }
    let days = days_from_civil(y, m, d);
    let rest = &s[10..];
    if rest.is_empty() {
        return Some(days * 86_400);
    }
    let rest = rest.strip_prefix('T').or_else(|| rest.strip_prefix(' '))?;
    if rest.get(2..3)? != ":" || rest.get(5..6)? != ":" {
        return None;
    }
    let hh = digits(rest.get(0..2)?)?;
    let mm = digits(rest.get(3..5)?)?;
    let ss = digits(rest.get(6..8)?)?;
    if hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let mut tail = rest.get(8..)?;
    if let Some(frac) = tail.strip_prefix('.') {
        let n = frac
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(frac.len());
        if n == 0 {
            return None;
        }
        tail = &frac[n..];
    }
    let offset = if tail.is_empty() || tail.eq_ignore_ascii_case("z") {
        0
    } else {
        let sign = match tail.as_bytes()[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        if tail.len() != 6 || tail.get(3..4)? != ":" {
            return None;
        }
        let oh = digits(tail.get(1..3)?)?;
        let om = digits(tail.get(4..6)?)?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    };
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss - offset)
}

/// Format unix seconds as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_rfc3339(t: i64) -> String {
    let (y, m, d) = civil_from_days(t.div_euclid(86_400));
    let secs = t.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// Short "time until" text: `3d4h`, `2h14m`, `41m`, `now`.
pub fn format_until(reset: i64, now: i64) -> String {
    let secs = reset - now;
    if secs <= 0 {
        return "now".to_string();
    }
    let (d, h, m) = (secs / 86_400, (secs % 86_400) / 3600, (secs % 3600) / 60);
    if d > 0 {
        format!("{d}d{h}h")
    } else if h > 0 {
        format!("{h}h{m:02}m")
    } else {
        format!("{}m", m.max(1))
    }
}

/// Serde helper: `Option<i64>` unix seconds → RFC 3339 string or null.
pub fn ser_opt_rfc3339<S: serde::Serializer>(v: &Option<i64>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Some(t) => s.serialize_some(&format_rfc3339(*t)),
        None => s.serialize_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JAN_22_0900: i64 = 1_769_072_400; // 2026-01-22T09:00:00Z

    #[test]
    fn parses_utc_offset_fraction_and_date_only() {
        assert_eq!(parse_rfc3339("2026-01-22T09:00:00Z"), Some(JAN_22_0900));
        assert_eq!(
            parse_rfc3339("2026-01-22T12:00:00+03:00"),
            Some(JAN_22_0900)
        );
        assert_eq!(
            parse_rfc3339("2026-01-22T09:00:00.123456+00:00"),
            Some(JAN_22_0900)
        );
        assert_eq!(parse_rfc3339("2027-01-01"), Some(1_798_761_600));
        assert_eq!(parse_rfc3339("garbage"), None);
        assert_eq!(parse_rfc3339("2026-13-01"), None);
    }

    #[test]
    fn formats_round_trip() {
        assert_eq!(format_rfc3339(JAN_22_0900), "2026-01-22T09:00:00Z");
        assert_eq!(
            parse_rfc3339(&format_rfc3339(JAN_22_0900)),
            Some(JAN_22_0900)
        );
    }

    #[test]
    fn rejects_impossible_dates_and_times() {
        for s in [
            "2026-02-31",
            "2026-02-29",
            "2026-01-22T24:00:00Z",
            "2026-01-22T09:60:00Z",
            "2026-01-22T09:00:61Z",
            "2026-01-22T-1:00:00Z",
            "+026-01-22",
            "2026-01-22T09:00:00+24:00",
            "2026-01-22T09:00:00+03:60",
            "2026-01-22T09:00:00+0300",
            "2026-01-22T09:00:00+03:00junk",
            "2026-01-22T09:00:00.Z",
        ] {
            assert_eq!(parse_rfc3339(s), None, "expected None for {s:?}");
        }
        assert!(parse_rfc3339("2024-02-29").is_some());
    }

    #[test]
    fn parses_negative_offset_and_space_separator() {
        assert_eq!(
            parse_rfc3339("2026-01-22T04:00:00-05:00"),
            Some(JAN_22_0900)
        );
        assert_eq!(parse_rfc3339("2026-01-22 09:00:00Z"), Some(JAN_22_0900));
    }

    #[test]
    fn round_trips_pre_1970() {
        assert_eq!(format_rfc3339(-86_400), "1969-12-31T00:00:00Z");
        assert_eq!(parse_rfc3339("1969-12-31T00:00:00Z"), Some(-86_400));
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn formats_time_until() {
        assert_eq!(format_until(100, 100), "now");
        assert_eq!(format_until(130, 100), "1m");
        assert_eq!(format_until(100 + 41 * 60, 100), "41m");
        assert_eq!(format_until(100 + 2 * 3600 + 14 * 60, 100), "2h14m");
        assert_eq!(format_until(100 + 3 * 86_400 + 4 * 3600, 100), "3d4h");
    }
}
