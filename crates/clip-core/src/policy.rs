use std::{sync::LazyLock, time::Duration};

use regex::RegexSet;

use crate::{
    formats::{describe, fallback_text},
    model::{ClipFormat, ClipItem, FormatKind},
};

mod rules;
pub use rules::{PrivacyRules, PrivacySettings, RuleResult};

pub const HISTORY_FORMAT: &str = "CanIncludeInClipboardHistory";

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturePolicy {
    pub privacy: PrivacyRules,
    pub custom_formats: Vec<String>,
    pub blocked_formats: Vec<String>,
    pub ignore_unknown_source: bool,
    pub blocked_apps: Vec<String>,
    pub max_format_bytes: usize,
    pub max_total_bytes: usize,
    pub debounce: Duration,
    pub app_debounce: Vec<(String, Duration)>,
}

impl Default for CapturePolicy {
    fn default() -> Self {
        Self {
            privacy: PrivacyRules::default(),
            custom_formats: vec![],
            blocked_formats: vec![],
            ignore_unknown_source: false,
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

/// Presence alone forbids all reads, including a delayed history flag.
pub fn excludes_capture(name: &str) -> bool {
    name.eq_ignore_ascii_case("ExcludeClipboardContentFromMonitorProcessing")
        || name.eq_ignore_ascii_case("Clipboard Viewer Ignore")
}

pub fn process_matches(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
        || (!a.is_ascii() || !b.is_ascii()) && a.to_lowercase() == b.to_lowercase()
}

impl CapturePolicy {
    /// Check marker metadata before requesting any clipboard payload.
    /// An unreadable history flag is treated as a denial.
    pub fn capture_delay(&self, app: &str, markers: &[(&str, Option<u32>)]) -> Option<Duration> {
        if (self.ignore_unknown_source && app.is_empty())
            || self
                .blocked_apps
                .iter()
                .any(|name| process_matches(name, app))
            || self.privacy.options().system_markers
                && markers.iter().any(|&(name, value)| {
                    excludes_capture(name)
                        || (name.eq_ignore_ascii_case(HISTORY_FORMAT) && value != Some(1))
                })
        {
            return None;
        }
        Some(
            self.app_debounce
                .iter()
                .find(|(name, _)| process_matches(name, app))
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

    /// Call only after checking privacy markers. Pass the remaining budget to the delayed reader.
    pub fn capture_formats(
        &self,
        item: &mut ClipItem,
        formats: &[(u32, String)],
        mut read: impl FnMut(u32, usize) -> Option<Vec<u8>>,
    ) {
        const PREFIX: usize = 64 * 1024;
        let mut allowed: Vec<_> = formats
            .iter()
            .enumerate()
            .filter(|(_, (_, name))| !name.eq_ignore_ascii_case(HISTORY_FORMAT))
            .filter_map(|(index, (id, name))| Some((*id, name, self.format_kind(name)?, index)))
            .collect();
        allowed.sort_by_key(|&(id, _, kind, _)| match kind {
            FormatKind::Files | FormatKind::Image => 0,
            FormatKind::Text if id == 13 => 1,
            FormatKind::Text => 2,
            FormatKind::Html | FormatKind::Rtf => 3,
            FormatKind::Custom => 4,
        });
        let mut remaining = self.max_total_bytes;
        for (id, name, _, index) in allowed {
            let limit = self.max_format_bytes.min(remaining);
            if limit == 0 {
                break;
            }
            let Some(data) = read(id, limit).filter(|bytes| bytes.len() <= limit) else {
                continue;
            };
            remaining -= data.len();
            let prefix = &data[..data.len().min(PREFIX)];
            let win_format_id = describe(item, name, prefix);
            fallback_text(&mut item.preview_text, win_format_id, prefix);
            item.formats.push(ClipFormat {
                name: name.clone(),
                win_format_id,
                data,
                priority: (formats.len() - index) as i32,
            });
        }
        // Read essential formats first under the size budget, but replay in the source's preference order.
        item.formats.sort_by_key(|f| std::cmp::Reverse(f.priority));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitiveKind {
    Keyword(usize),
    Regex(usize),
    DetectorUnavailable,
    PrivateKey,
    Aws,
    GitHub,
    OpenAi,
    Slack,
    Jwt,
    Bearer,
    ConnectionString,
    HighEntropy,
}

// Minimum number of input bytes or UTF-16 units that can match a rule below.
pub(crate) const MIN_SENSITIVE_UNITS: usize = "pwd=x".len();

// Allow adjacent CJK text and list markers, but not a prefix inside an ASCII identifier.
macro_rules! credential {
    ($pattern:literal) => {
        concat!(r"(?:^|[^A-Za-z0-9_-]|(?:^|\s)-)", $pattern)
    };
}

const RULES: &[(SensitiveKind, &str)] = &[
    (
        SensitiveKind::PrivateKey,
        r"-----BEGIN (?:[A-Z0-9]+ )*(?:PRIVATE KEY(?: BLOCK)?|CERTIFICATE)-----",
    ),
    (
        SensitiveKind::Aws,
        credential!(r"(?:AKIA|ASIA)[A-Z0-9]{16}(?-u:\b)"),
    ),
    (
        SensitiveKind::GitHub,
        credential!(r"(?:gh[pousr]_|github_pat_)[A-Za-z0-9_]{20,}"),
    ),
    (SensitiveKind::OpenAi, credential!(r"sk-[A-Za-z0-9_-]{20,}")),
    (
        SensitiveKind::Slack,
        credential!(r"(?:xox[abcprs]-|xoxe\.(?:xox[bp]|xapp)-|xoxe-1-)[A-Za-z0-9-]{20,}"),
    ),
    (
        SensitiveKind::Jwt,
        credential!(r"eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+"),
    ),
    (
        SensitiveKind::Bearer,
        credential!(r"(?i)bearer[ \t]+[a-z0-9._~+/-]{8,}=*"),
    ),
    (
        SensitiveKind::ConnectionString,
        concat!(
            r"(?i)(?:[a-z][a-z0-9+.-]*://[^\s/:@]*:[^\s/@]+@|",
            // These keys begin with a word character. Consuming the left boundary
            // keeps Unicode word semantics without a slow Unicode look-around.
            r"(?:^|\W|_)(?:pwd|password|pgpassword|accountkey)\s*=\s*[^;\s]+|",
            r#""(?:pwd|password|accountkey)"\s*:\s*"[^"]+)"#,
        ),
    ),
];

pub fn detect_sensitive(text: &str) -> Option<SensitiveKind> {
    PrivacyRules::standard().detect(text)
}

fn has_bearer_token(text: &str) -> bool {
    const PROSE_WORDS: &[&str] = &[
        "authentication",
        "authorization",
        "certificate",
        "certificates",
        "debenture",
        "debentures",
        "document",
        "documents",
        "instrument",
        "instruments",
        "negotiable",
        "obligation",
        "obligations",
        "security",
        "securities",
    ];
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 6 < bytes.len() {
        if bytes[i..].len() >= 6 && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer") {
            let left_ok = i == 0 || {
                let prev = bytes[i - 1];
                if prev == b'-' {
                    i == 1 || bytes[i - 2].is_ascii_whitespace()
                } else {
                    !prev.is_ascii_alphanumeric() && prev != b'_'
                }
            };
            if left_ok {
                let mut j = i + 6;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if j > i + 6 {
                    let start = j;
                    while j < bytes.len()
                        && (bytes[j].is_ascii_alphanumeric()
                            || matches!(bytes[j], b'.' | b'_' | b'~' | b'+' | b'/' | b'-'))
                    {
                        j += 1;
                    }
                    let token_core = &text[start..j];
                    while j < bytes.len() && bytes[j] == b'=' {
                        j += 1;
                    }
                    if token_core.len() >= 8
                        && !PROSE_WORDS
                            .iter()
                            .any(|w| token_core.eq_ignore_ascii_case(w))
                    {
                        return true;
                    }
                }
            }
        }
        i += 1;
    }
    false
}

fn is_code_placeholder(value: &str) -> bool {
    let trimmed = value.trim_end_matches([',', ';', ')', ']', '}']);
    if trimmed.is_empty()
        || matches!(trimmed, "\"\"" | "''")
        || trimmed.eq_ignore_ascii_case("null")
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("nil")
        || trimmed.eq_ignore_ascii_case("undefined")
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("false")
    {
        return true;
    }
    // Reject obvious function calls such as `input.text()` or `os.getcwd()`.
    let stripped = value.trim_end_matches([';', ',']);
    if let Some((callee, rest)) = stripped.split_once('(')
        && rest.ends_with(')')
        && callee
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && callee
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':'))
    {
        return true;
    }
    false
}

fn has_connection_secret(text: &str) -> bool {
    static STRICT_CONN: LazyLock<Option<RegexSet>> = LazyLock::new(|| {
        RegexSet::new([
            r"(?i)[a-z][a-z0-9+.-]*://[^\s/:@]*:[^\s/@]+@",
            r#"(?i)"(?:pwd|password|accountkey)"\s*:\s*"[^"]+"#,
        ])
        .ok()
    });
    if STRICT_CONN.as_ref().is_some_and(|set| set.is_match(text)) {
        return true;
    }
    static ASSIGN: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:^|\W|_)(?:pwd|password|pgpassword|accountkey)\s*=\s*([^;\s]+)")
            .ok()
    });
    let Some(re) = ASSIGN.as_ref() else {
        return true;
    };
    re.captures_iter(text)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str()))
        .any(|val| !is_code_placeholder(val))
}

fn builtin(text: &str, options: &PrivacySettings) -> Option<SensitiveKind> {
    if text.len() < MIN_SENSITIVE_UNITS {
        return None;
    }
    static PATTERNS: LazyLock<Result<RegexSet, regex::Error>> =
        LazyLock::new(|| RegexSet::new(RULES.iter().map(|&(_, pattern)| pattern)));
    let Ok(patterns) = &*PATTERNS else {
        return Some(SensitiveKind::DetectorUnavailable);
    };
    for index in patterns.matches(text) {
        let kind = RULES[index].0;
        if !options.enabled(kind) {
            continue;
        }
        if kind == SensitiveKind::Bearer && !has_bearer_token(text) {
            continue;
        }
        if kind == SensitiveKind::ConnectionString && !has_connection_secret(text) {
            continue;
        }
        return Some(kind);
    }
    if !options.high_entropy {
        return None;
    }
    let separator = |c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '+' | '/');
    let mut variable = false;
    text.split_inclusive(separator)
        .any(|part| {
            let shell = variable;
            variable = part.ends_with('$');
            if part.len() < 32 {
                return false;
            }
            let token = part.trim_end_matches(separator);
            // Slash is also Base64. Require path context before testing components separately.
            let path = (shell && token.contains('/'))
                || ["/mnt/", "/usr/", "/home/", "/opt/", "/var/"]
                    .iter()
                    .any(|root| token.starts_with(root));
            if path {
                token.split('/').any(high_entropy)
            } else {
                high_entropy(token)
            }
        })
        .then_some(SensitiveKind::HighEntropy)
}

fn high_entropy(token: &str) -> bool {
    let len = token.len();
    if len < 32 {
        return false;
    }
    let mut counts = [0u32; 128];
    let mut distinct = 0u32;
    let mut all_hex = true;
    for b in token.bytes() {
        all_hex &= b.is_ascii_hexdigit();
        let slot = &mut counts[b as usize];
        if *slot == 0 {
            distinct += 1;
        }
        *slot += 1;
    }
    // Shannon entropy is strictly bounded above by log2(distinct):
    // log2(12) = 3.585 < 3.6 and log2(19) = 4.248 < 4.3.
    let (min_distinct, threshold) = if all_hex { (13, 3.6) } else { (20, 4.3) };
    if distinct < min_distinct {
        return false;
    }
    let inv = 1.0 / len as f64;
    let entropy: f64 = counts
        .into_iter()
        .filter(|&n| n != 0)
        .map(|n| {
            let p = f64::from(n) * inv;
            -p * p.log2()
        })
        .sum();
    entropy >= threshold
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_source_is_opt_in_and_never_bypasses_markers() {
        let mut policy = CapturePolicy::default();
        assert_eq!(policy.capture_delay("", &[]), Some(policy.debounce));
        assert_eq!(policy.capture_delay("", &[(HISTORY_FORMAT, Some(0))]), None);
        policy.blocked_apps.push("Äpp.exe".into());
        assert_eq!(policy.capture_delay("äpp.exe", &[]), None);
        policy.ignore_unknown_source = true;
        assert_eq!(policy.capture_delay("", &[]), None);
        assert_eq!(
            policy.capture_delay("example.exe", &[]),
            Some(policy.debounce)
        );
    }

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
            ("CanIncludeInClipboardHistory", Some(2)),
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
        let formats = [
            (0xc001, "Extra".into()),
            (0xc002, "HTML Format".into()),
            (8, "CF_DIB".into()),
            (1, "CF_TEXT".into()),
            (13, "CF_UNICODETEXT".into()),
            (0xc003, "unknown".into()),
            (0xc004, "PNG".into()),
            (15, "CF_HDROP".into()),
        ];
        let mut item = ClipItem::default();
        let mut reads = Vec::new();
        policy.capture_formats(&mut item, &formats, |id, limit| {
            reads.push((id, limit));
            let size = match id {
                8 => 7,
                13 => 6,
                0xc004 | 15 => 2,
                _ => panic!("format should not be requested"),
            };
            Some(vec![0; size])
        });
        assert_eq!(reads, [(8, 6), (0xc004, 6), (15, 6), (13, 6)]);
        assert_eq!(
            item.formats
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            ["CF_UNICODETEXT", "PNG", "CF_HDROP"]
        );
        assert_eq!(item.primary_kind, FormatKind::Files);

        let mut reads = Vec::new();
        policy.capture_formats(&mut ClipItem::default(), &formats[..2], |id, limit| {
            reads.push((id, limit));
            Some(vec![0; limit])
        });
        assert_eq!(reads, [(0xc002, 6), (0xc001, 4)]);
    }

    #[test]
    fn credential_prefixes_require_a_left_delimiter() {
        use crate::privacy::{SensitivePolicy, classify};
        let key = format!("sk-{}", "a".repeat(20));
        for command in [
            format!("EXE=ta{key}.exe"),
            format!("export PATH=/opt/ta{key}/bin:$PATH"),
            format!("my-sk-build-artifact-{}", "a".repeat(20)),
            format!("test-{key}"),
            format!("var_{key}"),
            format!("v2{key}"),
            format!("test-ghp_{}", "a".repeat(20)),
            format!("test-AKIA{}", "A".repeat(16)),
            format!("test-xoxb-{}", "a".repeat(20)),
            "test-eyJabc.def.ghi".into(),
        ] {
            assert_eq!(detect_sensitive(&command), None);
            assert!(classify(Box::new(ClipItem::text(&command)), SensitivePolicy::Skip).is_ok());
        }
    }

    #[test]
    fn credential_prefixes_after_non_ascii_text_and_list_markers_are_private() {
        use crate::privacy::{SensitivePolicy, classify};
        use SensitiveKind::*;

        let suffix = "a".repeat(20);
        for (token, kind) in [
            (format!("sk-{}", "A".repeat(20)), OpenAi),
            (format!("sk-{suffix}"), OpenAi),
            (format!("sk-proj-{}", "QATESTONLY2026".repeat(4)), OpenAi),
            (format!("ghp_{suffix}"), GitHub),
            (format!("gho_{suffix}"), GitHub),
            (format!("github_pat_{suffix}"), GitHub),
            (format!("AKIA{}", "A".repeat(16)), Aws),
            (format!("ASIA{}", "0".repeat(16)), Aws),
            (format!("xoxb-{suffix}"), Slack),
            (format!("xoxp-{suffix}"), Slack),
            (format!("xoxe.xoxb-1-{suffix}"), Slack),
            (format!("xoxe-1-{suffix}"), Slack),
            ("eyJabc.def.ghi".into(), Jwt),
            ("Bearer example-token".into(), Bearer),
        ] {
            for before in [
                "",
                "密钥",
                "密钥 ",
                "密钥：",
                "-",
                "  -",
                "\n-",
                "API_KEY=",
                "\"",
                "(",
                "[",
                "token:",
                " ",
            ] {
                let text = format!("{before}{token}{}", if before == "\"" { "\"" } else { "" });
                assert_eq!(
                    detect_sensitive(&text),
                    Some(kind),
                    "{kind:?} after {before:?}"
                );
                assert!(classify(Box::new(ClipItem::text(&text)), SensitivePolicy::Skip).is_err());
            }
        }
    }

    #[test]
    fn credentials_are_detected_in_context() {
        use SensitiveKind::*;
        for (text, kind) in [
            ("Authorization: bearer example-token", Bearer),
            (&format!("-----BEGIN {}-----", "PRIVATE KEY"), PrivateKey),
            (
                &format!("-----BEGIN {}-----", "OPENSSH PRIVATE KEY"),
                PrivateKey,
            ),
            (&format!("凭据：AKIA{}", "A".repeat(16)), Aws),
            (&format!("ASIA{}", "0".repeat(16)), Aws),
            (&format!("ghp_{}", "x".repeat(36)), GitHub),
            (&format!("github_pat_{}", "x_".repeat(14)), GitHub),
            (&format!("sk-proj-{}", "x".repeat(24)), OpenAi),
            (&format!("eyJ{}.payload.signature", "x".repeat(8)), Jwt),
            (
                &format!("postgresql://{}@localhost/db", "user:demo"),
                ConnectionString,
            ),
            ("Server=localhost;Pwd=example;", ConnectionString),
            (
                &format!("token={}", ('A'..='Z').chain('0'..='5').collect::<String>()),
                HighEntropy,
            ),
            (&"0123456789abcdef".repeat(2), HighEntropy),
        ] {
            assert_eq!(detect_sensitive(text), Some(kind));
        }
    }

    #[test]
    fn detects_private_key_blocks_and_password_assignments_in_configuration() {
        let armor = format!("-----BEGIN PGP {} BLOCK-----", "PRIVATE KEY");
        assert_eq!(detect_sensitive(&armor), Some(SensitiveKind::PrivateKey));
        for text in [
            "DB_PASSWORD=demo",
            "PGPASSWORD=demo",
            "MYSQL_PWD=demo",
            r#"{"password": "demo"}"#,
        ] {
            assert_eq!(
                detect_sensitive(text),
                Some(SensitiveKind::ConnectionString)
            );
        }
        assert_eq!(detect_sensitive("reset_password_button=true"), None);
        assert_eq!(detect_sensitive("password: help"), None);
    }

    #[test]
    fn assignment_boundaries_keep_unicode_word_semantics() {
        for prefix in ["", "_", "中_", "。", "\n", "😀", "字 "] {
            assert_eq!(
                detect_sensitive(&format!("{prefix}Pwd=x")),
                Some(SensitiveKind::ConnectionString)
            );
        }
        for prefix in ["中", "a", "1", "\u{301}", "Ω"] {
            assert_eq!(detect_sensitive(&format!("{prefix}Pwd=x")), None);
        }
    }

    #[test]
    fn browser_shell_commands_are_not_credentials() {
        for command in [
            r#"EXE="$(wslpath -w "$PWD/target/x86_64-pc-windows-msvc/release/dittors.exe")""#,
            r#"powershell.exe -NoProfile -Command "$d = Join-Path $env:TEMP 'sample'; New-Item $d""#,
            r#"export PATH="/mnt/c/ProgramFiles/PowerShell/7/bin:/usr/local/bin:$PATH""#,
            r#"export PATH="$PROJECT_ROOT/Artifacts/Windows/x86_64-pc-windows-msvc/bin:$PATH""#,
            "KEY=value",
        ] {
            assert_eq!(detect_sensitive(command), None, "{command}");
            assert!(
                crate::privacy::classify(
                    Box::new(ClipItem::text(command)),
                    crate::privacy::SensitivePolicy::Skip
                )
                .is_ok()
            );
        }
        let token = ('A'..='Z').chain('0'..='5').collect::<String>();
        for command in [
            format!("KEY={token}"),
            format!("curl /api/keys/{token}/get"),
        ] {
            assert_eq!(detect_sensitive(&command), Some(SensitiveKind::HighEntropy));
        }
    }

    #[test]
    fn anonymous_slash_tokens_are_not_shell_paths() {
        for token in [
            "/g9pBExM7QaZ/AFtKvcr3+2YzX8ujR4nL",
            "ACD/9pBExM7QaZ/AFtKvcr3+2YzX8ujR4nL",
        ] {
            assert_eq!(detect_sensitive(token), Some(SensitiveKind::HighEntropy));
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
            "bearer of bad news",
            "ring bearer at the wedding",
            "standard bearer for Rust",
            "bearer token authentication",
            "Bearer authentication",
            "let password = input.text();",
            "password = \"\"",
            "password = None",
            "pwd = os.getcwd()",
        ] {
            assert_eq!(detect_sensitive(text), None, "{text}");
        }
    }
}
