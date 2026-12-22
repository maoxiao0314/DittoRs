use std::{sync::LazyLock, time::Duration};

use regex::RegexSet;

use crate::model::FormatKind;

const MAX_BYTES: usize = 25 * 1024 * 1024;
const STANDARD_FORMATS: &[(&str, FormatKind)] = &[
    ("CF_UNICODETEXT", FormatKind::Text),
    ("CF_TEXT", FormatKind::Text),
    ("CF_OEMTEXT", FormatKind::Text),
    ("PNG", FormatKind::Image),
    ("CF_DIBV5", FormatKind::Image),
    ("CF_DIB", FormatKind::Image),
    ("CF_HDROP", FormatKind::Files),
    ("HTML Format", FormatKind::Html),
    ("Rich Text Format", FormatKind::Rtf),
];

#[derive(Debug, Clone)]
pub struct CapturePolicy {
    pub custom_formats: Vec<String>,
    pub blocked_formats: Vec<String>,
    pub blocked_apps: Vec<String>,
    pub max_format_bytes: usize,
    pub max_total_bytes: usize,
    pub debounce: Duration,
    pub app_debounce: Vec<(String, Duration)>,
}

impl Default for CapturePolicy {
    fn default() -> Self {
        Self {
            custom_formats: vec![],
            blocked_formats: vec![],
            blocked_apps: vec![],
            max_format_bytes: MAX_BYTES,
            max_total_bytes: MAX_BYTES,
            debounce: Duration::from_millis(40),
            app_debounce: vec![],
        }
    }
}

fn contains(names: &[String], name: &str) -> bool {
    names.iter().any(|n| n.eq_ignore_ascii_case(name))
}

impl CapturePolicy {
    /// Check marker metadata before requesting any clipboard payload.
    /// An unreadable history flag is treated as a denial.
    pub fn capture_delay(&self, app: &str, markers: &[(&str, Option<u32>)]) -> Option<Duration> {
        if contains(&self.blocked_apps, app)
            || markers.iter().any(|&(name, value)| {
                name.eq_ignore_ascii_case("ExcludeClipboardContentFromMonitorProcessing")
                    || name.eq_ignore_ascii_case("Clipboard Viewer Ignore")
                    || (name.eq_ignore_ascii_case("CanIncludeInClipboardHistory")
                        && value.unwrap_or(0) == 0)
            })
        {
            return None;
        }
        Some(
            self.app_debounce
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(app))
                .map_or(self.debounce, |&(_, delay)| delay),
        )
    }

    pub fn format_kind(&self, name: &str) -> Option<FormatKind> {
        if contains(&self.blocked_formats, name) {
            return None;
        }
        STANDARD_FORMATS
            .iter()
            .find(|(standard, _)| name.eq_ignore_ascii_case(standard))
            .map(|&(_, kind)| kind)
            .or_else(|| contains(&self.custom_formats, name).then_some(FormatKind::Custom))
    }

    /// Select from (format name, byte size) metadata, preserving input order within each priority.
    pub fn select_formats<'a>(&self, formats: &[(&'a str, usize)]) -> Vec<&'a str> {
        let mut allowed: Vec<_> = formats
            .iter()
            .filter_map(|&(name, size)| {
                let priority = match self.format_kind(name)? {
                    FormatKind::Text | FormatKind::Image | FormatKind::Files => 0,
                    FormatKind::Html | FormatKind::Rtf => 1,
                    FormatKind::Custom => 2,
                };
                Some((priority, name, size))
            })
            .collect();
        allowed.sort_by_key(|&(priority, ..)| priority);
        let mut remaining = self.max_total_bytes;
        allowed
            .into_iter()
            .filter_map(|(_, name, size)| {
                if size > self.max_format_bytes || size > remaining {
                    return None;
                }
                remaining -= size;
                Some(name)
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitiveKind {
    DetectorUnavailable,
    PrivateKey,
    Aws,
    GitHub,
    OpenAi,
    Jwt,
    Bearer,
    ConnectionString,
    HighEntropy,
}

const RULES: &[(SensitiveKind, &str)] = &[
    (
        SensitiveKind::PrivateKey,
        r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----",
    ),
    (SensitiveKind::Aws, r"(?-u:\b(?:AKIA|ASIA)[A-Z0-9]{16}\b)"),
    (
        SensitiveKind::GitHub,
        r"(?:gh[pousr]_|github_pat_)[A-Za-z0-9_]{20,}",
    ),
    (SensitiveKind::OpenAi, r"sk-[A-Za-z0-9_-]{20,}"),
    (
        SensitiveKind::Jwt,
        r"eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+",
    ),
    (
        SensitiveKind::Bearer,
        r"(?i)\bbearer[ \t]+[a-z0-9._~+/-]+=*",
    ),
    (
        SensitiveKind::ConnectionString,
        r"(?i)(?:[a-z][a-z0-9+.-]*://[^\s/:@]*:[^\s/@]+@|\b(?:pwd|password|accountkey)\s*=\s*[^;\s]+)",
    ),
];

pub fn detect_sensitive(text: &str) -> Option<SensitiveKind> {
    static PATTERNS: LazyLock<Result<RegexSet, regex::Error>> =
        LazyLock::new(|| RegexSet::new(RULES.iter().map(|&(_, pattern)| pattern)));
    let Ok(patterns) = &*PATTERNS else {
        return Some(SensitiveKind::DetectorUnavailable);
    };
    if let Some(index) = patterns.matches(text).iter().next() {
        return Some(RULES[index].0);
    }
    text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '+' | '/'))
        .any(high_entropy)
        .then_some(SensitiveKind::HighEntropy)
}

fn high_entropy(token: &str) -> bool {
    if token.len() < 32 {
        return false;
    }
    let mut counts = [0usize; 128];
    for b in token.bytes() {
        counts[b as usize] += 1;
    }
    let entropy: f64 = counts
        .into_iter()
        .filter(|&n| n != 0)
        .map(|n| {
            let p = n as f64 / token.len() as f64;
            -p * p.log2()
        })
        .sum();
    let threshold = if token.bytes().all(|b| b.is_ascii_hexdigit()) {
        3.6
    } else {
        4.3
    };
    entropy >= threshold
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_markers_and_app_exclusions_precede_debounce() {
        let policy = CapturePolicy {
            blocked_apps: vec!["private.exe".into()],
            app_debounce: vec![("excel.exe".into(), Duration::from_millis(80))],
            ..Default::default()
        };
        assert_eq!(policy.capture_delay("PRIVATE.exe", &[]), None);
        for marker in [
            ("ExcludeClipboardContentFromMonitorProcessing", Some(0)),
            ("Clipboard Viewer Ignore", None),
            ("CanIncludeInClipboardHistory", Some(0)),
            ("CanIncludeInClipboardHistory", None),
        ] {
            assert_eq!(policy.capture_delay("excel.exe", &[marker]), None);
        }
        assert_eq!(
            policy.capture_delay("EXCEL.EXE", &[("CanIncludeInClipboardHistory", Some(1))]),
            Some(Duration::from_millis(80))
        );
        assert_eq!(
            policy.capture_delay("other.exe", &[]),
            Some(Duration::from_millis(40))
        );
    }

    #[test]
    fn standard_formats_are_allowed_and_denials_override_custom_permissions() {
        let mut policy = CapturePolicy::default();
        for &(name, kind) in STANDARD_FORMATS {
            assert_eq!(policy.format_kind(name), Some(kind));
        }
        assert_eq!(policy.format_kind("Vendor"), None);
        policy.custom_formats.push("Vendor".into());
        assert_eq!(policy.format_kind("vendor"), Some(FormatKind::Custom));
        policy.blocked_formats = vec!["VENDOR".into(), "png".into()];
        assert_eq!(policy.format_kind("Vendor"), None);
        assert_eq!(policy.format_kind("PNG"), None);
    }

    #[test]
    fn size_limits_preserve_basic_formats_and_skip_oversized_entries() {
        let policy = CapturePolicy {
            max_format_bytes: 6,
            max_total_bytes: 10,
            custom_formats: vec!["Extra".into()],
            ..Default::default()
        };
        assert_eq!(
            policy.select_formats(&[
                ("Extra", 3),
                ("HTML Format", 4),
                ("CF_DIB", 7),
                ("CF_UNICODETEXT", 6),
                ("unknown", 1),
                ("PNG", 2),
                ("CF_HDROP", 2),
                ("Rich Text Format", usize::MAX),
            ]),
            ["CF_UNICODETEXT", "PNG", "CF_HDROP"]
        );
        assert_eq!(
            policy.select_formats(&[("Extra", 1), ("HTML Format", 1)]),
            ["HTML Format", "Extra"]
        );
        assert_eq!(
            CapturePolicy::default().select_formats(&[("CF_DIBV5", MAX_BYTES)]),
            ["CF_DIBV5"]
        );
    }

    #[test]
    fn credentials_are_detected_in_context() {
        use SensitiveKind::*;
        for (text, kind) in [
            ("-----BEGIN PRIVATE KEY-----", PrivateKey),
            ("-----BEGIN OPENSSH PRIVATE KEY-----", PrivateKey),
            ("凭据：AKIAIOSFODNN7EXAMPLE", Aws),
            ("ASIA0123456789012345", Aws),
            ("ghp_0123456789abcdef0123456789abcdef0123", GitHub),
            ("github_pat_0123456789abcdef_0123456789", GitHub),
            ("sk-proj-0123456789abcdef0123456789", OpenAi),
            ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.signature", Jwt),
            ("Authorization: bearer example-token", Bearer),
            ("postgresql://alice:example@localhost/db", ConnectionString),
            ("Server=localhost;Pwd=example;", ConnectionString),
            ("token=Y2JpK7aCrBTx3mZbqSL81Fv5NoPDsE4w", HighEntropy),
            ("0123456789abcdef0123456789abcdef", HighEntropy),
        ] {
            assert_eq!(detect_sensitive(text), Some(kind));
        }
    }

    #[test]
    fn ordinary_content_is_not_flagged() {
        for text in [
            "",
            "中文 https://example.org",
            "-----BEGIN PUBLIC KEY-----",
            "sk-short",
            "postgres://user@host/db",
            &"A".repeat(128),
        ] {
            assert_eq!(detect_sensitive(text), None);
        }
    }
}
