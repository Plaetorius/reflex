//! Routine picking without the network: input limits, the body, and
//! validation of the model's answer.
use reflex_plan::anthropic::AnthropicConfig;
use reflex_plan::pick::{
    answer_schema, find_in_request, parse_pick, request_body, PickInputError, PickRejection,
    RoutineOption, MAX_PICK_BODY_BYTES, MAX_ROUTINE_OPTIONS,
};

fn option(id: &str, slots: &[&str]) -> RoutineOption {
    RoutineOption {
        id: id.into(),
        sentence: format!("Do {id}"),
        phrases: vec![format!("please do {id}")],
        slots: slots.iter().map(|s| s.to_string()).collect(),
    }
}

#[test]
fn slot_values_must_occur_in_the_request_and_come_back_in_its_spelling() {
    let req = "Send  ÉCOLE notes\tto Maria   López";
    assert_eq!(find_in_request(req, "maria lópez"), Some("Maria   López"));
    assert_eq!(find_in_request(req, "école NOTES"), Some("ÉCOLE notes"));
    assert_eq!(find_in_request(req, "notes to"), Some("notes\tto"));
    assert_eq!(find_in_request(req, "Mario"), None);
    assert_eq!(find_in_request(req, "  "), None);
    assert_eq!(find_in_request("", "x"), None);
}

#[test]
fn answers_are_validated_against_the_list_and_the_request() {
    let opts = [
        option("notes.new", &["title"]),
        option("calendar.week", &[]),
    ];
    let req = "new note called Groceries";
    let ok = parse_pick(
        r#"{"routine":"notes.new","slots":{"title":"groceries"}}"#,
        req,
        &opts,
    );
    assert_eq!(ok.routine, Some("notes.new".into()));
    assert_eq!(ok.slots["title"], "Groceries");
    let no_slots = parse_pick(r#"{"routine":"calendar.week"}"#, req, &opts);
    assert_eq!(
        (no_slots.routine, no_slots.rejected),
        (Some("calendar.week".into()), None)
    );
    for (answer, why) in [
        ("[]", PickRejection::Malformed),
        (
            r#"{"routine":"notes.new","slots":"title"}"#,
            PickRejection::Malformed,
        ),
        (
            r#"{"routine":"notes.new","slots":[{"name":"title"}]}"#,
            PickRejection::Malformed,
        ),
        (
            r#"{"routine":"notes.new","slots":{"title":3}}"#,
            PickRejection::Malformed,
        ),
        (
            r#"{"routine":"rm.rf","slots":[]}"#,
            PickRejection::UnknownRoutine("rm.rf".into()),
        ),
        (
            r#"{"routine":"calendar.week","slots":[{"name":"title","value":"note"}]}"#,
            PickRejection::UnknownSlot("title".into()),
        ),
        (
            r#"{"routine":"notes.new","slots":[{"name":"title","value":""}]}"#,
            PickRejection::InventedValue {
                slot: "title".into(),
            },
        ),
    ] {
        let v = parse_pick(answer, req, &opts);
        assert_eq!((v.routine, v.rejected), (None, Some(why)), "{answer}");
    }
}

#[test]
fn inputs_are_bounded_before_any_body_is_sent() {
    let cfg = AnthropicConfig::default();
    let one = [option("a", &[])];
    assert_eq!(
        request_body(&cfg, " ", &one),
        Err(PickInputError::EmptyRequest)
    );
    assert_eq!(request_body(&cfg, "x", &[]), Err(PickInputError::NoOptions));
    let dup = [option("a", &[]), option("a", &[])];
    assert_eq!(
        request_body(&cfg, "x", &dup),
        Err(PickInputError::DuplicateId("a".into()))
    );
    let many: Vec<_> = (0..=MAX_ROUTINE_OPTIONS)
        .map(|i| option(&format!("r{i}"), &[]))
        .collect();
    assert_eq!(
        request_body(&cfg, "x", &many),
        Err(PickInputError::TooManyOptions(MAX_ROUTINE_OPTIONS + 1))
    );
    let long = [option(&"x".repeat(MAX_PICK_BODY_BYTES), &[])];
    assert!(matches!(
        request_body(&cfg, "x", &long),
        Err(PickInputError::BodyTooLarge(_))
    ));
    // 40 typical options fit well under the cap.
    let typical: Vec<_> = (0..MAX_ROUTINE_OPTIONS)
        .map(|i| RoutineOption {
            id: format!("app{i}.do_something").as_str().into(),
            sentence: "Show the week view in the Calendar app".into(),
            phrases: vec![
                "show my week".into(),
                "open the week view".into(),
                "calendar this week please".into(),
            ],
            slots: vec!["person".into()],
        })
        .collect();
    let body = request_body(&cfg, "show me my week", &typical)
        .unwrap()
        .to_string();
    assert!(body.len() < MAX_PICK_BODY_BYTES / 2, "{}", body.len());
    assert!(body.contains(&answer_schema().to_string()));
}
