use crate::model::FormatKind;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Text(String),
    Kind(FormatKind),
    Link,
    Code,
    App(String),
    Group(String),
    Pin(bool),
    Keep(bool),
    Note(String),
    Alias(String),
    Ocr(String),
    File(String),
}

impl Term {
    pub fn type_name(&self) -> Option<&'static str> {
        match self {
            Self::Kind(kind) => Some(kind.as_str()),
            Self::Link => Some("link"),
            Self::Code => Some("code"),
            _ => None,
        }
    }
}

pub fn is_link(text: &str) -> bool {
    let text = text.trim_start();
    ["http://", "https://"].iter().any(|scheme| {
        text.split_at_checked(scheme.len())
            .is_some_and(|(head, rest)| {
                head.eq_ignore_ascii_case(scheme) && rest.starts_with(|c: char| !c.is_whitespace())
            })
    })
}

pub fn is_command(text: &str) -> bool {
    matches!(
        text.split_ascii_whitespace().next(),
        Some("cargo" | "git" | "npm" | "pwsh" | "rustup" | "docker" | "pip")
    )
}

pub fn is_code(text: &str) -> bool {
    let text = text.trim_start();
    // Only an arrow can mark a non-ASCII first token as code. All other
    // markers (including comment lines to skip) start with ASCII.
    if text.as_bytes().first().is_some_and(|b| !b.is_ascii()) {
        return text.contains("=>");
    }
    !is_link(text)
        && (text.starts_with('{')
            || text.starts_with("[{")
            || is_command(text)
            || snippet_language(text).is_some())
}

pub fn snippet_language(start: &str) -> Option<&'static str> {
    let first = start
        .lines()
        .take(12)
        .map(str::trim_start)
        .find(|s| !s.is_empty() && !s.starts_with("//") && !s.starts_with("# "))
        .unwrap_or(start);
    // All recognized keywords fit in eight ASCII bytes. A long token can
    // still contain an arrow or start with a call, so keep the fallbacks.
    let word = first.split_whitespace().next()?;
    let mut buf = [0; 8];
    let prefix = if let Some(bytes) = buf.get_mut(..word.len()) {
        bytes.copy_from_slice(word.as_bytes());
        bytes.make_ascii_lowercase();
        std::str::from_utf8(bytes).ok()?
    } else {
        ""
    };
    match prefix {
        "use" | "mod" | "fn" | "impl" | "pub" | "struct" | "enum" | "trait" | "let"
            if !first.contains("=>") =>
        {
            Some("rust")
        }
        "def" | "class" | "from" | "import" | "print" | "elif" => Some("python"),
        "export" | "var" | "let" | "const" | "function" | "document" | "async" => {
            Some("javascript")
        }
        "select" | "with" | "insert" | "update" | "create" | "delete" | "alter" | "drop" => {
            Some("sql")
        }
        _ if start.starts_with("print(") || start.starts_with("#!/usr/bin/env python") => {
            Some("python")
        }
        _ if start.starts_with("console.") || start.contains("=>") => Some("javascript"),
        _ if start.starts_with("#[") || start.starts_with("println!(") => Some("rust"),
        _ => None,
    }
}

/// All terms must match. A quoted value is a single substring.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Query {
    pub terms: Vec<Term>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum QueryError {
    #[error("{}", crate::i18n::missing_quote())]
    UnclosedQuote,
    #[error("{}", crate::i18n::invalid_filter(.0))]
    InvalidValue(String),
    #[error("{}", crate::i18n::invalid_query())]
    Nul,
}

impl Query {
    pub fn parse(input: &str) -> Result<Self, QueryError> {
        let mut terms = Vec::new();
        Self::visit(input, |_, term| terms.push(term))?;
        Ok(Self { terms })
    }

    /// Keep the original spelling, quotes and whitespace of the other terms.
    pub fn remove_term(input: &str, index: usize) -> Result<String, QueryError> {
        Self::without(input, |i, _| i == index)
    }

    pub fn without_types(input: &str) -> Result<String, QueryError> {
        Self::without(input, |_, term| term.type_name().is_some())
    }

    pub fn without_pins(input: &str) -> Result<String, QueryError> {
        Self::without(input, |_, term| matches!(term, Term::Pin(_)))
    }

    pub fn toggle_pinned(input: &str) -> Result<String, QueryError> {
        let mut pinned = false;
        let mut result = Self::without(input, |_, term| {
            pinned |= matches!(term, Term::Pin(true));
            matches!(term, Term::Pin(_))
        })?;
        if !pinned {
            if !result.is_empty() {
                result.push(' ');
            }
            result.push_str("pin:true");
        }
        Ok(result)
    }

    fn without(
        input: &str,
        mut remove: impl FnMut(usize, Term) -> bool,
    ) -> Result<String, QueryError> {
        let mut result = String::new();
        let mut from = 0;
        let mut position = 0;
        Self::visit(input, |span, term| {
            if remove(position, term) {
                result.push_str(&input[from..span.start]);
                from = span.end;
            }
            position += 1;
        })?;
        result.push_str(&input[from..]);
        Ok(result.trim().to_owned())
    }

    fn visit(
        input: &str,
        mut emit: impl FnMut(std::ops::Range<usize>, Term),
    ) -> Result<(), QueryError> {
        if input.contains('\0') {
            return Err(QueryError::Nul);
        }
        let mut chars = input.char_indices().peekable();
        while let Some((start, first)) = chars.next() {
            if first.is_whitespace() {
                continue;
            }
            let literal = first == '"';
            let mut quoted = literal;
            let mut token = if literal {
                String::new()
            } else {
                first.to_string()
            };
            while let Some((_, c)) = chars.next() {
                match c {
                    '"' if quoted && chars.peek().is_some_and(|(_, c)| *c == '"') => {
                        chars.next();
                        token.push('"');
                    }
                    '"' if quoted => {
                        quoted = false;
                        // Stop at the closing quote if another token starts immediately.
                        if chars.peek().is_some_and(|(_, next)| !next.is_whitespace()) {
                            break;
                        }
                    }
                    '"' if token.ends_with(':') => quoted = true,
                    c if !quoted && c.is_whitespace() => break,
                    _ => token.push(c),
                }
            }
            if quoted {
                return Err(QueryError::UnclosedQuote);
            }
            if !token.is_empty() {
                let end = chars.peek().map_or(input.len(), |(i, _)| *i);
                emit(
                    start..end,
                    if literal {
                        Term::Text(token)
                    } else {
                        parse_term(token)?
                    },
                );
            }
        }
        Ok(())
    }
}

fn parse_term(token: String) -> Result<Term, QueryError> {
    let Some((key, value)) = token.split_once(':') else {
        return Ok(Term::Text(token));
    };
    let invalid = || QueryError::InvalidValue(key.into());
    let boolean = || value.to_ascii_lowercase().parse().map_err(|_| invalid());
    let term = match key.to_ascii_lowercase().as_str() {
        "type" => match value.to_ascii_lowercase().as_str() {
            "link" | "url" => Term::Link,
            "code" => Term::Code,
            "text" => Term::Kind(FormatKind::Text),
            "html" => Term::Kind(FormatKind::Html),
            "rtf" => Term::Kind(FormatKind::Rtf),
            "img" | "image" => Term::Kind(FormatKind::Image),
            "file" | "files" => Term::Kind(FormatKind::Files),
            "custom" => Term::Kind(FormatKind::Custom),
            _ => return Err(invalid()),
        },
        "pin" => Term::Pin(boolean()?),
        "keep" => Term::Keep(boolean()?),
        "note" => Term::Note(value.into()),
        "alias" => Term::Alias(value.into()),
        "app" => Term::App(value.into()),
        "group" => Term::Group(value.into()),
        "ocr" => Term::Ocr(value.into()),
        "file" => Term::File(value.into()),
        _ => return Ok(Term::Text(token)),
    };
    if value.trim().is_empty() {
        return Err(invalid());
    }
    Ok(term)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_switch_preserves_quoted_literals_and_removes_all_real_types() {
        let source = r#""type:code" type:URL group:"a b" type:img pin:true"#;
        let terms = Query::parse(source).unwrap().terms;
        assert_eq!(terms[1], Term::Link);
        assert_eq!(terms[3].type_name(), Some("image"));
        let base = Query::without_types(source).unwrap();
        assert_eq!(base, r#""type:code" group:"a b" pin:true"#);
        assert_eq!(
            Query::parse("type:code TYPE:link").unwrap().terms,
            [Term::Code, Term::Link]
        );
        assert!(Query::without_types("group:\"unfinished").is_err());
    }

    #[test]
    fn link_and_code_classifiers_distinguish_payloads_and_prose() {
        assert!(is_link("  HTTPS://example.test/path"));
        assert!(!is_link("https://"));
        assert!(!is_link("see https://example.test"));
        for code in [
            "fn main() {}",
            "SELECT * FROM clips",
            "const x = 3",
            r#"{"a":1}"#,
            "[{",
            "print('a')",
            "cargo build",
            "// source\npub fn demo()",
        ] {
            assert!(is_code(code), "{code}");
        }
        assert!(!is_code("https://example.test/?q=>"));
        assert!(!is_code("ordinary notes"));
    }

    #[test]
    fn classifiers_preserve_comments_arrows_and_word_boundaries() {
        for text in ["\u{3000}hTtP://站点", "HtTpS://url?=>", "http://😊"] {
            assert!(is_link(text));
            assert!(!is_code(text));
        }
        for text in [
            "htTPs://\u{2003}url",
            "http://",
            "httpSx://host",
            "http:/x",
            "中文",
        ] {
            assert!(!is_link(text));
        }
        for (text, language) in [
            ("// comment\n  FuNcTiOn\u{2003}x", Some("javascript")),
            ("# lang\nDoCuMeNt", Some("javascript")),
            ("   待办\nfn example()", None),
            ("中文\n() => 1", Some("javascript")),
            ("  \u{3000}lET x = () => 1", Some("javascript")),
            ("// 中文\nFn main()", Some("rust")),
            (
                "// line 1\n  // indented comment\nfn main() {}",
                Some("rust"),
            ),
            ("SELECT中文", None),
            ("SELECT\u{3000}中文", Some("sql")),
            ("#!/usr/bin/env python", Some("python")),
        ] {
            assert_eq!(snippet_language(text), language, "{text}");
            assert_eq!(is_code(text), language.is_some(), "{text}");
        }
        assert!(!is_code(&"a".repeat(2000)));
    }

    #[test]
    fn pinned_toggle_keeps_quoted_literals_and_replaces_contradictory_pins() {
        let base = r#""pin:true" group:"Dev Ops" note:草稿"#;
        let pinned = format!("{base} pin:true");
        assert_eq!(
            Query::without_pins(&format!("{pinned} pin:false")).unwrap(),
            base
        );
        assert_eq!(Query::toggle_pinned(base).unwrap(), pinned);
        assert_eq!(Query::toggle_pinned(&pinned).unwrap(), base);
        assert_eq!(
            Query::toggle_pinned("pin:false pin:false").unwrap(),
            "pin:true"
        );
        assert_eq!(Query::toggle_pinned("pin:true pin:false").unwrap(), "");
        assert!(Query::toggle_pinned(r#"note:"a"#).is_err());
    }

    #[test]
    fn removing_one_chip_preserves_literals_quoted_groups_and_duplicate_filters() {
        let input = r#""pin:true" type:img group:"中 文""组" pin:true pin:true"#;
        let removed = Query::remove_term(input, 2).unwrap();
        assert_eq!(removed, r#""pin:true" type:img pin:true pin:true"#);
        assert_eq!(
            Query::remove_term(&removed, 3).unwrap(),
            r#""pin:true" type:img pin:true"#
        );
        assert_eq!(Query::remove_term("   type:text 搜索", 0).unwrap(), "搜索");
        assert_eq!(Query::remove_term("pin:false", 0).unwrap(), "");
        assert!(Query::remove_term("group:\"未完成", 0).is_err());
    }

    #[test]
    fn phrases_and_filters_preserve_unicode_and_paths() {
        let query = Query::parse(r#"  中文 "a ""quoted"" word" type:img APP:Code group:"Dev Ops" pin:True ocr:报错 file:C:\lib.rs "#).unwrap();
        assert_eq!(
            query.terms,
            [
                Term::Text("中文".into()),
                Term::Text("a \"quoted\" word".into()),
                Term::Kind(FormatKind::Image),
                Term::App("Code".into()),
                Term::Group("Dev Ops".into()),
                Term::Pin(true),
                Term::Ocr("报错".into()),
                Term::File(r"C:\lib.rs".into()),
            ]
        );
    }

    #[test]
    fn format_names_round_trip_and_unknown_prefixes_stay_literal() {
        use FormatKind::*;
        for kind in [Text, Html, Rtf, Image, Files, Custom] {
            assert_eq!(
                Query::parse(&format!("type:{}", kind.as_str()))
                    .unwrap()
                    .terms,
                [Term::Kind(kind)]
            );
        }
        assert_eq!(
            Query::parse(r#"https://a.b "pin:true" pin:false type:file"#)
                .unwrap()
                .terms,
            [
                Term::Text("https://a.b".into()),
                Term::Text("pin:true".into()),
                Term::Pin(false),
                Term::Kind(Files),
            ]
        );
        assert_eq!(
            Query::parse(r#"group:"a b"pin:true"#).unwrap().terms,
            [Term::Group("a b".into()), Term::Pin(true)]
        );
        assert!(Query::parse("  \"\" ").unwrap().terms.is_empty());
    }

    #[test]
    fn rejects_invalid_filters_and_unterminated_phrases() {
        for bad in [
            "app:",
            "pin:maybe",
            "type:video",
            "ocr:\" \"",
            "keep:1",
            "alias:",
            "note:\" \"",
        ] {
            assert!(matches!(
                Query::parse(bad),
                Err(QueryError::InvalidValue(_))
            ));
        }
        assert_eq!(Query::parse("\"a"), Err(QueryError::UnclosedQuote));
        assert_eq!(Query::parse("a\0b"), Err(QueryError::Nul));
    }
}

#[cfg(test)]
#[path = "query_fuzz_tests.rs"]
mod fuzz_tests;
