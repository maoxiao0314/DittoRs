//! Clipboard HTML is displayed as inert text. Only visible text enters the output;
//! tags, attributes and hidden subtrees require no storage proportional to their size.

fn cf_html_start(html: &str) -> &str {
    if !html.starts_with("Version:") {
        return html;
    }
    for line in html.lines().take(12) {
        if let Some(rest) = line.strip_prefix("StartHTML:")
            && let Ok(offset) = rest.trim().parse::<usize>()
            && offset <= html.len()
            && html.is_char_boundary(offset)
        {
            return &html[offset..];
        }
        if line.starts_with('<') {
            break;
        }
    }
    html.trim_start_matches(|c| c != '<')
}

/// CF_HTML can include a source URL and other headers before the first tag.
/// Recognize fragment markers only in ordinary comments, never in attributes or scripts.
pub(super) fn html_text(bytes: impl AsRef<[u8]>) -> String {
    let bytes = bytes.as_ref();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let html = String::from_utf8_lossy(&bytes[..end]);
    let mut input = cf_html_start(&html);
    let mut text = Text::default();
    let (mut templates, mut noscripts) = (0usize, 0usize);
    let mut fragment = false;
    while !input.is_empty() {
        let hidden = templates != 0 || noscripts != 0;
        let Some(tag) = input.strip_prefix('<') else {
            let n = input.find('<').unwrap_or(input.len());
            if !hidden {
                text.append(&input[..n]);
            }
            input = &input[n..];
            continue;
        };
        if let Some(comment) = tag.strip_prefix("!--") {
            let Some((body, rest)) = comment.split_once("-->") else {
                break;
            };
            if !hidden {
                match body {
                    "StartFragment" if !fragment => {
                        text.output.clear();
                        text.separator = None;
                        fragment = true;
                    }
                    "EndFragment" if fragment => break,
                    _ => {}
                }
            }
            input = rest;
            continue;
        }
        if tag.starts_with("![CDATA[") {
            input = tag.split_once("]]>").map_or("", |(_, rest)| rest);
            continue;
        }
        if tag.starts_with('?') {
            input = tag.split_once("?>").map_or("", |(_, rest)| rest);
            continue;
        }
        if tag.starts_with('!') {
            input = after_tag(tag, true);
            continue;
        }
        let closing = tag.starts_with('/');
        let body = tag.strip_prefix('/').unwrap_or(tag);
        if !body.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
            if !hidden {
                text.push('<');
            }
            input = tag;
            continue;
        }
        let n = body.find(delimiter).unwrap_or(body.len());
        input = after_tag(&body[n..], false);
        let mut name = [0; 10];
        let Some(name) = name.get_mut(..n) else {
            continue;
        };
        name.copy_from_slice(&body.as_bytes()[..n]);
        name.make_ascii_lowercase();
        match &*name {
            b"template" if noscripts == 0 => depth(&mut templates, closing),
            b"noscript" => depth(&mut noscripts, closing),
            b"script" | b"style" | b"title" | b"iframe" | b"noembed" | b"noframes" if !closing => {
                input = after_raw(input, name);
            }
            b"textarea" | b"xmp" if !closing => {
                let (raw, rest) = split_raw(input, name);
                if !hidden {
                    if &*name == b"textarea" {
                        text.append(raw);
                    } else {
                        raw.chars().for_each(|ch| text.push(ch));
                    }
                }
                input = rest;
            }
            _ if hidden => {}
            b"td" | b"th" if !closing && text.separator != Some('\n') => {
                text.separator = Some('\t')
            }
            b"pre" => {
                text.pre = !closing;
                text.separator = Some('\n');
            }
            b"p" | b"br" | b"div" | b"li" | b"tr" | b"hr" | b"section" | b"article"
            | b"blockquote" | b"h1" | b"h2" | b"h3" | b"h4" | b"h5" | b"h6" => {
                text.separator = Some('\n')
            }
            _ => {}
        }
    }
    text.output
}

fn depth(level: &mut usize, closing: bool) {
    *level = if closing {
        level.saturating_sub(1)
    } else {
        *level + 1
    };
}

fn delimiter(c: char) -> bool {
    c.is_ascii_whitespace() || matches!(c, '>' | '/')
}

// '>' inside a quoted attribute or an internal DOCTYPE subset is not a terminator.
fn after_tag(input: &str, declaration: bool) -> &str {
    let (mut quote, mut brackets) = (None, 0usize);
    let (mut value, mut unquoted) = (false, false);
    for (i, b) in input.bytes().enumerate() {
        match b {
            _ if quote == Some(b) => quote = None,
            _ if quote.is_some() => {}
            b'\'' | b'"' if declaration || value => {
                quote = Some(b);
                value = false;
            }
            b'=' if !declaration && !unquoted && !value => value = true,
            _ if b.is_ascii_whitespace() => unquoted = false,
            b'[' if declaration => brackets += 1,
            b']' if declaration => brackets = brackets.saturating_sub(1),
            b'>' if brackets == 0 => return &input[i + 1..],
            _ if value => {
                value = false;
                unquoted = true;
            }
            _ => {}
        }
    }
    ""
}

// In raw text only the matching end tag can restore normal parsing. A comparison
// such as "x < y" or a quoted "</template>" must not change the outer depth.
fn split_raw<'a>(input: &'a str, name: &[u8]) -> (&'a str, &'a str) {
    let mut search = input;
    while let Some((prefix, rest)) = search.split_once("</") {
        if rest
            .as_bytes()
            .get(..name.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(name))
            && rest[name.len()..].starts_with(delimiter)
        {
            let offset = input.len() - search.len() + prefix.len();
            return (&input[..offset], after_tag(&rest[name.len()..], false));
        }
        search = rest;
    }
    (input, "")
}

fn after_raw<'a>(input: &'a str, name: &[u8]) -> &'a str {
    split_raw(input, name).1
}

#[derive(Default)]
struct Text {
    output: String,
    separator: Option<char>,
    pre: bool,
}

impl Text {
    fn push(&mut self, ch: char) {
        if !self.pre && ch.is_whitespace() {
            self.separator.get_or_insert(' ');
        } else {
            if let Some(sep) = self.separator.take()
                && !self.output.is_empty()
            {
                self.output.push(sep);
            }
            self.output.push(ch);
        }
    }

    fn append(&mut self, mut input: &str) {
        while let Some((prefix, rest)) = input.split_once('&') {
            prefix.chars().for_each(|ch| self.push(ch));
            input = if let Some((n, scalar)) = numeric(rest) {
                self.push(scalar);
                &rest[n..]
            } else if let Some((n, codes)) = named(rest) {
                for value in codes.split(' ') {
                    self.push(scalar(value, 16));
                }
                &rest[n..]
            } else {
                self.push('&');
                rest
            };
        }
        input.chars().for_each(|ch| self.push(ch));
    }
}

fn scalar(digits: &str, radix: u32) -> char {
    u32::from_str_radix(digits, radix)
        .ok()
        .filter(|&n| n != 0)
        .and_then(char::from_u32)
        .unwrap_or(char::REPLACEMENT_CHARACTER)
}

fn numeric(input: &str) -> Option<(usize, char)> {
    let number = input.strip_prefix('#')?;
    let (digits, radix) = number
        .strip_prefix(['x', 'X'])
        .map_or((number, 10), |s| (s, 16));
    let n = digits
        .bytes()
        .take_while(|b| b.is_ascii_digit() || (radix == 16 && b.is_ascii_hexdigit()))
        .count();
    if n == 0 {
        return None;
    }
    let used = input.len() - digits.len() + n + usize::from(digits[n..].starts_with(';'));
    // HTML interprets numeric references in the C1 range as Windows-1252.
    const C1: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";
    let ch = scalar(&digits[..n], radix);
    let decoded = match ch {
        '\u{80}'..='\u{9f}' => C1.chars().nth(ch as usize - 0x80).unwrap_or(ch),
        _ => ch,
    };
    Some((used, decoded))
}

// HTML5 named references from Python's html.entities.html5 (WHATWG named characters).
// Regenerate html.entities as ASCII with LF endings:
// from html.entities import html5
// for name, value in sorted(html5.items()): print(name, *(f'{ord(c):x}' for c in value))
// The sorted table needs no pointers or startup allocations.
const ENTITIES: &str = include_str!("html.entities");

fn lookup(name: &str) -> Option<&'static str> {
    let mut rows = ENTITIES;
    while !rows.is_empty() {
        let mid = rows[..rows.len() / 2].rfind('\n').map_or(0, |i| i + 1);
        let (row, tail) = rows[mid..].split_once('\n')?;
        let (key, codes) = row.split_once(' ')?;
        match name.cmp(key) {
            std::cmp::Ordering::Less => rows = &rows[..mid],
            std::cmp::Ordering::Greater => rows = tail,
            std::cmp::Ordering::Equal => return Some(codes.trim_end()),
        }
    }
    None
}

fn named(input: &str) -> Option<(usize, &'static str)> {
    let n = input
        .bytes()
        .take(31)
        .take_while(u8::is_ascii_alphanumeric)
        .count();
    if input[n..].starts_with(';')
        && let Some(codes) = lookup(&input[..=n])
    {
        return Some((n + 1, codes));
    }
    // Legacy names without ';' can be a prefix of a longer word.
    (2..=n.min(6))
        .rev()
        .find_map(|i| lookup(&input[..i]).map(|codes| (i, codes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_content_cannot_end_an_outer_template_or_select_a_fragment() {
        let markup = concat!(
            "Version:1.0\r\nSourceURL:https://hidden\r\n<html><title>hidden</title>A",
            "<TeMpLaTe><style>a { content: '</template>' }</style>hidden",
            "<template><!--</template>-->hidden</template></script>hidden</TEMPLATE>",
            "<noscript>hidden<noscript>hidden</noscript>hidden</noscript>",
            "<SCRIPT>if(x<y) '<!--StartFragment-->bad</scripted>'</script>",
            "<i data-x='<!--StartFragment-->'>B</i>"
        );
        assert_eq!(html_text(markup), "AB");
        let deep = format!(
            "A{}hidden{}B",
            "<template>".repeat(10_000),
            "</template>".repeat(10_000)
        );
        assert_eq!(html_text(deep), "AB");
    }

    #[test]
    fn malformed_attributes_and_raw_text_cannot_expose_hidden_content() {
        for tag in [
            "noscript", "textarea", "xmp", "iframe", "noembed", "noframes",
        ] {
            let html = format!("A<template><{tag}></template></{tag}>hidden</template>B");
            assert_eq!(html_text(html), "AB", "{tag}");
        }
        for attrs in ["x=it's", "x=foo='", "x= '>'", "x=abc y=\">\""] {
            let html = format!("A<span {attrs}><script>let x='>';hidden</script>B");
            assert_eq!(html_text(html), "AB", "{attrs}");
        }
    }

    #[test]
    fn skip_declarations_and_quoted_attributes_without_copying_them() {
        let markup = format!(
            "<!DOCTYPE html [<!ENTITY x 'hidden'>]><?xml data='>'?><![CDATA[<p>hidden]]><!--hidden--><p title=\"{}\">visible</p>",
            ">中".repeat(100_000)
        );
        assert_eq!(html_text(markup), "visible");
    }

    #[test]
    fn incomplete_markup_and_malformed_bytes() {
        for tail in [
            "<!--",
            "<script>hidden",
            "<style>hidden</stylex>",
            "<noscript>hidden",
            "<template>hidden",
            "<a title='>hidden",
            "<!DOCTYPE hidden",
            "<![CDATA[hidden",
            "<?hidden",
        ] {
            assert_eq!(html_text(format!("ok{tail}")), "ok", "{tail}");
        }
        assert_eq!(html_text(b"a\xff<b>\xe2</b>\0hidden"), "a��");
        assert_eq!(html_text("1 < 2 > 0 <"), "1 < 2 > 0 <");
    }

    #[test]
    fn blocks_tables_and_preformatted_spaces() {
        assert_eq!(
            html_text(
                "  <h4> A </h4> \n <p>甲 \t <i>乙</i>&nbsp; 丙</p><br><tr><th>A</th> <td>B</td></tr><pre>x  y\nz</pre>"
            ),
            "A\n甲 乙 丙\nA\tB\nx  y\nz"
        );
    }

    #[test]
    fn references_are_decoded_once_and_invalid_scalars_replaced() {
        assert_eq!(
            html_text(
                "&lt;&gt;&amp;&quot;&apos;&amp;lt;&copy &NotEqualTilde; &#20013;&#x6587;&#X1F6B2;&#128;"
            ),
            "<>&\"'&lt;© ≂\u{338} 中文🚲€"
        );
        assert_eq!(
            html_text("&#0;&#xD800;&#1114112;&#999999999999999999999;"),
            "����"
        );
        assert_eq!(
            html_text("&#; &#x; &bogus; &π &&"),
            "&#; &#x; &bogus; &π &&"
        );
        assert_eq!(html_text(format!("&#{}65;", "0".repeat(100_000))), "A");
    }

    #[test]
    fn cf_html_start_offset_and_iframe_textarea_boundaries() {
        let body = "<html><body>visible</body></html>";
        let header =
            "Version:1.0\r\nStartHTML:00000074\r\nSourceURL:https://example.test/?q=<bad>\r\n";
        assert_eq!(header.len(), 74);
        assert_eq!(html_text(format!("{header}{body}")), "visible");
        assert_eq!(
            html_text("A<iframe>fallback</iframe>B<textarea><b>raw &amp; text</b></textarea>C"),
            "AB<b>raw & text</b>C"
        );
    }

    #[test]
    fn every_named_reference_is_reachable() {
        assert!(ENTITIES.is_ascii());
        assert_eq!(ENTITIES.lines().count(), 2231);
        for row in ENTITIES.lines() {
            let (name, codes) = row.split_once(' ').unwrap();
            assert_eq!(named(name), Some((name.len(), codes)), "{name}");
            assert!(
                codes
                    .split(' ')
                    .all(|code| scalar(code, 16) != char::REPLACEMENT_CHARACTER)
            );
        }
    }
}

#[cfg(test)]
#[path = "html_fuzz_tests.rs"]
mod fuzz_tests;
