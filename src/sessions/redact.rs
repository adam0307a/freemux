//! Secret scrubbing for text freemux hands to a third-party model: tokens with a known prefix,
//! JWTs, Bearer tokens, labeled `.env` / `key=value` secrets, PEM private key blocks and
//! passwords inside connection URLs.

use std::ops::Range;

const MARKER: &str = "[REDACTED]";

/// Deterministically redact common API keys, JWTs, Bearer tokens, labeled secrets, private keys
/// and URL passwords before passing context to external models. Running it again on its own
/// output changes nothing.
pub fn redact_secrets(input: &str) -> String {
    let mut spans = Vec::new();
    find_tokens(input, &mut spans);
    find_jwts(input, &mut spans);
    find_bearer_tokens(input, &mut spans);
    find_labeled_secrets(input, &mut spans);
    find_private_keys(input, &mut spans);
    find_url_passwords(input, &mut spans);
    find_url_secrets(input, &mut spans);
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

// ----- JWTs, Bearer tokens & labeled (.env / key=value) secrets -------------

fn is_b64url(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

fn find_jwts(input: &str, spans: &mut Vec<Range<usize>>) {
    let bytes = input.as_bytes();
    for (start, _) in input.match_indices("eyJ") {
        if !starts_a_word(&bytes[..start]) {
            continue;
        }
        let header_len = bytes[start..].iter().take_while(|&&b| is_b64url(b)).count();
        let dot1 = start + header_len;
        if header_len < 10 || bytes.get(dot1) != Some(&b'.') {
            continue;
        }
        let payload_start = dot1 + 1;
        let payload_len = bytes[payload_start..]
            .iter()
            .take_while(|&&b| is_b64url(b))
            .count();
        let dot2 = payload_start + payload_len;
        if payload_len < 10 || bytes.get(dot2) != Some(&b'.') {
            continue;
        }
        let sig_start = dot2 + 1;
        let sig_body_len = bytes[sig_start..]
            .iter()
            .take_while(|&&b| is_b64url(b))
            .count();
        let mut sig_end = sig_start + sig_body_len;
        while bytes.get(sig_end) == Some(&b'=') {
            sig_end += 1;
        }
        if sig_body_len >= 16 {
            spans.push(start..sig_end);
        }
    }
}

fn line_has_auth_header_prefix(before: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or(before);
    line.to_ascii_lowercase().contains("authorization")
}

fn find_bearer_tokens(input: &str, spans: &mut Vec<Range<usize>>) {
    let bytes = input.as_bytes();
    let mut i = 0;
    while i + 6 < bytes.len() {
        let (scheme_len, min_len) = if i + 7 < bytes.len()
            && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer")
            && starts_a_word(&bytes[..i])
            && matches!(bytes[i + 6], b' ' | b'\t')
        {
            (6, 20)
        } else if bytes[i..i + 5].eq_ignore_ascii_case(b"basic")
            && starts_a_word(&bytes[..i])
            && matches!(bytes[i + 5], b' ' | b'\t')
            && line_has_auth_header_prefix(&input[..i])
        {
            (5, 12)
        } else {
            i += 1;
            continue;
        };

        let mut tok_start = i + scheme_len;
        while matches!(bytes.get(tok_start), Some(b' ' | b'\t')) {
            tok_start += 1;
        }
        let tok_len = bytes[tok_start..]
            .iter()
            .take_while(|&&b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=')
            })
            .count();
        let tok_end = tok_start + tok_len;
        if tok_len >= min_len {
            let tok = &input[tok_start..tok_end];
            if !is_placeholder(tok)
                && !tok.eq_ignore_ascii_case(MARKER)
                && !tok.starts_with('<')
                && !tok.starts_with('$')
            {
                spans.push(tok_start..tok_end);
            }
        }
        i = tok_end.max(i + scheme_len);
    }
}

fn find_url_secrets(input: &str, spans: &mut Vec<Range<usize>>) {
    const WEBHOOK_PREFIXES: &[&str] = &[
        "hooks.slack.com/services/",
        "discord.com/api/webhooks/",
        "discordapp.com/api/webhooks/",
        "hooks.zapier.com/hooks/catch/",
    ];

    for (idx, _) in input.match_indices("://") {
        if !input[..idx].to_ascii_lowercase().ends_with("https") {
            continue;
        }
        let rest = &input[idx + 3..];
        let Some(prefix) = WEBHOOK_PREFIXES.iter().find(|p| {
            rest.as_bytes()
                .get(..p.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(p.as_bytes()))
        }) else {
            continue;
        };
        let tail_start = idx + 3 + prefix.len();
        let tail_len = input[tail_start..]
            .find(|c: char| c.is_whitespace() || "\"'<>()[]{}\\?#,".contains(c))
            .unwrap_or(input.len() - tail_start);
        if tail_len >= 8 {
            let tail = &input[tail_start..tail_start + tail_len];
            if !is_placeholder(tail) && !tail.eq_ignore_ascii_case(MARKER) {
                spans.push(tail_start..tail_start + tail_len);
            }
        }
    }

    let bytes = input.as_bytes();
    for (idx, b) in bytes.iter().copied().enumerate() {
        if b != b'?' && b != b'&' {
            continue;
        }
        let token_start = bytes[..idx]
            .iter()
            .rposition(|&c| {
                c.is_ascii_whitespace()
                    || matches!(c, b'"' | b'\'' | b'<' | b'>' | b'(' | b'[' | b'{')
            })
            .map_or(0, |pos| pos + 1);
        let before = &input[token_start..idx];
        let in_url = before.contains("://") || (b == b'?' && before.starts_with('/'));
        if !in_url {
            continue;
        }
        let param_start = idx + 1;
        let Some(eq_rel) = input[param_start..]
            .find(|c: char| c == '=' || c.is_whitespace() || "&?#\"'<>()[]{}\\".contains(c))
        else {
            continue;
        };
        let eq_idx = param_start + eq_rel;
        if bytes.get(eq_idx) != Some(&b'=') || eq_idx == param_start {
            continue;
        }
        let param = input[param_start..eq_idx].to_ascii_lowercase();
        let min_len = match param.as_str() {
            "key" | "sig" | "signature" => 8,
            "token"
            | "access_token"
            | "auth_token"
            | "api_key"
            | "apikey"
            | "secret"
            | "client_secret"
            | "password"
            | "passwd"
            | "pwd"
            | "x-amz-signature"
            | "x-amz-security-token"
            | "x-amz-credential" => 6,
            _ => continue,
        };
        let val_start = eq_idx + 1;
        let val_len = input[val_start..]
            .find(|c: char| c.is_whitespace() || "&#\"'<>()[]{}\\".contains(c))
            .unwrap_or(input.len() - val_start);
        if val_len < min_len {
            continue;
        }
        let val = &input[val_start..val_start + val_len];
        if !is_non_secret_value(val) {
            spans.push(val_start..val_start + val_len);
        }
    }
}

fn is_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn is_sensitive_key(raw_key: &str) -> bool {
    const SUFFIX_KEYS: &[&str] = &[
        "password",
        "passwd",
        "passphrase",
        "pwd",
        "db_pass",
        "secret",
        "secret_key",
        "secret_access_key",
        "api_key",
        "apikey",
        "private_key",
        "signing_key",
        "encryption_key",
        "master_key",
        "access_token",
        "refresh_token",
        "auth_token",
        "bearer_token",
        "session_token",
        "api_token",
        "bot_token",
        "oauth_token",
        "aws_session_token",
        "aws_secret_access_key",
        "client_secret",
        "webhook_secret",
        "jwt_secret",
    ];

    let lower = raw_key.to_ascii_lowercase().replace('-', "_");
    let trimmed = lower.trim_start_matches('_');
    if trimmed.is_empty() || trimmed.ends_with("_url") {
        return false;
    }
    if trimmed.starts_with("aws_secret")
        || trimmed.ends_with("password")
        || trimmed.ends_with("_token")
    {
        return true;
    }
    if SUFFIX_KEYS
        .iter()
        .any(|s| trimmed == *s || trimmed.ends_with(&format!("_{s}")))
    {
        return true;
    }
    let is_all_caps = raw_key.bytes().any(|b| b.is_ascii_uppercase())
        && raw_key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    is_all_caps && trimmed == "token"
}

fn is_code_decl_keyword(word: &str) -> bool {
    matches!(
        word,
        "let"
            | "const"
            | "var"
            | "mut"
            | "pub"
            | "fn"
            | "struct"
            | "type"
            | "interface"
            | "def"
            | "val"
            | "final"
            | "static"
            | "private"
            | "public"
    )
}

fn is_non_secret_value(val: &str) -> bool {
    if val.len() < 6 || is_placeholder(val) || val.eq_ignore_ascii_case(MARKER) {
        return true;
    }
    if val.starts_with('<') || val.bytes().all(|b| matches!(b, b'*' | b'x' | b'X' | b'.')) {
        return true;
    }
    let lower = val.to_ascii_lowercase();
    if lower.starts_with("your_") || lower.starts_with("your-") || lower.starts_with("xxx") {
        return true;
    }
    matches!(
        lower.as_str(),
        "true"
            | "false"
            | "null"
            | "none"
            | "nil"
            | "undefined"
            | "redacted"
            | "changeme"
            | "change_me"
            | "change-me"
            | "placeholder"
            | "example"
            | "string"
            | "boolean"
            | "number"
            | "integer"
            | "object"
            | "option"
            | "secret"
            | "password"
            | "default"
            | "optional"
            | "required"
            | "dummy"
            | "sample"
    )
}

fn is_url_userinfo(before_key: &[u8]) -> bool {
    let line_start = before_key
        .iter()
        .rposition(|&b| matches!(b, b'\n' | b'\r' | b' ' | b'\t' | b'"' | b'\''))
        .map_or(0, |idx| idx + 1);
    before_key[line_start..].ends_with(b"://")
}

fn is_url_query_param(before_key: &[u8]) -> bool {
    let Some((&sep, prefix)) = before_key.split_last() else {
        return false;
    };
    if sep != b'?' && sep != b'&' {
        return false;
    }
    let token_start = prefix
        .iter()
        .rposition(|&c| {
            c.is_ascii_whitespace() || matches!(c, b'"' | b'\'' | b'<' | b'>' | b'(' | b'[' | b'{')
        })
        .map_or(0, |pos| pos + 1);
    let token_before = &prefix[token_start..];
    token_before.windows(3).any(|w| w == b"://")
        || (sep == b'?' && token_before.first() == Some(&b'/'))
}

fn find_labeled_secrets(input: &str, spans: &mut Vec<Range<usize>>) {
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let sep = bytes[i];
        if sep != b'=' && sep != b':' {
            i += 1;
            continue;
        }
        let prev = i.checked_sub(1).and_then(|idx| bytes.get(idx)).copied();
        let next = bytes.get(i + 1).copied();
        if sep == b'='
            && (matches!(prev, Some(b'=' | b'!' | b'<' | b'>' | b':'))
                || matches!(next, Some(b'=' | b'>')))
        {
            i += 1;
            continue;
        }
        if sep == b':'
            && (prev == Some(b':')
                || matches!(next, Some(b':' | b'='))
                || bytes[i + 1..].starts_with(b"//"))
        {
            i += 1;
            continue;
        }

        // Look left of the separator for the key identifier (optionally quoted in JSON/YAML).
        let mut left = i;
        while left > 0 && matches!(bytes[left - 1], b' ' | b'\t') {
            left -= 1;
        }
        let mut escaped_key_quote = false;
        let key_quote = if left > 0 && matches!(bytes[left - 1], b'"' | b'\'') {
            let q = bytes[left - 1];
            left -= 1;
            if q == b'"' && left > 0 && bytes[left - 1] == b'\\' {
                escaped_key_quote = true;
                left -= 1;
            }
            Some(q)
        } else {
            None
        };
        let key_end = left;
        while left > 0 && is_key_byte(bytes[left - 1]) {
            left -= 1;
        }
        let key_start = left;
        if key_start == key_end {
            i += 1;
            continue;
        }
        if let Some(q) = key_quote {
            if key_start == 0 || bytes[key_start - 1] != q {
                i += 1;
                continue;
            }
            left = key_start - 1;
            if escaped_key_quote && left > 0 && bytes[left - 1] == b'\\' {
                left -= 1;
            }
        } else if !starts_a_word(&bytes[..key_start])
            || (sep == b':' && is_url_userinfo(&bytes[..key_start]))
            || (sep == b'=' && is_url_query_param(&bytes[..key_start]))
        {
            i += 1;
            continue;
        }

        let raw_key = &input[key_start..key_end];
        if !is_sensitive_key(raw_key) {
            i += 1;
            continue;
        }

        // Check for a preceding code declaration keyword (`let`, `pub`, `const`, etc.).
        let mut decl_end = left;
        while decl_end > 0 && matches!(bytes[decl_end - 1], b' ' | b'\t') {
            decl_end -= 1;
        }
        let mut decl_start = decl_end;
        while decl_start > 0
            && (bytes[decl_start - 1].is_ascii_alphanumeric() || bytes[decl_start - 1] == b'_')
        {
            decl_start -= 1;
        }
        let is_code_decl = decl_start < decl_end
            && starts_a_word(&bytes[..decl_start])
            && is_code_decl_keyword(&input[decl_start..decl_end]);

        // Scan right of separator for quoted or unquoted value.
        let mut right = i + 1;
        while right < bytes.len() && matches!(bytes[right], b' ' | b'\t') {
            right += 1;
        }
        if right >= bytes.len() || matches!(bytes[right], b'\r' | b'\n') {
            i += 1;
            continue;
        }

        let escaped_json_quote = bytes[right..].starts_with(b"\\\"");
        if escaped_json_quote || matches!(bytes[right], b'"' | b'\'') {
            let (quote_byte, val_start) = if escaped_json_quote {
                (b'"', right + 2)
            } else {
                (bytes[right], right + 1)
            };
            let mut pos = val_start;
            let mut val_end = None;
            while pos < bytes.len() {
                let b = bytes[pos];
                if b == b'\r' || b == b'\n' {
                    break;
                }
                if escaped_json_quote {
                    if bytes[pos..].starts_with(b"\\\"") {
                        val_end = Some(pos);
                        pos += 2;
                        break;
                    }
                    if bytes[pos..].starts_with(b"\\n") || bytes[pos..].starts_with(b"\\r") {
                        break;
                    }
                } else if b == quote_byte {
                    val_end = Some(pos);
                    pos += 1;
                    break;
                } else if b == b'\\' && pos + 1 < bytes.len() {
                    if matches!(bytes[pos + 1], b'n' | b'r') {
                        break;
                    }
                    pos += 2;
                    continue;
                }
                pos += 1;
            }
            if let Some(end) = val_end {
                let val = &input[val_start..end];
                if !is_non_secret_value(val) {
                    spans.push(val_start..end);
                }
                i = pos;
                continue;
            }
            i += 1;
            continue;
        }

        if is_code_decl {
            i += 1;
            continue;
        }

        let val_start = right;
        let mut pos = val_start;
        while pos < bytes.len() {
            let b = bytes[pos];
            if matches!(
                b,
                b' ' | b'\t'
                    | b'\r'
                    | b'\n'
                    | b'#'
                    | b','
                    | b';'
                    | b')'
                    | b']'
                    | b'}'
                    | b'"'
                    | b'\''
            ) {
                break;
            }
            if b == b'\\'
                && bytes
                    .get(pos + 1)
                    .is_some_and(|&n| matches!(n, b'n' | b'r' | b't' | b'"' | b'\''))
            {
                break;
            }
            pos += 1;
        }
        let val = &input[val_start..pos];
        let looks_like_code_or_url = val.starts_with(['&', '*', '!', '.'])
            || val.contains("://")
            || val.contains("->")
            || val.contains("::")
            || val.contains(['(', ')', '{', '}', '[', ']', '<', '>'])
            || (sep == b':'
                && val.contains('.')
                && val.len() < 32
                && val
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.')));
        if !looks_like_code_or_url && !is_non_secret_value(val) {
            spans.push(val_start..pos);
        }
        i = pos.max(i + 1);
    }
}

/// Returns `true` when `raw` looks like a secret-bearing file path (`.env`, private keys,
/// SSH/AWS credentials, token/secret config files) that MCP callers should not attach blindly.
pub fn is_sensitive_file_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    // Strip Windows Alternate Data Streams (`file.ext::$DATA`) without stripping drive `C:`.
    let colon_search_start = if trimmed.len() >= 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        2
    } else {
        0
    };
    let clean_raw = match trimmed[colon_search_start..].find(':') {
        Some(rel_idx) => &trimmed[..colon_search_start + rel_idx],
        None => trimmed,
    };

    let segments: Vec<&str> = clean_raw
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    let Some(last) = segments.last() else {
        return false;
    };
    let file = last.to_ascii_lowercase();
    let parents = &segments[..segments.len().saturating_sub(1)];

    if matches!(
        file.as_str(),
        ".ssh" | ".aws" | ".gnupg" | ".kube" | ".docker" | ".claude"
    ) {
        return true;
    }

    if file == ".env" || file.starts_with(".env.") {
        let is_safe_template = matches!(
            file.as_str(),
            ".env.example" | ".env.sample" | ".env.template" | ".env.dist" | ".env.schema"
        ) || [".example", ".sample", ".template"]
            .iter()
            .any(|suf| file.ends_with(suf));
        return !is_safe_template;
    }

    if [
        ".pem",
        ".key",
        ".p12",
        ".pfx",
        ".jks",
        ".keystore",
        ".kdbx",
        ".ppk",
    ]
    .iter()
    .any(|ext| file.ends_with(ext))
    {
        return true;
    }

    let ssh_key_name = matches!(
        file.as_str(),
        "id_rsa" | "id_ed25519" | "id_ecdsa" | "id_dsa"
    ) || (!file.ends_with(".pub")
        && ["id_rsa.", "id_ed25519.", "id_ecdsa.", "id_dsa."]
            .iter()
            .any(|prefix| file.starts_with(prefix)));
    if ssh_key_name {
        return true;
    }

    if parents.iter().any(|p| p.eq_ignore_ascii_case(".ssh"))
        && !file.ends_with(".pub")
        && !matches!(file.as_str(), "config" | "known_hosts" | "authorized_keys")
    {
        return true;
    }

    if parents.iter().any(|p| p.eq_ignore_ascii_case(".gnupg")) {
        return true;
    }

    if parents.iter().any(|p| p.eq_ignore_ascii_case(".aws"))
        && matches!(file.as_str(), "credentials" | "config")
    {
        return true;
    }

    if parents.iter().any(|p| p.eq_ignore_ascii_case(".kube")) && file == "config" {
        return true;
    }

    if parents.iter().any(|p| p.eq_ignore_ascii_case(".docker")) && file == "config.json" {
        return true;
    }

    if parents.iter().any(|p| p.eq_ignore_ascii_case("gh")) && file == "hosts.yml" {
        return true;
    }

    if parents.iter().any(|p| p.eq_ignore_ascii_case(".git")) && file == "config" {
        return true;
    }

    if file == "gcloud"
        && parents
            .iter()
            .any(|p| p.eq_ignore_ascii_case(".config") || p.eq_ignore_ascii_case("roaming"))
    {
        return true;
    }

    if file == "application_default_credentials.json"
        || (parents.iter().any(|p| p.eq_ignore_ascii_case("gcloud"))
            && matches!(
                file.as_str(),
                "credentials.db"
                    | "access_tokens.db"
                    | "application_default_credentials.json"
                    | "legacy_credentials"
            ))
    {
        return true;
    }

    if matches!(
        file.as_str(),
        ".npmrc"
            | ".pypirc"
            | ".netrc"
            | "_netrc"
            | ".git-credentials"
            | ".htpasswd"
            | ".credentials.json"
            | "credentials.json"
            | "auth.json"
            | "secrets.json"
            | "secrets.yaml"
            | "secrets.yml"
            | "secrets.toml"
            | "secrets.env"
            | "kubeconfig"
            | "master.key"
            | "credentials.yml.enc"
            | ".envrc"
            | ".dev.vars"
            | ".claude.json"
            | ".pgpass"
            | ".my.cnf"
            | "terraform.tfstate"
            | "terraform.tfstate.backup"
            | "providers.json"
            | "vault-token"
            | ".vault-token"
    ) {
        return true;
    }

    let is_data_ext = [
        ".json",
        ".yaml",
        ".yml",
        ".toml",
        ".ini",
        ".env",
        ".conf",
        ".cfg",
        ".properties",
        ".txt",
        ".xml",
    ]
    .iter()
    .any(|ext| file.ends_with(ext));
    let has_secret_hint = file.contains("credential")
        || file.contains("secret")
        || file.contains("service-account")
        || file.contains("service_account");
    let is_example = file.contains("example")
        || file.contains("sample")
        || file.contains("template")
        || file.contains("schema");
    is_data_ext && has_secret_hint && !is_example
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

    /// Table-driven backstop: every rule must redact a minimal sample of its own
    /// prefix. A rule added (or changed) without its own named test is still
    /// covered here, and a rule that stops matching its own shape fails loudly.
    /// The sample is built at run time so no token-looking literal lives in the
    /// source.
    #[test]
    fn every_token_rule_redacts_its_prefix() {
        for rule in TOKEN_RULES {
            let filler = "A".repeat(rule.min.max(1));
            let sample = format!("x {}{} y", rule.prefix, filler);
            assert_eq!(
                redact_secrets(&sample),
                "x [REDACTED] y",
                "rule for prefix {}",
                rule.prefix
            );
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
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkFsaWNlIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        let aws_secret = concat!("wJalrXUtnFEMI/", "K7MDENG/bPxRfiCYEXAMPLEKEY");
        let once = redact_secrets(&format!(
            "postgres://a:pw@h sk-ant-abcdefghijklmnop123\n{jwt}\nDB_PASSWORD=hunter2\nAWS_SECRET_ACCESS_KEY={aws_secret}\nAuthorization: Bearer super_secret_bearer_token_value\n-----BEGIN PRIVATE KEY-----\n{body}\n"
        ));
        assert_eq!(
            once,
            "postgres://a:[REDACTED]@h [REDACTED]\n[REDACTED]\nDB_PASSWORD=[REDACTED]\nAWS_SECRET_ACCESS_KEY=[REDACTED]\nAuthorization: Bearer [REDACTED]\n[REDACTED]\n"
        );
        assert_eq!(redact_secrets(&once), once);
    }

    #[test]
    fn redacts_jwts_and_preserves_trailing_punctuation() {
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        assert_eq!(
            redact_secrets(&format!("Got token {jwt}.")),
            "Got token [REDACTED]."
        );
        assert_eq!(
            redact_secrets(&format!(r#"{{"id_token":"{jwt}"}}"#)),
            r#"{"id_token":"[REDACTED]"}"#
        );
        // Two-segment or short non-JWT strings are left alone.
        let non_jwt = "eyJfoo.bar_baz_qux";
        assert_eq!(redact_secrets(non_jwt), non_jwt);
    }

    #[test]
    fn redacts_bearer_tokens_and_labeled_env_or_aws_secrets() {
        let aws_secret = concat!("wJalrXUtnFEMI/", "K7MDENG/bPxRfiCYEXAMPLEKEY");
        assert_eq!(
            redact_secrets("Authorization: Bearer 1234567890abcdefghij"),
            "Authorization: Bearer [REDACTED]"
        );
        assert_eq!(
            redact_secrets(&format!("AWS_SECRET_ACCESS_KEY={aws_secret}")),
            "AWS_SECRET_ACCESS_KEY=[REDACTED]"
        );
        assert_eq!(
            redact_secrets(&format!("aws_secret_access_key = {aws_secret}\n")),
            "aws_secret_access_key = [REDACTED]\n"
        );
        assert_eq!(
            redact_secrets(
                "DB_PASSWORD=hunter2\nAPI_KEY=\"prod_9f8e7d6c5b4a\"\nMY_TOKEN='tok_9876543210'\n"
            ),
            "DB_PASSWORD=[REDACTED]\nAPI_KEY=\"[REDACTED]\"\nMY_TOKEN='[REDACTED]'\n"
        );
        assert_eq!(
            redact_secrets(r#"{"client_secret":"s3cr3t-value-123","password":"myS3cretPass"}"#),
            r#"{"client_secret":"[REDACTED]","password":"[REDACTED]"}"#
        );
        assert_eq!(
            redact_secrets(r#"\"api_key\":\"secret_json_escaped_99\""#),
            r#"\"api_key\":\"[REDACTED]\""#
        );
    }

    #[test]
    fn redacts_basic_auth_yaml_lowercase_pwd_and_url_secrets() {
        assert_eq!(
            redact_secrets("Authorization: Basic dXNlcjpwYXNz"),
            "Authorization: Basic [REDACTED]"
        );
        assert_eq!(
            redact_secrets("Basic configuration_guide"),
            "Basic configuration_guide"
        );
        assert_eq!(
            redact_secrets(
                "PGPASSWORD=supersecret\nMYSQL_PWD=dbpass123\ngithub_token: ghtok_12345678\npassword: mysecretpass"
            ),
            "PGPASSWORD=[REDACTED]\nMYSQL_PWD=[REDACTED]\ngithub_token: [REDACTED]\npassword: [REDACTED]"
        );

        let query_in = "https://api.example.com/v1/items?api_key=abc123456789&page=2 https://s3.example.com/obj?X-Amz-Signature=deadbeef12345678&ok=1 https://example.com/?key=id";
        let query_out = redact_secrets(query_in);
        assert_eq!(
            query_out,
            "https://api.example.com/v1/items?api_key=[REDACTED]&page=2 https://s3.example.com/obj?X-Amz-Signature=[REDACTED]&ok=1 https://example.com/?key=id"
        );
        assert_eq!(redact_secrets(&query_out), query_out);

        let webhook_in = "WEBHOOK_URL=https://hooks.slack.com/services/T00000/B00000/XXXXXXXXXXXX https://discord.com/api/webhooks/123456789/abcdef123456789";
        let webhook_out = redact_secrets(webhook_in);
        assert_eq!(
            webhook_out,
            "WEBHOOK_URL=https://hooks.slack.com/services/[REDACTED] https://discord.com/api/webhooks/[REDACTED]"
        );
        assert_eq!(redact_secrets(&webhook_out), webhook_out);
    }

    #[test]
    fn labeled_redaction_skips_code_declarations_types_and_placeholders() {
        for text in [
            "let password = user_input;",
            "pub password: String,",
            "api_key: Option<String>,",
            "password = ${DB_PASS}",
            "password = $DB_PASS",
            "password = \"changeme\"",
            "password = \"\"",
            "password = 1234",
            "secret = true",
            "Authorization: Bearer ${TOKEN_VAR}",
            "password: user.password",
        ] {
            assert_eq!(redact_secrets(text), text, "{text}");
        }
    }

    #[test]
    fn detects_sensitive_file_paths_and_allows_safe_templates_and_source() {
        for sensitive in [
            ".env",
            ".env/.",
            r"C:\proj\.env::$DATA",
            "config/.env.local",
            r"C:\repo\.env.production",
            "server.pem",
            r"certs\priv.key",
            "keystore.p12",
            "~/.ssh",
            "~/.ssh/id_ed25519",
            "~/.ssh/id_ed25519/.",
            "C:\\Users\\dev\\.ssh\\id_rsa",
            "~/.ssh/deploy_key",
            "~/.aws",
            "~/.aws/credentials",
            "~/.aws/config",
            "~/.kube/config",
            "~/.docker/config.json",
            "~/.config/gh/hosts.yml",
            "~/.claude.json",
            "~/.cline/data/settings/providers.json",
            "~/.gnupg/secring.gpg",
            "~/.pgpass",
            ".git/config",
            "terraform.tfstate",
            ".envrc",
            ".dev.vars",
            ".npmrc",
            "~/.local/share/opencode/auth.json",
            "~/.config/gcloud",
            "~/.config/gcloud/application_default_credentials.json",
            "~/.config/gcloud/credentials.db",
            "gcp-service-account.json",
            "prod-secrets.yaml",
            "app_credentials.toml",
        ] {
            assert!(
                is_sensitive_file_path(sensitive),
                "expected sensitive path: {sensitive}"
            );
        }

        for safe in [
            "",
            ".env.example",
            ".env.sample",
            "config/.env.template",
            ".env.prod.template",
            "~/.ssh/id_ed25519.pub",
            "~/.ssh/config",
            "~/.ssh/known_hosts",
            "secrets.example.json",
            "credentials.sample.yaml",
            "src/credentials.rs",
            "src/gcloud/client.rs",
            "tests/secrets_test.py",
            "docs/auth.md",
        ] {
            assert!(!is_sensitive_file_path(safe), "expected safe path: {safe}");
        }
    }

    #[test]
    fn url_secret_scan_handles_multibyte_utf8_at_webhook_boundaries() {
        for safe in [
            "https://aaaaaaaaaaaaaaaaaaaaaaaaaş_test",
            "https://aaaaaaaaaaaaaaaaaaaaaaaaaaaı_test",
            "https://aaaaaaaaaaaaaaaaaaaaaaaaaaaağ_test",
            "https://example.com/path/üçüncü/🔐",
        ] {
            assert_eq!(redact_secrets(safe), safe);
        }

        assert_eq!(
            redact_secrets("https://discordapp.com/api/webhooks/123456789/supersecrettoken"),
            "https://discordapp.com/api/webhooks/[REDACTED]"
        );
    }
}
