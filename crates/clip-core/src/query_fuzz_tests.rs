use super::*;

#[path = "../../tests/xorshift.rs"]
mod corpus;

#[test]
fn deterministic_fuzz_query() {
    let mut next = corpus::xorshift64(0x5175_6572_7921);
    for case in 0..corpus::CASES {
        let value = next();
        let depth = 1 + value as usize % 128;
        let nested = format!(
            "{}中\x1b\x07\t{value}{}",
            "(".repeat(depth),
            ")".repeat(depth)
        );
        let (input, error) = match case % 4 {
            0 => (
                format!("app:\"{nested} \"\"tail"),
                QueryError::UnclosedQuote,
            ),
            1 => (
                format!("pin:{nested}"),
                QueryError::InvalidValue("pin".into()),
            ),
            2 => (
                format!("type:{}{value}", "长".repeat(4096 + depth)),
                QueryError::InvalidValue("type".into()),
            ),
            _ => (format!("note:\"{nested}\0{value}\""), QueryError::Nul),
        };
        assert_eq!(Query::parse(&input), Err(error), "case {case}");
        let quoted = format!("\"pin:{nested}\"");
        assert_eq!(
            Query::parse(&quoted).map(|q| q.terms),
            Ok(vec![Term::Text(format!("pin:{nested}"))]),
            "case {case}"
        );
    }
}
