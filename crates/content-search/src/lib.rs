//! `frg grep` — bounded content search over a source tree.
//!
//! This is the content-search counterpart to `frg find` (declaration lookup)
//! and `frg glob` (file discovery). Agents reach for `git grep`, `rg` and
//! `grep -r` whenever they need to find a pattern *inside* source, and those
//! dump unbounded `file:line:text` rows straight into context. A single
//! `git grep -n 'foo' -- '*.rs'` on a large repo returns tens of kilobytes,
//! and every later request in the session pays for it again.
//!
//! # Invariants
//!
//! - Output is **bounded twice**: by `max_results` rows and by `max_bytes`
//!   emitted. The byte budget is enforced on the rendered result, so a search
//!   that matches 4,000 lines returns a truncated report with a
//!   `truncated_reason`, never a 30 KB wall of text.
//! - Per-file counting (`summary: true`) is the cheap way to answer "where is
//!   this concentrated" without returning any matching lines at all.
//! - The secret-filename denylist from `forge_shared::secrets` is applied and
//!   cannot be disabled by any option.
//! - Files larger than `max_file_bytes` are skipped before being opened.
//! - A bad regex is an error, not an empty success: callers must be able to
//!   tell "pattern is invalid" from "pattern has no matches".

use anyhow::{anyhow, bail, Result};
use forge_shared::secrets::is_secret_filename;
use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Directories never descended into, mirroring `frg glob`.
pub const BUILTIN_EXCLUDES: &[&str] = &[
    ".git",
    "target",
    "vendor",
    "node_modules",
    "dist",
    "build",
    ".venv",
    "__pycache__",
];

/// Default cap on returned matching rows.
pub const DEFAULT_MAX_RESULTS: usize = 200;
/// Default cap on bytes of rendered result.
pub const DEFAULT_MAX_BYTES: usize = 16 * 1024;
/// Default cap on a single matching line, in characters.
pub const DEFAULT_MAX_LINE_CHARS: usize = 240;
/// Default cap on a single file, in bytes, before it is skipped unopened.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// How many matching lines to keep from any one file. A generated file can
/// match thousands of lines; without this the row cap is spent on one file.
pub const DEFAULT_MAX_PER_FILE: usize = 50;

/// Configuration for a single search.
#[derive(Clone, Debug)]
pub struct Config {
    /// Regex (or literal text when `literal` is set) to search for.
    pub pattern: String,
    /// Root directory to walk. Relative paths in results are relative to it.
    pub path: PathBuf,
    /// Treat `pattern` as a literal string, not a regex.
    pub literal: bool,
    /// Case-insensitive matching.
    pub case_insensitive: bool,
    /// Only search files whose path matches one of these globs.
    pub include: Vec<String>,
    /// Skip files whose path matches these globs.
    pub exclude: Vec<String>,
    /// Return only per-file match counts, with no matching lines.
    pub summary: bool,
    /// Maximum matching rows to return.
    pub max_results: usize,
    /// Maximum bytes of rendered result.
    pub max_bytes: usize,
    /// Maximum characters kept from any one matching line.
    pub max_line_chars: usize,
    /// Skip files larger than this many bytes without opening them.
    pub max_file_bytes: u64,
    /// Maximum matching rows kept from any one file.
    pub max_per_file: usize,
    /// Respect .gitignore / .ignore.
    pub respect_gitignore: bool,
    /// Walk at most this deep.
    pub max_depth: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            pattern: String::new(),
            path: PathBuf::from("."),
            literal: false,
            case_insensitive: false,
            include: Vec::new(),
            exclude: Vec::new(),
            summary: false,
            max_results: DEFAULT_MAX_RESULTS,
            max_bytes: DEFAULT_MAX_BYTES,
            max_line_chars: DEFAULT_MAX_LINE_CHARS,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_per_file: DEFAULT_MAX_PER_FILE,
            respect_gitignore: true,
            max_depth: 20,
        }
    }
}

/// One matching line.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Match {
    /// Path relative to the configured root, POSIX separators.
    pub file: String,
    /// 1-based line number.
    pub line: usize,
    /// The matching line, truncated to `max_line_chars`.
    pub text: String,
    /// True when `text` was truncated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated_line: bool,
}

/// Per-file match count, for `summary` mode and for the report header.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FileCount {
    pub file: String,
    pub matches: usize,
}

/// Why the result was cut short, if it was.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TruncatedReason {
    /// Hit `max_results`.
    MaxResults,
    /// Hit `max_bytes`.
    MaxBytes,
    /// Hit `max_per_file` for at least one file.
    MaxPerFile,
}

/// The search report.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Report {
    /// The pattern as supplied.
    pub pattern: String,
    /// Root the walk started from.
    pub path: String,
    /// Files actually opened and searched.
    pub files_scanned: usize,
    /// Total matching lines found (before any cap).
    pub total_matches: usize,
    /// Matching lines, capped by `max_results` / `max_per_file`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<Match>,
    /// Per-file counts, sorted by count then path. Present in summary mode,
    /// and in normal mode only when the caller asked for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<FileCount>>,
    /// Set when the result was cut short.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated_reason: Option<TruncatedReason>,
    /// Bytes of rendered result actually emitted.
    pub bytes_emitted: usize,
}

/// Compile the search regex.
///
/// A literal pattern is escaped rather than pasted into the regex, so
/// `--literal 'a.b('` searches for those bytes instead of erroring.
fn build_regex(cfg: &Config) -> Result<Regex> {
    if cfg.pattern.is_empty() {
        bail!("pattern is empty; a search with no pattern would match every line");
    }
    let source = if cfg.literal {
        regex::escape(&cfg.pattern)
    } else {
        cfg.pattern.clone()
    };
    RegexBuilder::new(&source)
        .case_insensitive(cfg.case_insensitive)
        .build()
        .map_err(|e| anyhow!("invalid regex {:?}: {e}", cfg.pattern))
}

/// Build the include/exclude glob matchers.
fn build_globs(patterns: &[String]) -> Result<Option<GlobSet>> {
    if patterns.is_empty() {
        return Ok(None);
    }
    let mut builder = GlobSetBuilder::new();
    for pat in patterns {
        let glob = Glob::new(pat).map_err(|e| anyhow!("invalid glob {pat:?}: {e}"))?;
        builder.add(glob);
    }
    builder
        .build()
        .map(Some)
        .map_err(|e| anyhow!("invalid glob set: {e}"))
}

/// True when any path segment is a builtin exclude.
fn in_builtin_exclude(rel: &Path) -> bool {
    rel.components().any(|c| {
        let name = c.as_os_str().to_string_lossy();
        BUILTIN_EXCLUDES.iter().any(|b| name == *b)
    })
}

/// Truncate to `max` characters on a char boundary, reporting whether it cut.
fn truncate_line(line: &str, max: usize) -> (String, bool) {
    let count = line.chars().count();
    if count <= max {
        return (line.to_string(), false);
    }
    let cut: String = line.chars().take(max).collect();
    (cut, true)
}

/// Collapse tabs and trailing whitespace so one row stays one line.
fn tidy(line: &str) -> String {
    line.trim_end().replace('\t', " ")
}

/// Search `cfg.path` for `cfg.pattern`.
pub fn search(cfg: &Config) -> Result<Report> {
    let regex = build_regex(cfg)?;
    let include = build_globs(&cfg.include)?;
    let exclude = build_globs(&cfg.exclude)?;

    if !cfg.path.exists() {
        bail!("path does not exist: {}", cfg.path.display());
    }

    let mut matches: Vec<Match> = Vec::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut files_scanned = 0usize;
    let mut total_matches = 0usize;
    let mut truncated_reason: Option<TruncatedReason> = None;
    let mut budget_used = 0usize;

    let mut builder = WalkBuilder::new(&cfg.path);
    builder
        .standard_filters(cfg.respect_gitignore)
        .hidden(false)
        .max_depth(Some(cfg.max_depth));

    for entry in builder.build().flatten() {
        let path = entry.path();
        if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }
        let rel = path.strip_prefix(&cfg.path).unwrap_or(path);
        if in_builtin_exclude(rel) {
            continue;
        }
        // Non-overridable secret denylist.
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if is_secret_filename(name) {
                continue;
            }
        }
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if let Some(set) = &include {
            if !set.is_match(&rel_str) && !set.is_match(path) {
                continue;
            }
        }
        if let Some(set) = &exclude {
            if set.is_match(&rel_str) || set.is_match(path) {
                continue;
            }
        }
        // Metadata-first: never open an oversize file.
        match path.metadata() {
            Ok(md) if md.len() > cfg.max_file_bytes => continue,
            Ok(_) => {}
            Err(_) => continue,
        }
        let Ok(content) = std::fs::read_to_string(path) else {
            // Binary or non-UTF-8: not a match source, not an error.
            continue;
        };
        files_scanned += 1;

        let mut per_file = 0usize;
        for (idx, line) in content.lines().enumerate() {
            if !regex.is_match(line) {
                continue;
            }
            total_matches += 1;
            per_file += 1;
            if per_file > cfg.max_per_file {
                truncated_reason.get_or_insert(TruncatedReason::MaxPerFile);
                continue;
            }
            if cfg.summary {
                continue;
            }
            if matches.len() >= cfg.max_results {
                truncated_reason.get_or_insert(TruncatedReason::MaxResults);
                continue;
            }
            // Stop collecting rows once the byte budget is spent; scanning
            // continues so `total_matches` stays an honest count.
            if budget_used >= cfg.max_bytes {
                truncated_reason.get_or_insert(TruncatedReason::MaxBytes);
                continue;
            }
            let (text, truncated_line) = truncate_line(&tidy(line), cfg.max_line_chars);
            budget_used += text.len() + rel_str.len() + 16;
            matches.push(Match {
                file: rel_str.clone(),
                line: idx + 1,
                text,
                truncated_line,
            });
        }
        if per_file > 0 {
            counts.insert(rel_str, per_file);
        }
    }

    let files: Option<Vec<FileCount>> = if cfg.summary {
        let mut v: Vec<FileCount> = counts
            .iter()
            .map(|(file, matches)| FileCount {
                file: file.clone(),
                matches: *matches,
            })
            .collect();
        // Concentrated first, then alphabetical — stable and readable.
        v.sort_by(|a, b| b.matches.cmp(&a.matches).then(a.file.cmp(&b.file)));
        Some(v)
    } else {
        None
    };

    let mut report = Report {
        pattern: cfg.pattern.clone(),
        path: cfg.path.display().to_string(),
        files_scanned,
        total_matches,
        matches,
        files,
        truncated_reason,
        bytes_emitted: 0,
    };
    report.bytes_emitted = serde_json::to_string(&report)?.len();
    Ok(report)
}

/// Render a report as a single bounded JSON string.
///
/// The byte budget is re-checked here: if per-row overhead pushed the rendered
/// result past `max_bytes`, rows are dropped from the end until it fits, and
/// the report is marked truncated.
pub fn render(report: &Report, max_bytes: usize) -> Result<String> {
    let mut out = report.clone();
    loop {
        let rendered = serde_json::to_string(&out)?;
        if rendered.len() <= max_bytes || out.matches.is_empty() {
            out.bytes_emitted = rendered.len();
            let mut final_out = serde_json::to_string(&out)?;
            // One more pass after rewriting bytes_emitted.
            if final_out.len() > max_bytes && !out.matches.is_empty() {
                out.matches.pop();
                out.truncated_reason = Some(TruncatedReason::MaxBytes);
                final_out = serde_json::to_string(&out)?;
            }
            return Ok(final_out);
        }
        out.matches.pop();
        out.truncated_reason = Some(TruncatedReason::MaxBytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        for (rel, body) in files {
            let path = dir.path().join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("mkdir");
            }
            fs::write(&path, body).expect("write");
        }
        dir
    }

    fn search_in(dir: &Path, pattern: &str) -> Report {
        search(&Config {
            pattern: pattern.to_string(),
            path: dir.to_path_buf(),
            ..Config::default()
        })
        .expect("search")
    }

    #[test]
    fn finds_matching_lines_with_line_numbers() {
        let d = fixture(&[
            ("src/a.rs", "fn alpha() {}\nlet x = 1;\nfn beta() {}\n"),
            ("src/b.rs", "// nothing here\n"),
        ]);
        let r = search_in(d.path(), r"fn alpha");
        assert_eq!(r.total_matches, 1);
        assert_eq!(r.matches.len(), 1);
        assert_eq!(r.matches[0].file, "src/a.rs");
        assert_eq!(r.matches[0].line, 1);
        assert!(r.matches[0].text.contains("fn alpha"));
        assert!(r.truncated_reason.is_none());
        assert!(r.files.is_none());
    }

    #[test]
    fn relative_paths_are_relative_to_the_root() {
        let d = fixture(&[("deep/nest/thing.rs", "needle\n")]);
        let r = search_in(d.path(), "needle");
        assert_eq!(r.matches.len(), 1);
        assert_eq!(r.matches[0].file, "deep/nest/thing.rs");
        assert!(!r.matches[0].file.starts_with('/'));
    }

    #[test]
    fn literal_mode_escapes_regex_metacharacters() {
        let d = fixture(&[("a.txt", "a.b(\n")]);
        let cfg = Config {
            pattern: "a.b(".to_string(),
            path: d.path().to_path_buf(),
            literal: true,
            ..Config::default()
        };
        let r = search(&cfg).expect("search");
        assert_eq!(r.total_matches, 1);
    }

    #[test]
    fn invalid_regex_is_an_error_not_an_empty_result() {
        let d = fixture(&[("a.txt", "x\n")]);
        let cfg = Config {
            pattern: "(".to_string(),
            path: d.path().to_path_buf(),
            ..Config::default()
        };
        let err = search(&cfg).expect_err("invalid regex must fail loud");
        assert!(err.to_string().contains("invalid regex"));
    }

    #[test]
    fn empty_pattern_is_rejected() {
        let d = fixture(&[("a.txt", "x\n")]);
        let cfg = Config {
            pattern: String::new(),
            path: d.path().to_path_buf(),
            ..Config::default()
        };
        assert!(search(&cfg).is_err());
    }

    #[test]
    fn max_results_caps_rows_and_marks_truncated() {
        let body: String = (0..500).map(|i| format!("needle {i}\n")).collect();
        let d = fixture(&[("big.txt", &body)]);
        let cfg = Config {
            pattern: "needle".to_string(),
            path: d.path().to_path_buf(),
            max_results: 10,
            max_per_file: 10_000,
            ..Config::default()
        };
        let r = search(&cfg).expect("search");
        assert_eq!(r.matches.len(), 10);
        assert_eq!(r.total_matches, 500);
        assert_eq!(r.truncated_reason, Some(TruncatedReason::MaxResults));
    }

    #[test]
    fn max_per_file_stops_one_file_eating_the_whole_budget() {
        let big: String = (0..100).map(|i| format!("needle {i}\n")).collect();
        let d = fixture(&[("big.txt", &big), ("small.txt", "needle\n")]);
        let cfg = Config {
            pattern: "needle".to_string(),
            path: d.path().to_path_buf(),
            max_results: 500,
            max_per_file: 5,
            ..Config::default()
        };
        let r = search(&cfg).expect("search");
        let big_rows = r.matches.iter().filter(|m| m.file == "big.txt").count();
        assert_eq!(big_rows, 5);
        assert_eq!(r.truncated_reason, Some(TruncatedReason::MaxPerFile));
    }

    #[test]
    fn summary_mode_returns_counts_and_no_lines() {
        let d = fixture(&[
            ("a.txt", "needle\nneedle\n"),
            ("b.txt", "needle\n"),
            ("c.txt", "nothing\n"),
        ]);
        let cfg = Config {
            pattern: "needle".to_string(),
            path: d.path().to_path_buf(),
            summary: true,
            ..Config::default()
        };
        let r = search(&cfg).expect("search");
        assert!(r.matches.is_empty());
        let files = r.files.expect("summary files");
        assert_eq!(files.len(), 2);
        // Sorted by count desc, so the 2-match file comes first.
        assert_eq!(files[0].file, "a.txt");
        assert_eq!(files[0].matches, 2);
        assert_eq!(files[1].file, "b.txt");
    }

    #[test]
    fn rendered_result_respects_the_byte_budget() {
        let body: String = (0..2000)
            .map(|i| format!("needle {i} {}\n", "x".repeat(200)))
            .collect();
        let d = fixture(&[("big.txt", &body)]);
        let cfg = Config {
            pattern: "needle".to_string(),
            path: d.path().to_path_buf(),
            max_results: 1000,
            max_per_file: 1000,
            max_bytes: 4096,
            ..Config::default()
        };
        let r = search(&cfg).expect("search");
        let out = render(&r, 4096).expect("render");
        assert!(out.len() <= 4096, "rendered {} bytes", out.len());
        let parsed: Report = serde_json::from_str(&out).expect("json");
        assert_eq!(parsed.truncated_reason, Some(TruncatedReason::MaxBytes));
    }

    #[test]
    fn long_lines_are_truncated_and_flagged() {
        let body = format!("needle {}\n", "x".repeat(1000));
        let d = fixture(&[("a.txt", &body)]);
        let cfg = Config {
            pattern: "needle".to_string(),
            path: d.path().to_path_buf(),
            max_line_chars: 20,
            ..Config::default()
        };
        let r = search(&cfg).expect("search");
        assert_eq!(r.matches.len(), 1);
        assert!(r.matches[0].truncated_line);
        assert!(r.matches[0].text.chars().count() <= 20);
    }

    #[test]
    fn include_globs_narrow_the_search() {
        let d = fixture(&[("src/a.rs", "needle\n"), ("src/b.py", "needle\n")]);
        let cfg = Config {
            pattern: "needle".to_string(),
            path: d.path().to_path_buf(),
            include: vec!["*.rs".to_string()],
            ..Config::default()
        };
        let r = search(&cfg).expect("search");
        assert_eq!(r.matches.len(), 1);
        assert_eq!(r.matches[0].file, "src/a.rs");
    }

    #[test]
    fn secret_files_are_never_searched() {
        let d = fixture(&[(".env", "needle=1\n"), ("a.txt", "needle\n")]);
        let r = search_in(d.path(), "needle");
        assert_eq!(r.matches.len(), 1);
        assert_eq!(r.matches[0].file, "a.txt");
    }

    #[test]
    fn oversize_files_are_skipped_without_being_opened() {
        let big = format!("needle\n{}", "x".repeat(10_000));
        let d = fixture(&[("big.txt", &big), ("small.txt", "needle\n")]);
        let cfg = Config {
            pattern: "needle".to_string(),
            path: d.path().to_path_buf(),
            max_file_bytes: 100,
            ..Config::default()
        };
        let r = search(&cfg).expect("search");
        assert_eq!(r.matches.len(), 1);
        assert_eq!(r.matches[0].file, "small.txt");
    }

    #[test]
    fn case_insensitive_matching() {
        let d = fixture(&[("a.txt", "NEEDLE\n")]);
        let cfg = Config {
            pattern: "needle".to_string(),
            path: d.path().to_path_buf(),
            case_insensitive: true,
            ..Config::default()
        };
        let r = search(&cfg).expect("search");
        assert_eq!(r.total_matches, 1);
    }

    #[test]
    fn no_matches_is_not_truncated_and_not_an_error() {
        let d = fixture(&[("a.txt", "hello\n")]);
        let r = search_in(d.path(), "needle");
        assert_eq!(r.total_matches, 0);
        assert!(r.matches.is_empty());
        assert!(r.truncated_reason.is_none());
        assert_eq!(r.files_scanned, 1);
    }

    #[test]
    fn missing_path_is_an_error() {
        let cfg = Config {
            pattern: "needle".to_string(),
            path: PathBuf::from("/nonexistent/definitely/not/here"),
            ..Config::default()
        };
        assert!(search(&cfg).is_err());
    }
}
