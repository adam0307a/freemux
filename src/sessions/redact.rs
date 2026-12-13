//! Secret scrubbing for text freemux hands to a third-party model: tokens with a known prefix,
//! PEM private key blocks and passwords inside connection URLs.

use std::ops::Range;

const MARKER: &str = "[REDACTED]";

/// Deterministically redact common API keys, private keys and URL passwords before passing
/// context to external models. Running it again on its own output changes nothing.
pub fn redact_secrets(input: &str) -> String {
    let mut spans = Vec::new();
    find_tokens(input, &mut spans);
    find_private_keys(input, &mut spans);
    find_url_passwords(input, &mut spans);
    spans.sort_unstable_by_key(|span: &Range<usize>| span.start);

    let mut out = String::with_capacity(input.len());
    let mut done = 0;
    for span in spans {
        // A span that overlaps the previous one is already covered by its marker.
        if span.start >= done {
            out.push_str(&input[done..span.start]);
            out.push_str(MARKER);
        }
        done = done.max(span.end);
    }
    out.push_str(&input[done..]);
    out
}

// ----- tokens with a known prefix -------------------------------------------

/// A secret recognised by how it starts. `min` and `max` count the characters after the
/// prefix, all of which satisfy `part`.
struct TokenRule {
    prefix: &'static str,
    min: usize,
    max: usize,
    part: fn(u8) -> bool,
}

fn dashed(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn alnum(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

fn upper_alnum(b: u8) -> bool {
    b.is_ascii_uppercase() || b.is_ascii_digit()
}

/// The minimum avoids redacting tiny false-positives like `sk-1`.
const fn loose(prefix: &'static str) -> TokenRule {
    TokenRule {
        prefix,
        min: 12,
        max: usize::MAX,
        part: dashed,
    }
}

/// For prefixes that also start ordinary identifiers (`npm_config_cache`, `hf_hub_download`):
/// only a long run without `_` or `-` counts.
const fn solid(prefix: &'static str, min: usize) -> TokenRule {
    TokenRule {
        prefix,
        min,
        max: usize::MAX,
        part: alnum,
    }
}

const fn aws_key_id(prefix: &'static str) -> TokenRule {
    TokenRule {
        prefix,
        min: 16,
        max: 16,
        part: upper_alnum,
    }
}

const TOKEN_RULES: [TokenRule; 20] = [
    // `sk-` also covers `sk-ant-`, `sk-proj-` and `sk-or-v1-`.
    loose("sk-"),
    loose("gho_"),
    loose("ghp_"),
    loose("ghs_"),
    loose("ghu_"),
    loose("ghr_"),
    loose("github_pat_"),
    loose("AIza"),
    loose("xoxb-"),
    loose("xoxp-"),
    TokenRule {
        prefix: "glpat-",
        min: 20,
        max: usize::MAX,
        part: dashed,
    },
    solid("sk_live_", 16),
    solid("sk_test_", 16),
    solid("rk_live_", 16),
    solid("rk_test_", 16),
    solid("whsec_", 16),
    solid("npm_", 30),
    solid("hf_", 30),
    aws_key_id("AKIA"),
    aws_key_id("ASIA"),
];

fn find_tokens(input: &str, spans: &mut Vec<Range<usize>>) {
    let bytes = input.as_bytes();
    for rule in &TOKEN_RULES {
        for (start, _) in input.match_indices(rule.prefix) {
            if !starts_a_word(&bytes[..start]) {
                continue;
            }
            let body = start + rule.prefix.len();
            let len = bytes[body..]
                .iter()
                .take_while(|&&b| (rule.part)(b))
                .count();
            let end = body + len;
            // A fixed-length id followed by more letters is some other word.
            let runs_on =
                rule.max != usize::MAX && bytes.get(end).is_some_and(u8::is_ascii_alphanumeric);
            if (rule.min..=rule.max).contains(&len) && !runs_on {
                spans.push(start..end);
            }
        }
    }
}

/// Whether a token may begin after `before`, i.e. it is not the tail of a longer word
/// (`task-runner` holds `sk-`). Logs are full of escapes written out as text, so the letter or
/// digit that ends `\n`, `%3D`, `=` or a colour code does not count as part of a word.
fn starts_a_word(before: &[u8]) -> bool {
    let hex = |digits: &[u8]| digits.iter().all(u8::is_ascii_hexdigit);
    match before {
        [] | [.., b'\\', b'n' | b'r' | b't'] => true,
        [.., b'%', a, b] if hex(&[*a, *b]) => true,
        [.., b'\\', b'u', a, b, c, d] if hex(&[*a, *b, *c, *d]) => true,
        [head @ .., b'm'] if ends_colour_code(head) => true,
        [.., last] => !(last.is_ascii_alphanumeric() || *last == b'_'),
    }
}

/// `ESC[0;32` ahead of the closing `m`, with ESC raw or written as `\u001b` / `\x1b`.
fn ends_colour_code(before: &[u8]) -> bool {
    let digits = before
        .iter()
        .rev()
        .take_while(|&&b| b.is_ascii_digit() || b == b';')
        .count();
    match &before[..before.len() - digits] {
        [head @ .., b'['] => {
            head.ends_with(b"\x1b") || head.ends_with(b"\\u001b") || head.ends_with(b"\\x1b")
        }
        _ => false,
    }
}

// ----- PEM private keys -----------------------------------------------------

const PEM_BEGIN: &str = "-----BEGIN ";
/// Shortest unbroken base64 run taken as key material rather than prose or code.
const KEY_RUN: usize = 24;

fn find_private_keys(input: &str, spans: &mut Vec<Range<usize>>) {
    for (start, _) in input.match_indices(PEM_BEGIN) {
        let rest = &input[start + PEM_BEGIN.len()..];
        let Some(label_len) = rest.find("-----") else {
            continue;
        };
        let label = &rest[..label_len];
        let private = label.ends_with("PRIVATE KEY") || label.ends_with("PRIVATE KEY BLOCK");
        if !private || label.len() > 40 {
            continue;
        }
        let body = start + PEM_BEGIN.len() + label_len + "-----".len();
        let after = &input[body..];
        let block = &after[..after.find(PEM_BEGIN).unwrap_or(after.len())];
        let end_line = format!("-----END {label}-----");
        // With an END line everything up to it goes, however the lines are decorated.
        let len = match block.find(&end_line) {
            Some(at) => has_key_run(&block[..at]).then_some(at + end_line.len()),
            None => cut_off_key_len(block),
        };
        if let Some(len) = len {
            spans.push(start..body + len);
        }
    }
}

fn is_base64(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')
}

fn has_key_run(text: &str) -> bool {
    text.as_bytes()
        .split(|&b| !is_base64(b))
        .any(|run| run.len() >= KEY_RUN)
}

/// Length of the key material in a block that lost its END line: the long base64 lines and
/// the short one that may follow them. `None` when no long line comes first.
fn cut_off_key_len(block: &str) -> Option<usize> {
    let bytes = block.as_bytes();
    let mut at = 0;
    let mut end = None;
    loop {
        at += gap_len(&bytes[at..]);
        let run = bytes[at..].iter().take_while(|&&b| is_base64(b)).count();
        at += run;
        if run < KEY_RUN {
            // The last line of a key, or what a cut left of it, is short.
            return if end.is_some() && run > 0 {
                Some(at)
            } else {
                end
            };
        }
        end = Some(at);
    }
}

/// Length of what may stand between two lines of a key: blanks, line breaks written out as
/// `\n`, the line numbers a file reader puts in front and PEM header lines.
fn gap_len(text: &[u8]) -> usize {
    const HEADERS: [&[u8]; 4] = [b"Proc-Type:", b"DEK-Info:", b"Version:", b"Comment:"];
    let mut at = 0;
    let mut new_line = false;
    loop {
        let rest = &text[at..];
        match rest {
            [b'\n', ..] => (at, new_line) = (at + 1, true),
            [b'\\', b'n', ..] => (at, new_line) = (at + 2, true),
            [b'\\', b'r' | b't', ..] => at += 2,
            // `\\n`: JSON inside JSON.
            [b' ' | b'\t' | b'\r', ..] | [b'\\', b'\\', ..] => at += 1,
            _ if HEADERS.iter().any(|h| rest.starts_with(h)) => {
                at += (0..rest.len())
                    .find(|&i| rest[i] == b'\n' || rest[i..].starts_with(b"\\n"))
                    .unwrap_or(rest.len());
            }
            _ if new_line => match gutter_len(rest) {
                Some(len) => at += len,
                None => return at,
            },
            _ => return at,
        }
    }
}

/// `12<tab>` or `12→` at the start of a line.
fn gutter_len(text: &[u8]) -> Option<usize> {
    let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    ["\t", "\\t", "→"]
        .iter()
        .find(|mark| text[digits..].starts_with(mark.as_bytes()))
        .map(|mark| digits + mark.len())
}

// ----- passwords in connection URLs -----------------------------------------

/// `scheme://user:password@host`: only the password is replaced.
fn find_url_passwords(input: &str, spans: &mut Vec<Range<usize>>) {
    for (at, sep) in input.match_indices("://") {
        let scheme_end = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-');
        if !input[..at].ends_with(scheme_end) {
            continue;
        }
        let start = at + sep.len();
        let rest = &input[start..];
        // Quotes and backslashes end it too, so that JSON around a URL is never swallowed.
        let len = rest
            .find(|c: char| c.is_whitespace() || "/?#\"'`<>\\".contains(c))
            .unwrap_or(rest.len());
        let Some((userinfo, _host)) = rest[..len].rsplit_once('@') else {
            continue;
        };
        let Some((user, password)) = userinfo.split_once(':') else {
            continue;
        };
        if password.is_empty() || is_placeholder(password) {
            continue;
        }
        let from = start + user.len() + 1;
        spans.push(from..from + password.len());
    }
}

/// Stand-ins found in code and docs: `${VAR}`, `$VAR`, `{password}`, `%s` and `****`.
fn is_placeholder(password: &str) -> bool {
    let name = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
    };
    let braced = password
        .strip_prefix("${")
        .or_else(|| password.strip_prefix('{'))
        .and_then(|s| s.strip_suffix('}'))
        .is_some_and(name);
    let variable = password.strip_prefix('$').is_some_and(|s| {
        s.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
            && s.bytes().all(|b| upper_alnum(b) || b == b'_')
    });
    braced || variable || password == "%s" || password.bytes().all(|b| b == b'*')
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fake secrets are put together with `concat!` so that no scanner takes this file for a leak.

    #[test]
    fn redacts_stripe_keys() {
        for key in [
            concat!("sk_", "live_", "51AbCdEfGhIjKlMnOpQrStUvWx"),
            concat!("sk_", "test_", "51AbCdEfGhIjKlMnOpQrStUvWx"),
            concat!("rk_", "live_", "51AbCdEfGhIjKlMnOpQrStUvWx"),
            concat!("rk_", "test_", "51AbCdEfGhIjKlMnOpQrStUvWx"),
            concat!("wh", "sec_", "51AbCdEfGhIjKlMnOpQrStUvWx"),
        ] {
            let text = format!("STRIPE_KEY={key} # billing");
            assert_eq!(
                redact_secrets(&text),
                "STRIPE_KEY=[REDACTED] # billing",
                "{key}"
            );
        }
    }

    #[test]
    fn redacts_aws_access_key_ids() {
        for key in ["AKIAIOSFODNN7EXAMPLE", concat!("AS", "IAIOSFODNN7EXAMPLE")] {
            let text = format!("aws_access_key_id = {key}\n");
            assert_eq!(
                redact_secrets(&text),
                "aws_access_key_id = [REDACTED]\n",
                "{key}"
            );
        }
    }

    #[test]
    fn redacts_gitlab_tokens() {
        let key = concat!("gl", "pat-", "aB3_dE6-gH9jK2mN5pQ8");
        assert_eq!(
            redact_secrets(&format!("token: {key}")),
            "token: [REDACTED]"
        );
    }

    #[test]
    fn redacts_npm_tokens() {
        let key = concat!("np", "m_", "aB3dE6gH9jK2mN5pQ8sT1vW4yZ7aB3dE6gH9");
        let text = format!("//registry.npmjs.org/:_authToken={key}");
        assert_eq!(
            redact_secrets(&text),
            "//registry.npmjs.org/:_authToken=[REDACTED]"
        );
    }

    #[test]
    fn redacts_hugging_face_tokens() {
        let key = concat!("h", "f_", "aBcDeFgHiJkLmNoPqRsTuVwXyZaBcDeFgH");
        assert_eq!(
            redact_secrets(&format!("HF_TOKEN=\"{key}\"")),
            "HF_TOKEN=\"[REDACTED]\""
        );
    }

    #[test]
    fn redacts_the_other_github_and_slack_token_kinds() {
        for prefix in ["ghs_", "ghu_", "ghr_", "xoxp-"] {
            let text = format!("t={prefix}0123456789abcdefghij");
            assert_eq!(redact_secrets(&text), "t=[REDACTED]", "{prefix}");
        }
    }

    #[test]
    fn redacts_pem_private_key_blocks() {
        let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj";
        for label in [
            "PRIVATE KEY",
            "RSA PRIVATE KEY",
            "EC PRIVATE KEY",
            "OPENSSH PRIVATE KEY",
            "ENCRYPTED PRIVATE KEY",
            "PGP PRIVATE KEY BLOCK",
        ] {
            let text = format!(
                "key:\n-----BEGIN {label}-----\n{body}\n{body}\nq83vEw==\n-----END {label}-----\nthanks"
            );
            assert_eq!(redact_secrets(&text), "key:\n[REDACTED]\nthanks", "{label}");
        }
    }

    #[test]
    fn redacts_a_private_key_written_inside_a_json_string() {
        let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj";
        let text = format!(
            r#"{{"content":"-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n"}}"#
        );
        assert_eq!(redact_secrets(&text), r#"{"content":"[REDACTED]\n"}"#);
    }

    #[test]
    fn redacts_a_private_key_that_was_cut_off_before_its_end_line() {
        let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj";
        let header = "-----BEGIN RSA PRIVATE KEY-----";
        assert_eq!(
            redact_secrets(&format!("{header}\n{body}\n{body}\nMzEfYyjiWA4R4…")),
            "[REDACTED]…"
        );
        // As a JSON string, and as a file read back with line numbers in front.
        assert_eq!(
            redact_secrets(&format!(r#""{header}\n{body}\nMzEf…""#)),
            r#""[REDACTED]…""#
        );
        for gutter in ["\t", "→"] {
            let text =
                format!("     1{gutter}{header}\n     2{gutter}{body}\n     3{gutter}{body}…");
            assert_eq!(
                redact_secrets(&text),
                format!("     1{gutter}[REDACTED]…"),
                "{gutter}"
            );
        }
        // Encrypted keys carry header lines before the body.
        let text = format!(
            "{header}\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,3F17F5316BAC21\n\n{body}…"
        );
        assert_eq!(redact_secrets(&text), "[REDACTED]…");
    }

    #[test]
    fn redacts_passwords_in_connection_urls() {
        for (text, expected) in [
            (
                "DATABASE_URL=postgres://admin:S3cr3t!pw@db.internal:5432/app",
                "DATABASE_URL=postgres://admin:[REDACTED]@db.internal:5432/app",
            ),
            (
                "redis://:hunter2@localhost:6379/0",
                "redis://:[REDACTED]@localhost:6379/0",
            ),
            (
                r#"{"url":"mongodb+srv://app:p%40ss@cluster0.example.net/db"}"#,
                r#"{"url":"mongodb+srv://app:[REDACTED]@cluster0.example.net/db"}"#,
            ),
            ("amqp://svc:p@ss@mq:5672", "amqp://svc:[REDACTED]@mq:5672"),
            (
                "git clone https://x-access-token:abc123def456@github.com/o/r.git",
                "git clone https://x-access-token:[REDACTED]@github.com/o/r.git",
            ),
        ] {
            assert_eq!(redact_secrets(text), expected);
        }
    }

    #[test]
    fn finds_a_real_key_that_follows_a_short_lookalike() {
        let text = "sk-1 is a label, the key is sk-abcdefghijklmnop";
        assert_eq!(
            redact_secrets(text),
            "sk-1 is a label, the key is [REDACTED]"
        );
    }

    #[test]
    fn redacts_keys_that_follow_an_escape_written_as_text() {
        for before in [r"\n", r"\t", r"=", "%3D", "\x1b[32m", r"\u001b[0;32m"] {
            let text = format!("{before}sk-ant-abcdefghijklmnop123");
            assert_eq!(
                redact_secrets(&text),
                format!("{before}[REDACTED]"),
                "{before:?}"
            );
        }
    }

    #[test]
    fn leaves_ordinary_code_and_prose_alone() {
        for text in [
            "Run the task-runner-configuration and the risk-assessment-report steps.",
            "fn flask_test_client_factory_builds_apps() {}",
            "let ask_live_updates_from_server = sk_test_mode_is_enabled();",
            "npm_config_registry=1 npm_package_version npm_lifecycle_event",
            "from huggingface_hub import hf_hub_download, hf_transformers_is_available",
            "The publishable key pk_live_51AbCdEfGhIjKlMnOpQrStUvWx is public.",
            "AKIA is the prefix; AKIAIOSFODNN7 is short, AKIAIOSFODNN7EXAMPLEEXTRA is long.",
            "Set GITLAB_TOKEN to glpat-xxxx before running.",
            "sk-1 sk-abc ghp_short hf_ npm_ sk_live_",
        ] {
            assert_eq!(redact_secrets(text), text);
        }
    }

    #[test]
    fn leaves_urls_without_a_password_alone() {
        for text in [
            "https://github.com/adam0307a/freemux/blob/main/README.md",
            "http://localhost:3000/@vite/client",
            "https://unpkg.com/react@19.0.0/index.js",
            "ssh://git@github.com/o/r.git and git@github.com:o/r.git",
            "https://example.com:8443?notify=me@example.com",
            r#"{"url":"http://localhost:8080","email":"a@example.com"}"#,
            "See http://example.com: then mail admin@example.com",
            "postgres://user:${DB_PASSWORD}@db/app and postgres://user:$PGPASSWORD@db/app",
            r#"format!("postgres://{user}:{password}@{host}")"#,
            "postgres://user:<password>@db/app and postgres://user:****@db/app",
        ] {
            assert_eq!(redact_secrets(text), text);
        }
    }

    #[test]
    fn leaves_public_pem_blocks_and_mentions_of_a_header_alone() {
        let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj";
        for text in [
            format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----"),
            format!("-----BEGIN PUBLIC KEY-----\n{body}\n-----END PUBLIC KEY-----"),
            "if line == \"-----BEGIN PRIVATE KEY-----\" { parse_private_key_block(line) }"
                .to_string(),
            "Keys start with -----BEGIN PRIVATE KEY----- and stop at -----END PRIVATE KEY-----."
                .to_string(),
            "format!(\"-----BEGIN PRIVATE KEY-----\\n{body}\\n-----END PRIVATE KEY-----\")"
                .to_string(),
        ] {
            assert_eq!(redact_secrets(&text), text);
        }
    }

    #[test]
    fn redacting_twice_changes_nothing() {
        let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj";
        let once = redact_secrets(&format!(
            "postgres://a:pw@h sk-ant-abcdefghijklmnop123\n-----BEGIN PRIVATE KEY-----\n{body}\n"
        ));
        assert_eq!(once, "postgres://a:[REDACTED]@h [REDACTED]\n[REDACTED]\n");
        assert_eq!(redact_secrets(&once), once);
    }
}
