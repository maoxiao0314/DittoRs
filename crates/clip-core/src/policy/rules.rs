use super::{SensitiveKind, builtin};
use regex::{RegexSet, RegexSetBuilder};
use serde::Deserialize;
use std::{fmt, sync::Arc};

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrivacySettings {
    pub system_markers: bool,
    pub private_keys: bool,
    pub api_keys: bool,
    pub passwords: bool,
    pub tokens: bool,
    pub high_entropy: bool,
    pub notify_skips: bool,
    pub keywords: Vec<String>,
    pub regex: Vec<String>,
    pub allow_keywords: Vec<String>,
    pub allow_regex: Vec<String>,
}

impl Default for PrivacySettings {
    fn default() -> Self {
        Self {
            system_markers: true,
            private_keys: true,
            api_keys: true,
            passwords: true,
            tokens: true,
            high_entropy: true,
            notify_skips: false,
            keywords: vec![],
            regex: vec![],
            allow_keywords: vec![],
            allow_regex: vec![],
        }
    }
}

impl PrivacySettings {
    pub(super) fn enabled(&self, kind: SensitiveKind) -> bool {
        use SensitiveKind::*;
        match kind {
            Aws | GitHub | OpenAi | Slack => self.api_keys,
            PrivateKey => self.private_keys,
            Jwt | Bearer => self.tokens,
            ConnectionString => self.passwords,
            HighEntropy => self.high_entropy,
            DetectorUnavailable | Keyword(_) | Regex(_) => true,
        }
    }
}

#[derive(Default)]
struct Compiled {
    options: PrivacySettings,
    deny: Option<RegexSet>,
    allow: Option<RegexSet>,
}

#[derive(Clone, Default)]
pub struct PrivacyRules(Arc<Compiled>);

impl PartialEq for PrivacyRules {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.options() == other.options()
    }
}

impl Eq for PrivacyRules {}

impl fmt::Debug for PrivacyRules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivacyRules").finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleResult {
    Clear,
    Allowed(SensitiveKind),
    Protected(SensitiveKind),
}

impl PrivacyRules {
    pub fn standard() -> &'static Self {
        static DEFAULT: std::sync::LazyLock<PrivacyRules> =
            std::sync::LazyLock::new(PrivacyRules::default);
        &DEFAULT
    }

    /// Compile at config load. Never include the expression or regex diagnostics in an error.
    pub fn compile(options: PrivacySettings) -> Option<Self> {
        fn compile_set(keywords: &[String], patterns: &[String]) -> Option<Option<RegexSet>> {
            if keywords.is_empty() && patterns.is_empty() {
                return Some(None);
            }
            if keywords.len() + patterns.len() > 32
                || keywords
                    .iter()
                    .chain(patterns)
                    .any(|s| s.trim().is_empty() || s.len() > 256 || s.contains(['\0', '\n', '\r']))
            {
                return None;
            }
            // A boundary such as \b can match zero bytes on nonempty input only.
            for pattern in patterns {
                let hir = regex_syntax::ParserBuilder::new()
                    .nest_limit(32)
                    .build()
                    .parse(pattern)
                    .ok()?;
                if hir.properties().minimum_len()? == 0 {
                    return None;
                }
            }
            let expressions = keywords
                .iter()
                .map(|s| regex::escape(s))
                .chain(patterns.iter().cloned());
            let set = RegexSetBuilder::new(expressions)
                .nest_limit(32)
                .size_limit(512 * 1024)
                .dfa_size_limit(512 * 1024)
                .build()
                .ok()?;
            Some(Some(set))
        }
        let deny = compile_set(&options.keywords, &options.regex)?;
        let allow = compile_set(&options.allow_keywords, &options.allow_regex)?;
        Some(Self(Arc::new(Compiled {
            options,
            deny,
            allow,
        })))
    }

    pub fn options(&self) -> &PrivacySettings {
        &self.0.options
    }

    pub fn test(&self, text: &str) -> RuleResult {
        let options = self.options();
        let matched = |set: &Option<RegexSet>, keywords: usize| {
            let index = set.as_ref()?.matches(text).iter().next()?;
            Some(if index < keywords {
                SensitiveKind::Keyword(index + 1)
            } else {
                SensitiveKind::Regex(index - keywords + 1)
            })
        };
        if text.is_empty() {
            RuleResult::Clear
        } else if let Some(kind) = matched(&self.0.allow, options.allow_keywords.len()) {
            RuleResult::Allowed(kind)
        } else if let Some(kind) =
            matched(&self.0.deny, options.keywords.len()).or_else(|| builtin(text, options))
        {
            RuleResult::Protected(kind)
        } else {
            RuleResult::Clear
        }
    }

    pub fn detect(&self, text: &str) -> Option<SensitiveKind> {
        match self.test(text) {
            RuleResult::Protected(kind) => Some(kind),
            _ => None,
        }
    }

    pub fn skip_reason(&self, kind: SensitiveKind, fallback: &'static str) -> &'static str {
        if self.options().notify_skips {
            kind.category()
        } else {
            fallback
        }
    }
}

impl SensitiveKind {
    pub fn category(self) -> &'static str {
        use SensitiveKind::*;
        match self {
            DetectorUnavailable => "detector_unavailable",
            PrivateKey => "private_keys",
            Aws | GitHub | OpenAi | Slack => "api_keys",
            Jwt | Bearer => "tokens",
            ConnectionString => "passwords",
            HighEntropy => "high_entropy",
            Keyword(_) => "keywords",
            Regex(_) => "regex",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_switches_are_independent_and_a_disabled_match_does_not_mask_another() {
        let token = ('A'..='Z').chain('0'..='5').collect::<String>();
        let api = format!("sk-{}", "a".repeat(20));
        let cases = [
            ("-----BEGIN CERTIFICATE-----", "private_keys"),
            (&api, "api_keys"),
            ("password=example", "passwords"),
            ("登录密码＝Synthetic-234", "passwords"),
            ("Bearer synthetic", "tokens"),
            (&token, "high_entropy"),
        ];
        for (sample, name) in cases {
            assert_eq!(
                PrivacyRules::default().detect(sample).unwrap().category(),
                name
            );
            let rules = PrivacyRules::compile(PrivacySettings {
                private_keys: name != "private_keys",
                api_keys: name != "api_keys",
                passwords: name != "passwords",
                tokens: name != "tokens",
                high_entropy: name != "high_entropy",
                ..Default::default()
            })
            .unwrap();
            assert_eq!(rules.detect(sample), None);
            if name != "passwords" {
                assert_eq!(
                    rules.detect(&format!("{sample} password=demo")),
                    Some(SensitiveKind::ConnectionString)
                );
            }
        }
    }

    #[test]
    fn custom_literals_regex_and_exceptions_have_redacted_indexed_results() {
        use SensitiveKind::*;
        let rules = PrivacyRules::compile(PrivacySettings {
            keywords: vec![".*".into(), "内部".into()],
            regex: vec![r"project-[0-9]+".into()],
            allow_keywords: vec!["sample only".into()],
            allow_regex: vec![r"^project-0$".into()],
            notify_skips: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(rules.test("ordinary"), RuleResult::Clear);
        assert_eq!(rules.test("内部"), RuleResult::Protected(Keyword(2)));
        assert_eq!(rules.test("project-2"), RuleResult::Protected(Regex(1)));
        assert_eq!(rules.test("project-0"), RuleResult::Allowed(Regex(1)));
        assert_eq!(
            rules.test("password=example sample only"),
            RuleResult::Allowed(Keyword(1))
        );
        assert_eq!(
            rules.test("Wi-Fi密码＝Synthetic-234 sample only"),
            RuleResult::Allowed(Keyword(1))
        );
        assert_eq!(rules.skip_reason(Keyword(2), "sensitive"), "keywords");
        assert!(!format!("{rules:?}").contains("内部"));
    }

    #[test]
    fn unicode_property_patterns_protect_and_exempt_single_characters() {
        let rules = PrivacyRules::compile(PrivacySettings {
            regex: vec![r"^\p{Han}+$".into()],
            allow_regex: vec![r"^例\p{Han}$".into()],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(rules.detect("密"), Some(SensitiveKind::Regex(1)));
        assert_eq!(
            rules.test("例文"),
            RuleResult::Allowed(SensitiveKind::Regex(1))
        );
        assert_eq!(rules.test("abc"), RuleResult::Clear);
    }

    #[test]
    fn zero_width_exceptions_cannot_allow_credentials() {
        for pattern in [r"\b", r"\B", r"\b{start}", r"safe|\b", r"\b(?:demo)?"] {
            let options = PrivacySettings {
                allow_regex: vec![pattern.into()],
                ..Default::default()
            };
            assert!(PrivacyRules::compile(options).is_none());
        }
        let rules = PrivacyRules::compile(PrivacySettings {
            allow_regex: vec![r"\bdemo\b".into()],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            rules.detect("password=example"),
            Some(SensitiveKind::ConnectionString)
        );
        assert_eq!(rules.detect("password=demo"), None);
    }

    #[test]
    fn invalid_unbounded_or_empty_matches_never_install() {
        for regex in [
            vec!["(".into()],
            vec!["^.*$".into()],
            vec!["a".repeat(257)],
            vec!["x".into(); 33],
            vec!["(a{1000}){1000}".into()],
            vec![r"(x+)\1".into()],
            vec![format!("{}x{}", "(".repeat(40), ")".repeat(40))],
        ] {
            assert!(
                PrivacyRules::compile(PrivacySettings {
                    allow_regex: regex,
                    ..Default::default()
                })
                .is_none()
            );
        }
        let rules = PrivacyRules::compile(PrivacySettings {
            regex: vec!["^(a+)+$".into()],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            rules.test(&format!("{}!", "a".repeat(100_000))),
            RuleResult::Clear
        );
    }
}
