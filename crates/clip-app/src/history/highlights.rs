use clip_core::{
    model::ClipLabel,
    query::{Query, Term},
};
use clip_store::HistoryRow;
use std::ops::Range;

// Trigrams fold individual code points, without contextual or multi-letter expansions.
fn fold(c: char) -> char {
    match c {
        'ς' => 'σ',
        'ſ' => 's',
        'İ' => c,
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

fn needles(query: &Query) -> Vec<String> {
    query
        .terms
        .iter()
        .filter_map(|term| match term {
            Term::Text(s) | Term::File(s) | Term::Ocr(s) if !s.is_empty() => {
                Some(if s.chars().nth(2).is_some() {
                    s.chars().map(fold).collect()
                } else {
                    s.to_ascii_lowercase()
                })
            }
            _ => None,
        })
        .collect()
}

fn fold_text(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut folded = String::with_capacity(text.len());
    let mut changes = Vec::new();
    for (i, c) in text.char_indices() {
        let lower = fold(c);
        folded.push(lower);
        if lower.len_utf8() != c.len_utf8() {
            changes.push((folded.len(), i + c.len_utf8()));
        }
    }
    (folded, changes)
}

fn ranges(text: &str, terms: &[String]) -> Vec<Range<usize>> {
    let mut ascii = None;
    let mut unicode = None;
    let mut hits = Vec::new();
    let is_ascii = text.is_ascii();
    for term in terms {
        if is_ascii || term.chars().nth(2).is_none() {
            let folded = ascii.get_or_insert_with(|| text.to_ascii_lowercase());
            hits.extend(folded.match_indices(term).map(|(i, s)| i..i + s.len()));
        } else {
            let (folded, changes) = unicode.get_or_insert_with(|| fold_text(text));
            // Only width changes (e.g. K → k) shift subsequent GPUI byte offsets.
            let original = |pos| {
                let n = changes.partition_point(|&(end, _)| end <= pos);
                changes[..n]
                    .last()
                    .map_or(pos, |&(end, src)| src + (pos - end))
            };
            hits.extend(
                folded
                    .match_indices(term)
                    .map(|(i, s)| original(i)..original(i + s.len())),
            );
        }
    }
    hits.sort_unstable_by_key(|r| r.start);
    hits.dedup_by(|next, prev| {
        if next.start > prev.end {
            return false;
        }
        prev.end = prev.end.max(next.end);
        true
    });
    hits
}

pub(super) fn for_page(rows: &[HistoryRow], query: &Query) -> Vec<Vec<Range<usize>>> {
    let terms = needles(query);
    if terms.is_empty() {
        return Vec::new();
    }
    rows.iter()
        .map(|row| match &row.preview {
            ClipLabel::Text(s) => ranges(s, &terms),
            _ => Vec::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigram_case_matches_preserve_original_bytes_and_short_like_semantics() {
        let query = Query::parse("über école key éX 中文").unwrap();
        let text = "🚀Key Über ÉCOLE Éx éx 中文 KEY";
        let spans: Vec<_> = ranges(text, &needles(&query))
            .into_iter()
            .map(|range| &text[range])
            .collect();
        assert_eq!(spans, ["Key", "Über", "ÉCOLE", "éx", "中文", "KEY"]);
    }

    #[test]
    fn matching_spans_are_utf8_aligned_and_merge_overlapping_terms() {
        let query = Query::parse("中文 aBc BCd app:Code pin:true").unwrap();
        let terms = needles(&query);
        let text = "🚀中文 ABCd 中文 Code";
        let spans: Vec<_> = ranges(text, &terms)
            .into_iter()
            .map(|range| &text[range])
            .collect();
        assert_eq!(spans, ["中文", "ABCd", "中文"]);
        assert!(ranges("中文", &[]).is_empty());
        assert_eq!(ranges("a_b%!", &["_b%".to_owned()]).first(), Some(&(1..4)));
    }
}
