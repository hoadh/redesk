//! Log redaction policy.
//!
//! Three layers, cheapest first:
//! 1. Types: `redesk_secrets::Secret` prints `[REDACTED]` in `Debug`/`Display`.
//! 2. Field names: any tracing field whose name contains a deny-listed word is replaced.
//! 3. Free text: `key=value` / `key: value` pairs whose key contains a deny-listed word have
//!    the value replaced, in every field value (including `message`) and in panic payloads.
//!
//! Limits: layer 3 is heuristic. A secret embedded in prose without a sensitive key
//! (`"login failed for hunter2"`) is not detected; nothing but not logging it helps.

use std::borrow::Cow;
use std::fmt;

use tracing_subscriber::field::MakeExt;
use tracing_subscriber::fmt::format::{FormatFields, Writer, debug_fn};

pub const REDACTED: &str = "[REDACTED]";

/// Lowercase substrings that mark a field/key as sensitive.
const DENY_LIST: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "cookie",
    "answer",
    "clipboard",
    "credential",
    "authorization",
    "api_key",
    "apikey",
    "private_key",
    "pwd",
    "otp",
];

/// Case-insensitive deny-list match on a field or key name.
pub fn is_sensitive_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    DENY_LIST.iter().any(|w| lower.contains(w))
}

/// Wrapper for values that must never reach a log: formats as `[REDACTED]`.
pub struct Redacted<T>(pub T);

impl<T> fmt::Debug for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl<T> fmt::Display for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// Convenience: `info!(token = ?redact(&tok))`.
pub fn redact<T>(value: T) -> Redacted<T> {
    Redacted(value)
}

fn is_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

/// End of the value starting at `start`. Handles, in order:
/// * a quoted string with `\` escapes (`"a \" b"`),
/// * a quoted string whose quotes are themselves escaped, as produced by `{:?}` of a `String`
///   that contains `key="a b"` (`\"a b\"`, `\\\"a b\\\"` for double Debug): the closing quote is
///   the same backslash run plus the quote,
/// * a bare run up to whitespace / `,` `;` `&` `)` `}`.
fn value_end(bytes: &[u8], start: usize) -> usize {
    let mut q = start;
    while bytes.get(q) == Some(&b'\\') {
        q += 1;
    }
    let slashes = q - start;
    match bytes.get(q) {
        Some(&quote) if quote == b'"' || quote == b'\'' => {
            let mut i = q + 1;
            if slashes == 0 {
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' => i += 2,
                        c if c == quote => return i + 1,
                        _ => i += 1,
                    }
                }
                return bytes.len();
            }
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    let run_start = i;
                    while bytes.get(i) == Some(&b'\\') {
                        i += 1;
                    }
                    if i - run_start == slashes && bytes.get(i) == Some(&quote) {
                        return i + 1;
                    }
                } else {
                    i += 1;
                }
            }
            bytes.len()
        }
        _ => {
            let mut i = start;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b',' | b';' | b'&' | b')' | b'}')
            {
                i += 1;
            }
            i
        }
    }
}

/// Skips ASCII whitespace and the two-character escapes (backslash + `t`, `n`, `r`) that
/// `{:?}` produces for tab, newline and carriage return.
fn skip_whitespace(bytes: &[u8], mut j: usize) -> usize {
    loop {
        match (bytes.get(j), bytes.get(j + 1)) {
            (Some(b), _) if b.is_ascii_whitespace() => j += 1,
            (Some(b'\\'), Some(b't' | b'n' | b'r')) => j += 2,
            _ => return j,
        }
    }
}

/// Replaces the value of every `sensitive_key = value` / `sensitive_key: value` pair. Any ASCII
/// whitespace (space, tab, newline) may surround the separator; the key may be quoted, also with
/// escaped quotes (`\"password\": ...`). Never panics: all slice boundaries are ASCII bytes.
/// Returns the input untouched (no allocation) when nothing matched.
pub fn scrub_text(input: &str) -> Cow<'_, str> {
    let bytes = input.as_bytes();
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if !is_key_byte(bytes[i]) {
            i += 1;
            continue;
        }
        let key_start = i;
        while i < bytes.len() && is_key_byte(bytes[i]) {
            i += 1;
        }
        if !is_sensitive_key(&input[key_start..i]) {
            continue;
        }
        let mut j = skip_whitespace(bytes, i);
        // Optional closing quote of a quoted key (`"password": "x"`, `\"password\": \"x\"`).
        let mut k = j;
        while bytes.get(k) == Some(&b'\\') {
            k += 1;
        }
        if matches!(bytes.get(k), Some(b'"' | b'\'')) {
            j = skip_whitespace(bytes, k + 1);
        }
        if !matches!(bytes.get(j), Some(b'=' | b':')) {
            continue;
        }
        j = skip_whitespace(bytes, j + 1);
        let end = value_end(bytes, j);
        if end > j {
            out.push_str(&input[copied..j]);
            out.push_str(REDACTED);
            copied = end;
            i = end;
        }
    }
    if copied == 0 {
        return Cow::Borrowed(input);
    }
    out.push_str(&input[copied..]);
    Cow::Owned(out)
}

/// Field formatter for the fmt layer: applies the name deny list and value scrubbing.
pub fn redacting_fields() -> impl for<'w> FormatFields<'w> + Send + Sync + 'static {
    debug_fn(|w: &mut Writer<'_>, field, value| {
        let name = field.name();
        if is_sensitive_key(name) {
            return write!(w, "{name}={REDACTED}");
        }
        let rendered = format!("{value:?}");
        let clean = scrub_text(&rendered);
        if name == "message" {
            write!(w, "{clean}")
        } else {
            write!(w, "{name}={clean}")
        }
    })
    .delimited(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_list_is_case_insensitive_substring() {
        for k in [
            "password",
            "Password",
            "db_passphrase",
            "X-Auth-Token",
            "Cookie",
            "answer",
            "clipboard_text",
        ] {
            assert!(is_sensitive_key(k), "{k}");
        }
        for k in ["host", "port", "session", "message"] {
            assert!(!is_sensitive_key(k), "{k}");
        }
    }

    #[test]
    fn scrubs_key_value_pairs() {
        assert_eq!(
            scrub_text("login password=hunter2 ok"),
            "login password=[REDACTED] ok"
        );
        assert_eq!(
            scrub_text("Token: abc, next=1"),
            "Token: [REDACTED], next=1"
        );
        assert_eq!(
            scrub_text(r#"password="a b\" c" x"#),
            "password=[REDACTED] x"
        );
        assert_eq!(
            scrub_text(r#"{"password": "p"}"#),
            r#"{"password": [REDACTED]}"#
        );
        assert_eq!(
            scrub_text("a=1 password=x token=y"),
            "a=1 password=[REDACTED] token=[REDACTED]"
        );
    }

    #[test]
    fn debug_escaped_quoted_values_are_fully_scrubbed() {
        // `{:?}` of a String holding `password="a b"` escapes the inner quotes.
        let nested = format!("{:?}", r#"login password="hunter2 SECRETTAIL" end"#);
        let clean = scrub_text(&nested);
        assert!(
            !clean.contains("hunter2") && !clean.contains("SECRETTAIL"),
            "{clean}"
        );
        assert!(clean.contains("end"), "{clean}");
        // Doubly escaped.
        let twice = format!("{:?}", nested);
        let clean = scrub_text(&twice);
        assert!(
            !clean.contains("hunter2") && !clean.contains("SECRETTAIL"),
            "{clean}"
        );
        // Escaped quoted key, JSON in a Debug string.
        let json = format!("{:?}", r#"{"password": "a b c", "n": 1}"#);
        let clean = scrub_text(&json);
        assert!(
            !clean.contains("a b c") && clean.contains("\\\"n\\\""),
            "{clean}"
        );
        // Unterminated escaped quote: redact to the end, never panic.
        assert_eq!(scrub_text(r#"password=\"abc def"#), "password=[REDACTED]");
    }

    #[test]
    fn whitespace_around_separator_is_tolerated() {
        for input in [
            "password\t=x",
            "password\t= x",
            "password =\tx",
            "password\n:\nx",
            "password  =  x",
            "\"password\" : x",
            r"password\t=\tx",
            r"token\n:\r\nx",
        ] {
            let clean = scrub_text(input);
            assert!(
                clean.contains(REDACTED) && !clean.ends_with('x'),
                "{input:?} -> {clean:?}"
            );
        }
    }

    #[test]
    fn pwd_and_otp_keys_are_sensitive() {
        assert!(is_sensitive_key("pwd") && is_sensitive_key("OTP_code"));
        assert_eq!(
            scrub_text("pwd=abc otp=123456"),
            "pwd=[REDACTED] otp=[REDACTED]"
        );
    }

    #[test]
    fn multibyte_text_around_escapes_never_panics() {
        for input in [
            "password=\\\"ü€\\",
            "password=\\é",
            "pass\\\"word=\\\"é",
            "password=\"é\\",
        ] {
            let _ = scrub_text(input);
        }
    }

    #[test]
    fn untouched_text_is_borrowed() {
        assert!(matches!(scrub_text("nothing here: 1"), Cow::Borrowed(_)));
        assert!(matches!(
            scrub_text("password without value"),
            Cow::Borrowed(_)
        ));
        assert!(matches!(scrub_text("päss=ü"), Cow::Borrowed(_)));
    }

    #[test]
    fn non_ascii_around_values_is_safe() {
        assert_eq!(scrub_text("ü password=ö€ ä"), "ü password=[REDACTED] ä");
    }

    #[test]
    fn redacted_wrapper_hides_value() {
        assert_eq!(
            format!("{:?} {}", redact("x"), redact(1)),
            "[REDACTED] [REDACTED]"
        );
    }
}
