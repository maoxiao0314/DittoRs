//! Preview-only tokens. Ranges refer to original UTF-8 bytes, including multiline literals.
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

fn sql_word(word: &str, next: &str) -> &'static str {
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

fn code_word(lang: &str, word: &str, next: &str) -> &'static str {
    let keywords: &[&str] = match lang {
        "rust" => &[
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
            "extern", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move",
            "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait",
            "type", "unsafe", "use", "where", "while",
        ],
        "python" => &[
            "and", "as", "assert", "async", "await", "break", "case", "class", "continue", "def",
            "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
            "in", "is", "lambda", "match", "nonlocal", "not", "or", "pass", "raise", "return",
            "try", "while", "with", "yield",
        ],
        "javascript" => &[
            "as",
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "debugger",
            "default",
            "delete",
            "do",
            "else",
            "export",
            "extends",
            "finally",
            "for",
            "from",
            "function",
            "if",
            "import",
            "in",
            "instanceof",
            "let",
            "new",
            "of",
            "return",
            "static",
            "super",
            "switch",
            "this",
            "throw",
            "try",
            "typeof",
            "var",
            "void",
            "while",
            "with",
            "yield",
        ],
        _ => &[],
    };
    match word {
        "null" | "true" | "false" | "True" | "False" | "None" | "undefined" => "constant",
        _ if keywords.contains(&word) => "keyword",
        "bool" | "int" | "str" | "float" | "char" | "usize" | "isize" | "i8" | "i16" | "i32"
        | "i64" | "i128" | "u8" | "u16" | "u32" | "u64" | "u128" | "f32" | "f64" => "type",
        _ if next.trim_start().starts_with(['(', '!']) => "function",
        _ if word.starts_with(char::is_uppercase) => "type",
        _ => "variable",
    }
}

fn string_literal(chars: &mut Chars<'_>, quote: char, python: bool) {
    let pair = if quote == '"' { "\"\"" } else { "''" };
    let triple = python && chars.as_str().starts_with(pair);
    if triple {
        chars.nth(1);
    }
    while let Some(c) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == quote {
            if !triple {
                break;
            }
            if chars.as_str().starts_with(pair) {
                chars.nth(1);
                break;
            }
        }
    }
}

fn block_comment(chars: &mut Chars<'_>, nested: bool) {
    chars.next();
    let mut depth = 1;
    while let Some(c) = chars.next() {
        if c == '*' && chars.as_str().starts_with('/') {
            chars.next();
            depth -= 1;
            if depth == 0 {
                break;
            }
        } else if nested && c == '/' && chars.as_str().starts_with('*') {
            chars.next();
            depth += 1;
        }
    }
}

pub(super) fn tokens(
    text: &str,
    lang: &'static str,
) -> impl Iterator<Item = (Range<usize>, &'static str)> {
    let mut chars = text.chars();
    let sql = lang == "sql";
    let python = lang == "python";
    let rust = lang == "rust";
    let js = lang == "javascript";
    std::iter::from_fn(move || {
        loop {
            let start = text.len() - chars.as_str().len();
            let first = chars.next()?;
            let rest = chars.as_str();
            let style = match first {
                _ if (sql && first == '-' && rest.starts_with('-'))
                    || (python && first == '#')
                    || ((rust || js) && first == '/' && rest.starts_with('/')) =>
                {
                    consume(&mut chars, |c| c != '\n' && c != '\r');
                    "comment"
                }
                '/' if !python && rest.starts_with('*') => {
                    block_comment(&mut chars, rust);
                    "comment"
                }
                '\'' | '"' | '`' | '[' if sql => {
                    quoted(&mut chars, if first == '[' { ']' } else { first });
                    if first == '\'' { "string" } else { "variable" }
                }
                'r' if rust && rest.trim_start_matches('#').starts_with('"') => {
                    let hashes = &rest[..rest.len() - rest.trim_start_matches('#').len()];
                    chars = rest[hashes.len() + 1..].chars();
                    while chars.any(|c| c == '"') {
                        if let Some(end) = chars.as_str().strip_prefix(hashes) {
                            chars = end.chars();
                            break;
                        }
                    }
                    "string"
                }
                '\'' if rust
                    && rest.starts_with(|c: char| c == '_' || c.is_alphabetic())
                    && rest.chars().nth(1) != Some('\'') =>
                {
                    consume(&mut chars, |c| c.is_alphanumeric() || c == '_');
                    "label"
                }
                '\'' | '"' | '`' if first != '`' || js => {
                    string_literal(&mut chars, first, python);
                    if (lang == "json" || js) && chars.as_str().trim_start().starts_with(':') {
                        "property"
                    } else {
                        "string"
                    }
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
                    let word = &text[start..text.len() - chars.as_str().len()];
                    if sql {
                        sql_word(word, chars.as_str())
                    } else {
                        code_word(lang, word, chars.as_str())
                    }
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
        let actual: Vec<_> = tokens(sql, "sql")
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
            let spans = tokens(s, "sql").collect::<Vec<_>>();
            assert_eq!(spans.len(), 1);
            assert_eq!(spans[0].0, 0..s.len());
        }
    }

    #[test]
    fn preview_lexes_strings_comments_and_unicode_names() {
        for (lang, code, checks) in [
            (
                "rust",
                r##"fn 名<'a>(s: &'a str) { println!(r#"字"//"#); /* 外 /* 内 */ 尾 */ }"##,
                [
                    ("fn", "keyword"),
                    ("'a", "label"),
                    (r##"r#"字"//"#"##, "string"),
                    ("/* 外 /* 内 */ 尾 */", "comment"),
                ],
            ),
            (
                "python",
                "def 计算(x):\n    return '''# 符号\n🦀''' # 注释",
                [
                    ("def", "keyword"),
                    ("计算", "function"),
                    ("'''# 符号\n🦀'''", "string"),
                    ("# 注释", "comment"),
                ],
            ),
            (
                "javascript",
                r#"const x = `// ${value}`; let y = "转义\"符" // 注释"#,
                [
                    ("const", "keyword"),
                    ("`// ${value}`", "string"),
                    (r#""转义\"符""#, "string"),
                    ("// 注释", "comment"),
                ],
            ),
            (
                "json",
                r#"{"键": "字\"符串", "b": true, "n": -2.5e+3}"#,
                [
                    (r#""键""#, "property"),
                    (r#""字\"符串""#, "string"),
                    ("true", "constant"),
                    ("2.5e+3", "number"),
                ],
            ),
        ] {
            let spans = tokens(code, lang)
                .map(|(r, style)| (&code[r], style))
                .collect::<Vec<_>>();
            for expected in checks {
                assert!(spans.contains(&expected), "{lang} {expected:?} {spans:?}");
            }
        }
    }

    #[test]
    fn malformed_snippets_keep_ordered_bounded_byte_ranges() {
        for lang in ["python", "rust", "javascript", "json", "sql"] {
            for text in [
                "🍎'x",
                "/* comment /*",
                "\"text\\",
                "'''\n",
                "a..b",
                "r###\"🦀",
                "/*/",
                "'a\\'",
            ] {
                let mut last = 0;
                for (span, _) in tokens(text, lang) {
                    assert!(
                        span.start >= last && !span.is_empty() && text.get(span.clone()).is_some()
                    );
                    last = span.end;
                }
            }
        }
    }
}
