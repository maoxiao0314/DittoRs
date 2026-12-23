//! Preview-only SQL tokens. Ranges refer to original UTF-8 bytes, including multiline literals.
use std::{ops::Range, str::Chars};

fn consume(chars: &mut Chars<'_>, predicate: impl Fn(char) -> bool) {
    while chars.as_str().starts_with(&predicate) {
        chars.next();
    }
}

fn quoted(chars: &mut Chars<'_>, end: char) {
    while chars.any(|ch| ch == end) {
        if !chars.as_str().starts_with(end) {
            break;
        }
        chars.next(); // doubled delimiter
    }
}

fn word_style(word: &str, next: &str) -> &'static str {
    match word.to_ascii_lowercase().as_str() {
        "select" | "insert" | "delete" | "update" | "set" | "values" | "into" | "from"
        | "where" | "distinct" | "group" | "by" | "having" | "order" | "asc" | "desc" | "limit"
        | "offset" | "with" | "recursive" | "as" | "union" | "all" | "except" | "intersect"
        | "join" | "left" | "right" | "inner" | "outer" | "full" | "cross" | "on" | "using"
        | "in" | "is" | "not" | "like" | "between" | "exists" | "and" | "or" | "case" | "when"
        | "then" | "else" | "end" | "over" | "partition" | "create" | "alter" | "drop"
        | "table" | "view" | "index" | "unique" | "primary" | "key" | "foreign" | "references"
        | "default" | "check" | "constraint" | "if" | "returning" | "begin" | "commit"
        | "rollback" | "transaction" => "keyword",
        "true" | "false" | "null" => "constant",
        "int" | "integer" | "varchar" | "text" | "real" | "float" | "double" | "numeric"
        | "blob" | "bigint" | "decimal" | "date" | "timestamp" | "boolean" => "type",
        _ if next.trim_start().starts_with('(') => "function",
        _ => "variable",
    }
}

pub(super) fn tokens(text: &str) -> impl Iterator<Item = (Range<usize>, &'static str)> {
    let mut chars = text.chars();
    std::iter::from_fn(move || {
        loop {
            let start = text.len() - chars.as_str().len();
            let first = chars.next()?;
            let rest = chars.as_str();
            let style = match first {
                '-' if rest.starts_with('-') => {
                    consume(&mut chars, |c| c != '\n' && c != '\r');
                    "comment"
                }
                '/' if rest.starts_with('*') => {
                    chars = rest[1..]
                        .split_once("*/")
                        .map_or("", |(_, end)| end)
                        .chars();
                    "comment"
                }
                '\'' | '"' | '`' | '[' => {
                    quoted(&mut chars, if first == '[' { ']' } else { first });
                    if first == '\'' { "string" } else { "variable" }
                }
                '0' if rest.starts_with(['x', 'X']) => {
                    chars.next();
                    consume(&mut chars, |c| c.is_ascii_hexdigit());
                    "number"
                }
                '0'..='9' | '.'
                    if first != '.' || rest.starts_with(|c: char| c.is_ascii_digit()) =>
                {
                    consume(&mut chars, |c| c.is_ascii_digit());
                    if first != '.' && chars.as_str().starts_with('.') {
                        chars.next();
                        consume(&mut chars, |c| c.is_ascii_digit());
                    }
                    if chars.as_str().starts_with(['e', 'E']) {
                        chars.next();
                        if chars.as_str().starts_with(['+', '-']) {
                            chars.next();
                        }
                        consume(&mut chars, |c| c.is_ascii_digit());
                    }
                    "number"
                }
                _ if first == '_' || first.is_alphabetic() => {
                    consume(&mut chars, |c| {
                        c.is_alphanumeric() || matches!(c, '_' | '$')
                    });
                    word_style(
                        &text[start..text.len() - chars.as_str().len()],
                        chars.as_str(),
                    )
                }
                _ => continue,
            };
            return Some((start..text.len() - chars.as_str().len(), style));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::tokens;

    #[test]
    fn sql_tokens_keep_utf8_boundaries_quotes_comments_and_numbers() {
        let sql = "SeLeCt count (名字), 'it''s -- 2', \"a\"\"b\", [id], `路`, 0xFF, .5, 1.2e-3 -- 注释\r\nFROM 记录 /* where\n */ WHERE id IS NULL";
        let actual: Vec<_> = tokens(sql)
            .map(|(range, style)| (&sql[range], style))
            .collect();
        assert_eq!(
            actual,
            [
                ("SeLeCt", "keyword"),
                ("count", "function"),
                ("名字", "variable"),
                ("'it''s -- 2'", "string"),
                ("\"a\"\"b\"", "variable"),
                ("[id]", "variable"),
                ("`路`", "variable"),
                ("0xFF", "number"),
                (".5", "number"),
                ("1.2e-3", "number"),
                ("-- 注释", "comment"),
                ("FROM", "keyword"),
                ("记录", "variable"),
                ("/* where\n */", "comment"),
                ("WHERE", "keyword"),
                ("id", "variable"),
                ("IS", "keyword"),
                ("NULL", "constant"),
            ]
        );
    }

    #[test]
    fn incomplete_literals_and_comments_end_at_the_clip_boundary() {
        for s in ["'截断", "/* incomplete", "-- end", "[unterminated", "'🦀''"] {
            let spans = tokens(s).collect::<Vec<_>>();
            assert_eq!(spans.len(), 1);
            assert_eq!(spans[0].0, 0..s.len());
        }
    }
}
