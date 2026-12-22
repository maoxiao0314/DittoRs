use crate::model::FormatKind;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Text(String),
    Kind(FormatKind),
    App(String),
    Group(String),
    Pin(bool),
    Ocr(String),
    File(String),
}

/// All terms must match. A quoted value is a single substring.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Query {
    pub terms: Vec<Term>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum QueryError {
    #[error("missing closing double quote")]
    UnclosedQuote,
    #[error("invalid or missing value for {0}:")]
    InvalidValue(String),
    #[error("NUL is not allowed in a search term")]
    Nul,
}

impl Query {
    pub fn parse(input: &str) -> Result<Self, QueryError> {
        if input.contains('\0') {
            return Err(QueryError::Nul);
        }
        let mut terms = Vec::new();
        let mut chars = input.chars().peekable();
        while let Some(first) = chars.next() {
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
            while let Some(c) = chars.next() {
                match c {
                    '"' if quoted && chars.peek() == Some(&'"') => {
                        chars.next();
                        token.push('"');
                    }
                    '"' if quoted || token.ends_with(':') => quoted = !quoted,
                    c if !quoted && c.is_whitespace() => break,
                    _ => token.push(c),
                }
            }
            if quoted {
                return Err(QueryError::UnclosedQuote);
            }
            if !token.is_empty() {
                terms.push(if literal {
                    Term::Text(token)
                } else {
                    parse_term(token)?
                });
            }
        }
        Ok(Self { terms })
    }
}

fn parse_term(token: String) -> Result<Term, QueryError> {
    let Some((key, value)) = token.split_once(':') else {
        return Ok(Term::Text(token));
    };
    let invalid = || QueryError::InvalidValue(key.into());
    let term = match key.to_ascii_lowercase().as_str() {
        "type" => Term::Kind(match value.to_ascii_lowercase().as_str() {
            "text" => FormatKind::Text,
            "html" => FormatKind::Html,
            "rtf" => FormatKind::Rtf,
            "img" | "image" => FormatKind::Image,
            "file" | "files" => FormatKind::Files,
            "custom" => FormatKind::Custom,
            _ => return Err(invalid()),
        }),
        "pin" => Term::Pin(value.to_ascii_lowercase().parse().map_err(|_| invalid())?),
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
        assert!(Query::parse("  \"\" ").unwrap().terms.is_empty());
    }

    #[test]
    fn rejects_invalid_filters_and_unterminated_phrases() {
        for bad in ["app:", "pin:maybe", "type:video", "ocr:\" \""] {
            assert!(matches!(
                Query::parse(bad),
                Err(QueryError::InvalidValue(_))
            ));
        }
        assert_eq!(Query::parse("\"a"), Err(QueryError::UnclosedQuote));
        assert_eq!(Query::parse("a\0b"), Err(QueryError::Nul));
    }
}
