//! Tests wire line parsing, incremental input, limits, and schema examples.
use reflex_plan::prompt::EXAMPLE_LINES;
use reflex_plan::{line_schema, parse_line, LineError, LineParser, WireLine};
use reflex_types::StepAction;

#[test]
fn incremental_parser_is_independent_of_byte_boundaries() {
    let script = concat!(
        r#"{"action":{"type":"say \"hé 日本"},"slots":{},"expect":null,"risk":null}"#,
        "\n",
        r#"{"reply":"hello é"}"#,
        "\n",
        r#"{"annotate":{"kind":"circle","target":{"identifier":"search"}}}"#,
        "\n",
        r#"{"done":true}"#,
        "\n"
    );
    let expected = {
        let mut p = LineParser::new(4096, 10);
        let mut out = p.push(script.as_bytes());
        out.extend(p.finish());
        out
    };
    for split in 0..=script.len() {
        let mut p = LineParser::new(4096, 10);
        let mut out = p.push(&script.as_bytes()[..split]);
        out.extend(p.push(&script.as_bytes()[split..]));
        out.extend(p.finish());
        assert_eq!(out, expected, "split at byte {split}");
    }
    let mut p = LineParser::new(4096, 10);
    let mut out = Vec::new();
    for byte in script.as_bytes() {
        out.extend(p.push(std::slice::from_ref(byte)));
    }
    out.extend(p.finish());
    assert_eq!(out, expected);
}

#[test]
fn parser_skips_empty_fences_and_finishes_trailing_line() {
    let mut p = LineParser::new(200, 5);
    assert!(p.push(b"\n  \t\n```json\n").is_empty());
    assert!(p.push(br#"{"done":true}"#).is_empty());
    assert_eq!(p.finish(), vec![Ok(WireLine::Done)]);
}

#[test]
fn overlong_line_is_reported_once_and_next_line_parses() {
    for chunked in [false, true] {
        let mut p = LineParser::new(16, 5);
        let mut out = if chunked {
            p.push(b"123456")
        } else {
            p.push(b"12345678901234567890\n")
        };
        assert!(p.buffered() <= 16);
        if chunked {
            out.extend(p.push(b"78901234567890\n{\"done\":true}\n"));
        } else {
            out.extend(p.push(b"{\"done\":true}\n"));
        }
        assert!(p.buffered() <= 16);
        assert_eq!(
            out.iter()
                .filter(|x| matches!(x, Err(LineError::TooLong { limit: 16 })))
                .count(),
            1
        );
        assert_eq!(out.last(), Some(&Ok(WireLine::Done)));
    }
}

#[test]
fn step_limit_counts_only_steps() {
    let mut p = LineParser::new(1000, 2);
    let mut out = p.push(
        concat!(
            r#"{"action":{"press":"cmd+k"}}"#,
            "\n",
            r#"{"reply":"ok"}"#,
            "\n",
            r#"{"action":{"press":"cmd+k"}}"#,
            "\n",
            r#"{"action":{"press":"cmd+k"}}"#,
            "\n"
        )
        .as_bytes(),
    );
    out.extend(p.finish());
    assert!(matches!(
        out.last(),
        Some(Err(LineError::TooManySteps { limit: 2 }))
    ));
}

#[test]
fn wire_shapes_schema_and_examples_are_observable() {
    assert!(
        matches!(parse_line(r#"{"action":{"press":"cmd+k"},"slots":{},"expect":"focused(role=TextField)","risk":null}"#), Ok(WireLine::Step(s)) if s.action == StepAction::Press("cmd+k".into()))
    );
    assert!(matches!(parse_line(r#"{"reply":"hi"}"#), Ok(WireLine::Reply(s)) if s == "hi"));
    assert!(matches!(
        parse_line(r#"{"annotate":{"kind":"circle","target":{"identifier":"search"}}}"#),
        Ok(WireLine::Annotate(_))
    ));
    assert_eq!(parse_line(r#"{"done":true}"#), Ok(WireLine::Done));
    for bad in [
        r#"{"action":{"press":"cmd+k"},"oops":1}"#,
        r#"{"reply":3}"#,
        r#"{"done":false}"#,
        r#"{"goal":1}"#,
        "[1]",
        r#"{"foo":1}"#,
        "no json",
    ] {
        assert!(parse_line(bad).is_err(), "{bad}");
    }
    // step, goal, reply, annotate, done.
    assert_eq!(line_schema()["oneOf"].as_array().unwrap().len(), 5);
    assert_eq!(
        parse_line(r#"{"goal":"focused(id=search)"}"#),
        Ok(WireLine::Goal("focused(id=search)".into()))
    );
    for line in EXAMPLE_LINES {
        assert!(parse_line(line).is_ok(), "{line}");
    }
}
