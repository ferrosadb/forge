//! The one list of secret shapes Ferrosa tools scan for and redact.
//!
//! `secret-patterns.json` is canonical. Here it feeds `forge-secret-scan`
//! (patterns with `uses: scan`) and the ingest description redactor
//! (`uses: redact`, plus the secret-named keys). ferrosa-memory vendors the
//! file byte-identical for its transcript scrub and remote-content safety
//! (`make check-secret-patterns` there diffs it against this one). Add a
//! shape here, then copy the file there.
//!
//! Format: `token_patterns` (id, label, severity, uses, Rust `regex`, an
//! optional named group `s` marking the secret inside a wider match, and
//! `require`d character classes) and `secret_keys` (key words whose assigned
//! value is a secret, matched as a substring or as whole name segments).

use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

/// The catalogue, as shipped.
pub const CATALOGUE_JSON: &str = include_str!("../secret-patterns.json");

/// The parsed catalogue.
#[derive(Debug, Deserialize)]
pub struct Catalogue {
    pub version: u32,
    pub token_patterns: Vec<TokenPattern>,
    pub secret_keys: Vec<SecretKey>,
}

/// One token shape.
#[derive(Debug, Deserialize)]
pub struct TokenPattern {
    pub id: String,
    pub label: String,
    /// `critical`, `high` or `medium`.
    pub severity: String,
    /// `scan` (forge secret-scan reports it) and/or `redact` (redactors
    /// replace it).
    pub uses: Vec<String>,
    pub regex: String,
    /// Character classes the secret must contain: `upper`, `lower`, `digit`.
    #[serde(default)]
    pub require: Vec<String>,
}

impl TokenPattern {
    /// Whether this pattern is for `usage` (`scan` or `redact`).
    #[must_use]
    pub fn is_for(&self, usage: &str) -> bool {
        self.uses.iter().any(|u| u == usage)
    }

    /// Whether `secret` has every required character class.
    #[must_use]
    pub fn admits(&self, secret: &str) -> bool {
        self.require.iter().all(|class| match class.as_str() {
            "upper" => secret.chars().any(|c| c.is_ascii_uppercase()),
            "lower" => secret.chars().any(|c| c.is_ascii_lowercase()),
            "digit" => secret.chars().any(|c| c.is_ascii_digit()),
            // Unreachable: `load` refuses any other class.
            _ => false,
        })
    }
}

/// A key word whose assigned value is a secret.
#[derive(Debug, Deserialize)]
pub struct SecretKey {
    /// One word, or words separated by a space (consecutive name segments).
    pub word: String,
    /// `substring` or `segment`.
    #[serde(rename = "match")]
    pub how: String,
}

/// A pattern with its compiled regex.
#[derive(Debug)]
pub struct Compiled {
    pub pattern: &'static TokenPattern,
    pub regex: Regex,
}

/// Parse and check a catalogue: version 1, unique ids, known uses,
/// severities, classes and key matches, and every regex compiles.
///
/// # Errors
/// What is wrong with it.
pub fn load(json: &str) -> Result<(Catalogue, Vec<Regex>), String> {
    let catalogue: Catalogue = serde_json::from_str(json).map_err(|e| format!("catalogue: {e}"))?;
    if catalogue.version != 1 {
        return Err(format!("catalogue version {} is not 1", catalogue.version));
    }
    let mut ids = std::collections::HashSet::new();
    let mut regexes = Vec::with_capacity(catalogue.token_patterns.len());
    for p in &catalogue.token_patterns {
        if !ids.insert(p.id.as_str()) {
            return Err(format!("duplicate id {}", p.id));
        }
        if p.uses.is_empty() || p.uses.iter().any(|u| u != "scan" && u != "redact") {
            return Err(format!("{}: uses must be scan and/or redact", p.id));
        }
        if !matches!(p.severity.as_str(), "critical" | "high" | "medium") {
            return Err(format!("{}: unknown severity {}", p.id, p.severity));
        }
        if let Some(bad) = p
            .require
            .iter()
            .find(|c| !matches!(c.as_str(), "upper" | "lower" | "digit"))
        {
            return Err(format!("{}: unknown character class {bad}", p.id));
        }
        regexes.push(Regex::new(&p.regex).map_err(|e| format!("{}: {e}", p.id))?);
    }
    if let Some(bad) = catalogue
        .secret_keys
        .iter()
        .find(|k| k.how != "substring" && k.how != "segment")
    {
        return Err(format!(
            "secret key {}: match must be substring or segment",
            bad.word
        ));
    }
    Ok((catalogue, regexes))
}

static COMPILED: LazyLock<(&'static Catalogue, Vec<Compiled>)> = LazyLock::new(|| {
    // Compiled in; `the_catalogue_loads` proves it, so this cannot fail in a
    // tested build.
    let (catalogue, regexes) =
        load(CATALOGUE_JSON).expect("the built-in secret-pattern catalogue is valid");
    let catalogue: &'static Catalogue = Box::leak(Box::new(catalogue));
    let compiled = catalogue
        .token_patterns
        .iter()
        .zip(regexes)
        .map(|(pattern, regex)| Compiled { pattern, regex })
        .collect();
    (catalogue, compiled)
});

/// The catalogue.
#[must_use]
pub fn catalogue() -> &'static Catalogue {
    COMPILED.0
}

/// Every pattern for `usage` (`scan` or `redact`), compiled, in catalogue
/// order.
pub fn patterns_for(usage: &'static str) -> impl Iterator<Item = &'static Compiled> {
    COMPILED.1.iter().filter(move |c| c.pattern.is_for(usage))
}

/// A regex for `key = value` assignments of a secret-named key with a
/// single-token value of 16 or more key characters, for redactors that
/// replace whole matches. (ferrosa-memory's scrub parses whole multi-word
/// values itself, from the same key list.)
#[must_use]
pub fn key_assignment_regex() -> String {
    let words: Vec<String> = catalogue()
        .secret_keys
        .iter()
        .map(|k| regex::escape(&k.word).replace(' ', "[_\\-]?"))
        .collect();
    format!(
        r#"(?i)[A-Za-z0-9_\-]*(?:{})[A-Za-z0-9_\-]*["']?\s*[:=]\s*["']?[A-Za-z0-9_\-]{{16,}}["']?"#,
        words.join("|")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_loads() {
        let (catalogue, regexes) = load(CATALOGUE_JSON).expect("catalogue");
        assert_eq!(regexes.len(), catalogue.token_patterns.len());
        assert!(patterns_for("scan").count() > 10);
        assert!(patterns_for("redact").count() > 10);
        Regex::new(&key_assignment_regex()).expect("key assignment regex");
    }

    #[test]
    fn a_bad_catalogue_is_refused() {
        for (from, to) in [
            ("\"require\": [\"digit\"]", "\"require\": [\"digits\"]"),
            ("\"severity\": \"medium\"", "\"severity\": \"low\""),
            ("\"uses\": [\"scan\"]", "\"uses\": [\"look\"]"),
            ("\"match\": \"segment\"", "\"match\": \"word\""),
            ("\"version\": 1", "\"version\": 2"),
            ("\"id\": \"GITHUB_OAUTH\"", "\"id\": \"GITHUB_PAT\""),
        ] {
            let bad = CATALOGUE_JSON.replacen(from, to, 1);
            assert_ne!(bad, CATALOGUE_JSON, "{from}");
            assert!(load(&bad).is_err(), "{from} -> {to}");
        }
    }

    #[test]
    fn the_former_scanner_ids_are_all_still_scanned() {
        let scan: Vec<&str> = patterns_for("scan")
            .map(|c| c.pattern.id.as_str())
            .collect();
        for id in [
            "AWS_ACCESS_KEY",
            "AWS_SECRET",
            "GCP_KEY",
            "GCP_OAUTH",
            "GITHUB_PAT",
            "GITHUB_OAUTH",
            "SLACK_TOKEN",
            "STRIPE_KEY",
            "PRIVATE_KEY",
            "JWT",
            "GENERIC_PASSWORD",
        ] {
            assert!(scan.contains(&id), "{id}");
        }
    }
}
