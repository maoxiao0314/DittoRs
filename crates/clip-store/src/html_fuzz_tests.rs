use super::*;

use crate::corpus;

#[test]
fn deterministic_fuzz_html_text() {
    let mut next = corpus::xorshift64(0x4854_4d4c);
    for case in 0..corpus::CASES {
        let value = next();
        let n = 1 + value as usize % 128;
        match case % 4 {
            0 => assert_eq!(
                html_text(format!("ok<!--{value}<b>hidden</b>{}", "-".repeat(n))),
                "ok",
                "case {case}"
            ),
            1 => {
                let markup = format!(
                    "A{}<style>'</template>'{value}</style>hidden{}B<style>tail",
                    "<template>".repeat(n),
                    "</template>".repeat(n)
                );
                assert_eq!(html_text(markup), "AB", "case {case}");
            }
            2 => assert_eq!(
                html_text(format!(
                    "&#x{:x};&#x;&bogus{value};",
                    0x110000 + value % 0x100000
                )),
                format!("�&#x;&bogus{value};"),
                "case {case}"
            ),
            _ => {
                let mut bytes = vec![0xff];
                bytes.extend((0..n).map(|_| next() as u8));
                bytes.extend_from_slice(b"\0private-tail");
                let text = html_text(&bytes);
                assert!(text.starts_with('�'), "case {case}");
                assert!(
                    !text.contains('\0') && !text.contains("private-tail"),
                    "case {case}"
                );
            }
        }
    }
}
