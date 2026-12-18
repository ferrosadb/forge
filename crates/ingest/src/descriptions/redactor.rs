//! Redact secret-shaped tokens from LLM request payloads.
//!
//! This runs on every snippet **regardless of provider**. Even local
//! providers get redacted input — defense in depth and cheap to apply
//! (FMEA F4 / threat T2).
//!
//! The shapes come from the shared catalogue (`forge-secret-patterns`,
//! entries with `uses: redact`), the same list ferrosa-memory's transcript
//! scrub reads, plus a `key = value` rule (`GENERIC_SECRET`) built from the
//! catalogue's secret-named keys. Conservative: over-redaction is preferred
//! to leakage. Findings are merged before replacement, so each secret is
//! replaced once and `redact(redact(x)) == redact(x)`.

use regex::Regex;
use std::sync::LazyLock;

static KEY_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    // Built from the compiled-in catalogue; `the_catalogue_loads` in
    // forge-secret-patterns proves it compiles.
    Regex::new(&forge_secret_patterns::key_assignment_regex())
        .expect("key assignment regex is valid")
});

/// Every secret span in `text` with its label, sorted and merged.
fn spans(text: &str) -> Vec<(usize, usize, &'static str)> {
    let mut found: Vec<(usize, usize, &'static str)> = Vec::new();
    for c in forge_secret_patterns::patterns_for("redact") {
        for caps in c.regex.captures_iter(text) {
            let Some(m) = caps.name("s").or_else(|| caps.get(0)) else {
                continue;
            };
            if c.pattern.admits(m.as_str()) {
                found.push((m.start(), m.end(), c.pattern.id.as_str()));
            }
        }
    }
    found.extend(
        KEY_ASSIGNMENT
            .find_iter(text)
            .map(|m| (m.start(), m.end(), "GENERIC_SECRET")),
    );
    found.sort_by_key(|&(start, end, _)| (start, std::cmp::Reverse(end)));
    let mut merged: Vec<(usize, usize, &'static str)> = Vec::with_capacity(found.len());
    for f in found {
        match merged.last_mut() {
            Some(last) if f.0 < last.1 => last.1 = last.1.max(f.1),
            _ => merged.push(f),
        }
    }
    merged
}

/// Redact secrets from a text snippet. Returns the redacted text and the
/// number of replacements performed.
pub fn redact(text: &str) -> (String, u32) {
    let found = spans(text);
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for &(start, end, label) in &found {
        out.push_str(&text[copied..start]);
        out.push_str("<REDACTED:");
        out.push_str(label);
        out.push('>');
        copied = end;
    }
    out.push_str(&text[copied..]);
    (out, u32::try_from(found.len()).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_aws_access_key() {
        let (out, n) = redact(concat!("config.aws_key = ", "AK", "IAIOSFODNN7EXAMPLE"));
        assert!(out.contains("<REDACTED:AWS_ACCESS_KEY>"));
        assert!(!out.contains(concat!("AK", "IAIOSFODNN7EXAMPLE")));
        assert_eq!(n, 1);
    }

    #[test]
    fn redacts_generic_api_key() {
        let (out, n) = redact(r#"API_KEY = "abc123def456ghi789xyz""#);
        assert!(out.contains("<REDACTED:GENERIC_SECRET>"));
        assert!(n >= 1);
    }

    #[test]
    fn redacts_sk_tokens() {
        // A bare sk-... with no "token:" prefix — the OpenAI shape fires.
        let (out, _) = redact("value is sk-abcdef0123456789abcdef extra");
        assert!(out.contains("<REDACTED:OPENAI_KEY>"), "got: {out}");
    }

    #[test]
    fn redacts_anthropic_tokens() {
        // Any of the secret-shaped patterns is acceptable; the exact label
        // depends on pattern priority, and both SK_TOKEN and ANTHROPIC_TOKEN
        // fully redact the value.
        let (out, _) = redact("sk-ant-abcdef0123456789abcdef");
        assert!(out.contains("<REDACTED:"), "got: {out}");
        assert!(!out.contains("abcdef0123456789abcdef"), "got: {out}");
    }

    #[test]
    fn redacts_private_key_block() {
        let (out, _) = redact(concat!(
            "-----BEGIN RSA ",
            "PRIVATE KEY-----\nMIIE...\n-----END"
        ));
        assert!(out.contains("<REDACTED:PRIVATE_KEY_BLOCK>"), "got: {out}");
        assert!(!out.contains("MIIE"), "the key body goes too: {out}");
    }

    #[test]
    fn redacts_jwt() {
        let (out, _) = redact(concat!(
            "jwt: ",
            "ey",
            "JhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OA.SflKxwRJSMeKKF2"
        ));
        assert!(out.contains("<REDACTED:JWT>"), "got: {out}");
    }

    #[test]
    fn idempotent_no_change_on_clean_text() {
        let clean = "Normal comment describing what this function does.";
        let (out, n) = redact(clean);
        assert_eq!(out, clean);
        assert_eq!(n, 0);
    }

    #[test]
    fn redactor_idempotent_under_double_pass() {
        // Property: redact(redact(x)) == redact(x)
        let original = concat!(
            "api_key = secretabc123xyz456abcd and ",
            "AK",
            "IAIOSFODNN7EXAMPLE"
        );
        let (first, _) = redact(original);
        let (second, _) = redact(&first);
        assert_eq!(first, second);
    }

    #[test]
    fn redacts_the_shared_catalogue_families() {
        for (text, gone) in [
            ("db postgres://app:hunter2pass@db/x", "hunter2pass"),
            ("Authorization: Basic dXNlcjpwYXNzd29yZA==", "dXNlcjpwYXNz"),
            (
                concat!("k ", "AI", "zaSyA0123456789abcdefghijklmnopqrstuv"),
                "SyA0123456789",
            ),
            (
                concat!("t ", "gl", "pat-abcdefghij0123456789"),
                "abcdefghij0123",
            ),
            (
                // Split like the two fixtures above so the literal is not a
                // gitleaks hit in the source; the test still sees one string.
                concat!("client_secret = ", "abcdefghij0123456789"),
                "abcdefghij0123456789",
            ),
        ] {
            let (out, n) = redact(text);
            assert!(n >= 1 && !out.contains(gone), "{text:?} -> {out}");
        }
    }

    /// Two shapes over one secret (a JWT in an Authorization header)
    /// become one placeholder, counted once.
    #[test]
    fn overlapping_shapes_are_replaced_once() {
        let text = concat!(
            "Authorization: Bearer ",
            "ey",
            "JhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.abcdefghij"
        );
        let (out, n) = redact(text);
        assert_eq!(n, 1, "got: {out}");
        assert_eq!(out.matches("<REDACTED:").count(), 1, "got: {out}");
    }

    /// Shapes with required character classes leave hex digests and prose.
    #[test]
    fn digests_and_prose_are_left_alone() {
        let text = "commit da39a3ee5e6b4b0d3255bfef95601890afd80709 adds bearer tokens";
        assert_eq!(redact(text), (text.to_owned(), 0));
    }

    #[test]
    fn counts_multiple_matches() {
        let text = concat!("AK", "IAIOSFODNN7EXAMPLE and ", "AK", "IAI44QH8DHBEXAMPLE");
        let (_, n) = redact(text);
        assert_eq!(n, 2);
    }
}
