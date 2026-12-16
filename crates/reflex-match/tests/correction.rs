//! Vocabulary and alias correction (D35): rules, learning, on-screen terms,
//! "undo that", and the safety property with the matcher.
mod common;

use common::*;
use reflex_match::vocab::{
    control_request, learn_from_success, learn_from_user_correction, refresh_on_screen, reinforce,
    terms_on_screen, undo, Context, ControlRequest, CorrectConfig, Corrector, Vocabulary,
    CONFIRMED_MATCH_START, UNDONE_MATCH,
};
use reflex_match::{Action, Frames};
use reflex_types::{
    Alias, AliasOrigin, AxNode, AxTree, CorrectionRule, Term, TermSource, TranscriptEvent,
};
use std::collections::HashSet;
use std::sync::Arc;

fn term(c: &str, s: TermSource) -> Term {
    Term::new(c, s)
}

fn alias(heard: &str, conf: f32, from: AliasOrigin) -> Alias {
    Alias {
        heard: heard.into(),
        confidence: conf,
        learned_from: from,
    }
}

/// A corrector protecting the shipped catalog's trigger words.
fn corrector() -> Corrector {
    Corrector::for_tier1(CorrectConfig::default(), tier1_only().tier1())
}

fn vocab(terms: Vec<Term>) -> Vocabulary {
    Vocabulary::build(terms)
}

fn ctx() -> Context {
    Context {
        now_unix_ms: T0,
        ..Context::default()
    }
}

#[test]
fn alias_replaces_whole_words_longest_first_above_threshold() {
    let mut k8s = term("Kubernetes", TermSource::Project);
    k8s.aliases = vec![
        alias("cooper netties", 0.9, AliasOrigin::UserCorrection),
        alias("cooper", 0.9, AliasOrigin::UserCorrection),
    ];
    let mut weak = term("Grafana", TermSource::Project);
    weak.aliases = vec![alias("graph honey", 0.5, AliasOrigin::ConfirmedMatch)];
    let v = vocab(vec![k8s, weak]);
    let c = corrector().correct("restart cooper netties and graph honey", &v, &ctx());
    assert_eq!(c.text, "restart Kubernetes and graph honey");
    assert_eq!(c.corrections.len(), 1);
    let k = &c.corrections[0];
    assert_eq!(
        (k.rule, k.first_word, k.last_word),
        (CorrectionRule::Alias, 1, 2)
    );
    assert_eq!(k.heard, "cooper netties");
    assert_eq!(k.source, TermSource::Project);
    // Whole words only: "coopers" is not "cooper".
    let c = corrector().correct("restart coopers", &v, &ctx());
    assert!(!c.changed());
}

#[test]
fn alias_conflicts_have_one_winner_or_none() {
    let mut a = term("Kafka", TermSource::Project);
    a.aliases = vec![alias("caf car", 0.8, AliasOrigin::ConfirmedMatch)];
    let mut b = term("Kofka", TermSource::Project);
    b.aliases = vec![alias("caf car", 0.9, AliasOrigin::ConfirmedMatch)];
    let c = corrector().correct(
        "restart caf car",
        &vocab(vec![a.clone(), b.clone()]),
        &ctx(),
    );
    assert_eq!(c.text, "restart Kofka", "higher confidence wins");

    b.aliases = vec![alias("caf car", 0.8, AliasOrigin::UserCorrection)];
    let c = corrector().correct(
        "restart caf car",
        &vocab(vec![a.clone(), b.clone()]),
        &ctx(),
    );
    assert_eq!(
        c.text, "restart Kofka",
        "a user correction beats a confirmed match"
    );

    b.aliases = vec![alias("caf car", 0.8, AliasOrigin::ConfirmedMatch)];
    let c = corrector().correct("restart caf car", &vocab(vec![a, b]), &ctx());
    assert!(!c.changed(), "equal standing: neither applies");

    // An alias that is another term's own spoken form never applies.
    let mut x = term("Xcode", TermSource::InstalledApp);
    x.aliases = vec![alias("figma", 0.95, AliasOrigin::UserCorrection)];
    let c = corrector().correct(
        "open figma",
        &vocab(vec![x, term("Figma", TermSource::InstalledApp)]),
        &ctx(),
    );
    assert!(!c.changed());
}

#[test]
fn sound_and_spelling_replace_only_above_threshold() {
    let v = vocab(vec![
        term("Postgres", TermSource::Project),
        term("Kubernetes", TermSource::Project),
        term("Slack", TermSource::InstalledApp),
    ]);
    let c = corrector().correct("restart postgress and kubernetis", &v, &ctx());
    assert_eq!(c.text, "restart Postgres and Kubernetes");
    assert!(c
        .corrections
        .iter()
        .all(|x| x.confidence >= 0.8 && x.confidence < 1.0));
    // Too far: left unchanged.
    assert!(!corrector().correct("open slag", &v, &ctx()).changed());
    // A term already spelled right is not touched.
    assert!(!corrector().correct("open Slack", &v, &ctx()).changed());
}

#[test]
fn exact_spoken_forms_rewrite_to_the_canonical_name() {
    let v = vocab(vec![
        term("gRPC", TermSource::Project),
        term("k8s", TermSource::Project),
        term("1Password", TermSource::InstalledApp),
    ]);
    let c = corrector().correct(
        "restart g r p c on k eight s, then open one password",
        &v,
        &ctx(),
    );
    assert_eq!(c.text, "restart gRPC on k8s, then open 1Password");
    assert!(c.corrections.iter().all(|x| x.confidence == 1.0));
}

#[test]
fn context_breaks_ties_but_never_lifts_a_weak_match() {
    let a = term("Grafana", TermSource::Project);
    let b = term("Grafina", TermSource::Entity);
    let v = vocab(vec![a, b]);
    // "grafena" is as close to both: a tie, left alone.
    assert!(!corrector().correct("upgrade grafena", &v, &ctx()).changed());
    // On screen, Grafana wins the tie.
    let mut on = ctx();
    on.on_screen = HashSet::from(["Grafana".to_owned()]);
    on.project = HashSet::from(["Grafana".to_owned()]);
    assert_eq!(
        corrector().correct("upgrade grafena", &v, &on).text,
        "upgrade Grafana"
    );
    // A weak match stays weak, boost or not.
    let w = vocab(vec![term("Slack", TermSource::InstalledApp)]);
    let mut boosted = ctx();
    boosted.on_screen = HashSet::from(["Slack".to_owned()]);
    boosted.project = HashSet::from(["Slack".to_owned()]);
    assert!(!corrector().correct("open slag", &w, &boosted).changed());
}

#[test]
fn trigger_words_verbs_and_function_words_are_never_replaced() {
    let v = vocab(vec![
        term("Notion", TermSource::InstalledApp),
        term("Nodes", TermSource::Project),
        term("Isla", TermSource::Entity),
    ]);
    for raw in [
        "open notes",
        "open the notes app",
        "create a note",
        "is it on",
    ] {
        let c = corrector().correct(raw, &v, &ctx());
        assert!(!c.changed(), "{raw} -> {}", c.text);
    }
}

#[test]
fn corrections_never_overlap_and_record_word_ranges() {
    let v = vocab(vec![
        term("Wei Chen", TermSource::Entity),
        term("Chen", TermSource::Entity),
        term("Vercel", TermSource::Project),
    ]);
    let c = corrector().correct("ask wei chenn about versel", &v, &ctx());
    let ranges: Vec<(usize, usize)> = c
        .corrections
        .iter()
        .map(|x| (x.first_word, x.last_word))
        .collect();
    for (i, a) in ranges.iter().enumerate() {
        for b in &ranges[i + 1..] {
            assert!(a.1 < b.0 || b.1 < a.0, "{ranges:?}");
        }
    }
    assert!(c.text.ends_with("Vercel"), "{}", c.text);
}

fn with_alias(c: &str, src: TermSource, heard: &str, conf: f32) -> Term {
    let mut t = term(c, src);
    t.aliases = vec![alias(heard, conf, AliasOrigin::UserCorrection)];
    t
}

#[test]
fn objects_of_irreversible_verbs_are_flagged() {
    let v = vocab(vec![
        with_alias("Wei Chen", TermSource::Entity, "way chen", 0.95),
        term("k8s", TermSource::Project),
        term("Delete", TermSource::InstalledApp),
    ]);
    let c = corrector().correct("send the report to way chen", &v, &ctx());
    assert_eq!(c.text, "send the report to Wei Chen");
    assert_eq!(c.confirm, [0]);
    assert_eq!(c.irreversible_verb.as_deref(), Some("send"));
    // An exact spoken form also corrects there, flagged.
    let c = corrector().correct("post the notes to k eight s", &v, &ctx());
    assert_eq!(c.text, "post the notes to k8s");
    assert_eq!(c.confirm, [0]);
    // Not flagged without an irreversible verb.
    let c = corrector().correct("ask way chen", &v, &ctx());
    assert!(c.changed() && c.confirm.is_empty());
    // A correction that writes an irreversible verb into the text is flagged.
    let c = corrector().correct("open delite", &v, &ctx());
    if c.changed() {
        assert_eq!(c.confirm, [0], "{}", c.text);
    }
}

#[test]
fn irreversible_objects_accept_only_strong_evidence() {
    let v = vocab(vec![
        with_alias("Wei Chen", TermSource::Entity, "way chen", 0.8),
        term("Joaquin", TermSource::Entity),
    ]);
    // A sound match would fix "joakin" elsewhere, but not as a recipient.
    assert_eq!(
        corrector().correct("ask joakin", &v, &ctx()).text,
        "ask Joaquin"
    );
    assert!(!corrector()
        .correct("send the report to joakin", &v, &ctx())
        .changed());
    // An alias below the irreversible threshold applies elsewhere only.
    assert_eq!(
        corrector().correct("ask way chen", &v, &ctx()).text,
        "ask Wei Chen"
    );
    assert!(!corrector()
        .correct("message way chen", &v, &ctx())
        .changed());
}

#[test]
fn on_screen_terms_never_correct_an_irreversible_object() {
    let planted = vec![
        term("k8s", TermSource::OnScreen),
        with_alias("Wei Chen", TermSource::OnScreen, "way chen", 0.99),
    ];
    let v = vocab(planted);
    for raw in [
        "send the file to k eight s",
        "delete way chen",
        "pay way chen back",
    ] {
        assert!(!corrector().correct(raw, &v, &ctx()).changed(), "{raw}");
    }
    // Elsewhere an on-screen term corrects as usual.
    assert_eq!(
        corrector().correct("open k eight s", &v, &ctx()).text,
        "open k8s"
    );
}

#[test]
fn no_context_boost_on_irreversible_objects() {
    // Two terms with the same spoken form: a tie that only the boost breaks.
    let v = vocab(vec![
        term("k8s", TermSource::Project),
        term("K8S", TermSource::Project),
    ]);
    let mut on = ctx();
    on.on_screen = HashSet::from(["k8s".to_owned()]);
    on.project = HashSet::from(["k8s".to_owned()]);
    assert_eq!(
        corrector().correct("restart k eight s", &v, &on).text,
        "restart k8s"
    );
    assert!(!corrector().correct("delete k eight s", &v, &on).changed());
}

#[test]
fn learning_and_undo() {
    let v = vocab(vec![term("Postgres", TermSource::Project)]);
    let c = corrector().correct("restart postgress", &v, &ctx());
    let learned = learn_from_success(&c);
    assert_eq!(learned.len(), 1);
    assert_eq!(learned[0].0, "Postgres");
    assert_eq!(learned[0].1.heard, "postgress");
    assert_eq!(learned[0].1.confidence, CONFIRMED_MATCH_START);
    assert_eq!(learned[0].1.learned_from, AliasOrigin::ConfirmedMatch);

    let (canon, a) = learn_from_user_correction("pose grass", "Postgres").unwrap();
    assert_eq!(
        (canon.as_str(), a.heard.as_str()),
        ("Postgres", "pose grass")
    );
    assert_eq!(a.learned_from, AliasOrigin::UserCorrection);
    assert!(learn_from_user_correction("postgres", "Postgres").is_none());
    assert!(reinforce(&a).confidence > a.confidence);
    assert!(reinforce(&alias("x", 0.98, AliasOrigin::HandWritten)).confidence <= 0.99);

    // The alias applies; two undos drop it below the threshold.
    let mut t = term("Postgres", TermSource::Project);
    t.aliases = vec![a.clone()];
    let v = vocab(vec![t.clone()]);
    let c = corrector().correct("restart pose grass", &v, &ctx());
    assert_eq!(c.text, "restart Postgres");
    let first = undo(&c.corrections[0], Some(&a));
    assert!(first.change < 0.0);
    let second = undo(&c.corrections[0], Some(&first.alias));
    t.aliases = vec![second.alias.clone()];
    assert!(!corrector()
        .correct("restart pose grass", &vocab(vec![t]), &ctx())
        .changed());

    // Undoing a sound match suppresses it for that heard text.
    let c = corrector().correct(
        "restart postgress",
        &vocab(vec![term("Postgres", TermSource::Project)]),
        &ctx(),
    );
    let u = undo(&c.corrections[0], None);
    assert_eq!(u.alias.confidence, UNDONE_MATCH);
    let mut t = term("Postgres", TermSource::Project);
    t.aliases = vec![u.alias];
    assert!(!corrector()
        .correct("restart postgress", &vocab(vec![t]), &ctx())
        .changed());
}

fn tree(partial: bool, frontmost: bool) -> AxTree {
    let mut window = AxNode::new("Window");
    window.title = Some("design-review – Slack".into());
    let mut label = AxNode::new("StaticText");
    label.value = Some("Maria Garcia".into());
    let mut button = AxNode::new("Button");
    button.title = Some("Deploy k8s".into());
    let mut field = AxNode::new("TextField");
    field.title = Some("Message".into());
    field.value = Some("ping Zebediah about k9s".into());
    let mut secret = AxNode::new("TextField");
    secret.secure = true;
    secret.title = Some("Token Vault7".into());
    let mut prose = AxNode::new("StaticText");
    prose.value = Some(
        "Yesterday Someone wrote that the release of serde_json went fine and Nobody complained at all"
            .into(),
    );
    window.children = vec![label, button, field, secret, prose];
    let mut root = AxNode::new("Application");
    root.children = vec![window];
    AxTree {
        app: "slack".into(),
        captured_unix_ms: T0,
        partial,
        pid: None,
        frontmost,
        window_title: Some("design-review – Slack".into()),
        root,
        cuts: Vec::new(),
    }
}

#[test]
fn on_screen_terms_skip_field_values_and_secure_elements() {
    let terms = terms_on_screen(&tree(false, true));
    let names: Vec<&str> = terms.iter().map(|t| t.canonical.as_str()).collect();
    for want in ["design-review", "k8s", "Maria Garcia", "serde_json"] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    for never in ["Zebediah", "k9s", "Vault7", "Token", "Yesterday"] {
        assert!(
            !names.iter().any(|n| n.contains(never)),
            "{never} in {names:?}"
        );
    }
    assert!(terms
        .iter()
        .all(|t| t.source == TermSource::OnScreen && !t.spoken_forms.is_empty()));
    // Identifiers come before proper nouns.
    let first_proper = names.iter().position(|n| *n == "Maria Garcia").unwrap();
    assert!(names.iter().position(|n| *n == "k8s").unwrap() < first_proper);
    assert!(terms_on_screen(&tree(false, false)).is_empty());
}

#[test]
fn a_partial_tree_never_removes_terms() {
    let previous = vec![term("Grafana", TermSource::OnScreen)];
    let partial = refresh_on_screen(&previous, &tree(true, true));
    assert!(partial.iter().any(|t| t.canonical == "Grafana"));
    assert!(partial.iter().any(|t| t.canonical == "k8s"));
    let complete = refresh_on_screen(&previous, &tree(false, true));
    assert!(!complete.iter().any(|t| t.canonical == "Grafana"));
}

#[test]
fn undo_that_is_a_control_request_not_a_routine() {
    assert_eq!(
        control_request("undo that"),
        Some(ControlRequest::UndoCorrection)
    );
    let mut m = with_fake();
    let ds = feed(&mut m, &utterance("undo that"));
    assert_eq!(ds.len(), 1, "{ds:#?}");
    assert_eq!(
        ds[0].action,
        Action::Control(ControlRequest::UndoCorrection)
    );
    assert!(ds[0].routine.is_none());
    let typed = m.on_typed("please undo that", T0).unwrap();
    assert_eq!(
        typed[0].action,
        Action::Control(ControlRequest::UndoCorrection)
    );
}

fn corrected_matcher(terms: Vec<Term>) -> reflex_match::Matcher {
    with_fake().with_correction(CorrectConfig::default(), Arc::new(Vocabulary::build(terms)))
}

#[test]
fn correction_runs_before_matching_and_decisions_carry_it() {
    let mut m = corrected_matcher(vec![term("Safari", TermSource::InstalledApp)]);
    let ds = feed(&mut m, &utterance("open saf ari"));
    assert_eq!(fired(&ds), ["safari.open"], "{ds:#?}");
    let f = ds.iter().find(|d| d.fires()).unwrap();
    let c = f
        .correction
        .as_ref()
        .expect("the decision carries the correction");
    assert_eq!(
        (c.raw.as_str(), c.text.as_str()),
        ("open saf ari", "open Safari")
    );
    assert!(!f.confirm_correction);
    // Partials are not corrected: nothing committed at the end of the
    // utterance on the raw words.
    assert!(ds
        .iter()
        .all(|d| d.fires() == (d.stage == reflex_match::Stage::Final)));
}

#[test]
fn a_corrected_recipient_of_an_irreversible_verb_is_flagged_on_every_decision() {
    let mut m = corrected_matcher(vec![with_alias(
        "Jack Smith",
        TermSource::Entity,
        "jack smyth",
        0.95,
    )]);
    let events: Vec<TranscriptEvent> = utterance("send a message to jack smyth");
    let ds = feed(&mut m, &events);
    let finals: Vec<_> = ds
        .iter()
        .filter(|d| d.stage == reflex_match::Stage::Final)
        .collect();
    assert!(!finals.is_empty(), "{ds:#?}");
    for d in finals {
        let c = d.correction.as_ref().expect("corrected");
        assert_eq!(c.text, "send a message to Jack Smith");
        assert_eq!(c.irreversible_verb.as_deref(), Some("send"));
        assert!(d.confirm_correction, "{d:#?}");
    }
    // An on-screen name never rewrites the recipient, so nothing to confirm.
    let mut m = corrected_matcher(vec![with_alias(
        "Jack Smith",
        TermSource::OnScreen,
        "jack smyth",
        0.99,
    )]);
    let ds = feed(&mut m, &utterance("send a message to jack smyth"));
    assert!(ds
        .iter()
        .all(|d| d.correction.is_none() && !d.confirm_correction));
}

#[test]
fn frames_protect_verbs_in_a_bare_corrector() {
    let c = Corrector::new(CorrectConfig::default(), HashSet::new(), Frames::default());
    let v = vocab(vec![
        term("Sendgrid", TermSource::Project),
        term("Delight", TermSource::Project),
    ]);
    assert!(c.is_protected("send") && c.is_protected("delete") && c.is_protected("the"));
    assert!(!c.correct("send it now", &v, &ctx()).changed());
}

/// A restart (a stutter or false start taken off) on top of a vocabulary
/// correction keeps the vocabulary's own entries, with their source: an
/// on-screen term stays on-screen, so it is never stored, never sent in a
/// search URL, and an irreversible routine still asks.
#[test]
fn a_restart_keeps_the_source_of_every_other_correction() {
    let screen = || {
        vec![with_alias(
            "Grafana",
            TermSource::OnScreen,
            "graffana",
            0.99,
        )]
    };
    // Web search: the query word from the screen keeps its source and span.
    let mut m = corrected_matcher(screen());
    // The catalog's web search is Safari's: Safari in front.
    m.set_frontmost_app(Some("safari".into()));
    let ds = feed(&mut m, &utterance("quick search the web for rust graffana"));
    let d = ds
        .iter()
        .find(|d| d.fires())
        .unwrap_or_else(|| panic!("{ds:#?}"));
    assert_eq!(d.routine.as_ref().unwrap().as_str(), "safari.search");
    let c = d.correction.as_ref().expect("shown");
    assert_eq!(c.raw, "quick search the web for rust graffana");
    assert_eq!(c.text, "search the web for rust Grafana");
    let screen_entry = c
        .corrections
        .iter()
        .find(|x| x.source == TermSource::OnScreen)
        .expect("the on-screen correction is kept");
    assert!(!screen_entry.source.may_be_stored());
    assert_eq!((screen_entry.first_word, screen_entry.last_word), (6, 6));
    assert_eq!(screen_entry.canonical, "Grafana");
    assert!(c
        .corrections
        .iter()
        .any(|x| x.rule == CorrectionRule::Restart && x.source == TermSource::User));
    // A routine that closes an app: the on-screen source stays, and it
    // asks.
    let mut m = corrected_matcher(vec![with_alias(
        "Slack",
        TermSource::OnScreen,
        "slak",
        0.99,
    )]);
    let ds = feed(&mut m, &utterance("quick close slak"));
    assert_eq!(fired(&ds), ["slack.close"], "{ds:#?}");
    for d in ds.iter().filter(|d| d.fires()) {
        let c = d.correction.as_ref().expect("shown");
        assert!(
            c.corrections.iter().any(|x| !x.source.may_be_stored()),
            "{c:#?}"
        );
        assert!(d.confirm_correction, "{d:#?}");
    }
}

/// A restart alone is labelled as one, from the user, and is never
/// learned or unlearned as an alias.
#[test]
fn a_restart_alone_is_labelled_and_never_learned() {
    let mut m = corrected_matcher(vec![term("Safari", TermSource::InstalledApp)]);
    let ds = feed(&mut m, &utterance("quick quit safari"));
    let d = ds.iter().find(|d| d.fires()).expect("fires");
    let c = d.correction.as_ref().expect("shown");
    let [x] = c.corrections.as_slice() else {
        panic!("{c:#?}")
    };
    // Only the dropped word, nothing written for it.
    assert_eq!(
        (x.first_word, x.last_word, x.canonical.as_str()),
        (0, 0, "")
    );
    assert_eq!(rebuild(&c.raw, &c.corrections, &[]), "quit safari");
    assert_eq!(rebuild(&c.raw, &c.corrections, &[0]), "quick quit safari");
    assert_eq!(
        (x.rule, x.source, x.heard.as_str(), c.text.as_str()),
        (
            CorrectionRule::Restart,
            TermSource::User,
            "quick",
            "quit safari"
        )
    );
    assert!(d.confirm_correction);
    assert!(learn_from_success(c).is_empty());
    assert!(!reflex_match::vocab::learns(CorrectionRule::Restart));
    let u = undo(x, None);
    assert_eq!(u.change, 0.0);
}

/// The app's rebuild of a transcript from its corrections (its `revert`):
/// every entry not in `undo` replaces its words by its canonical form,
/// empty for dropped words. Entries must not overlap.
fn rebuild(raw: &str, corrections: &[reflex_types::Correction], undo: &[usize]) -> String {
    let words: Vec<&str> = raw.split_whitespace().collect();
    let mut sorted: Vec<(usize, &reflex_types::Correction)> =
        corrections.iter().enumerate().collect();
    sorted.sort_by_key(|(_, c)| c.first_word);
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    for (k, c) in sorted {
        assert!(c.first_word >= i, "overlapping entries: {corrections:#?}");
        out.extend(words[i..c.first_word].iter().map(|w| (*w).to_owned()));
        if undo.contains(&k) {
            out.extend(
                words[c.first_word..=c.last_word]
                    .iter()
                    .map(|w| (*w).to_owned()),
            );
        } else if !c.canonical.is_empty() {
            out.push(c.canonical.clone());
        }
        i = c.last_word + 1;
    }
    out.extend(words[i..].iter().map(|w| (*w).to_owned()));
    out.join(" ")
}

/// A merged on-screen correction and restart: the entries never overlap,
/// so reverting the on-screen one (what the app stores and what it sends
/// to a planner) leaves the on-screen name nowhere, and its `confirm`
/// mark follows it.
#[test]
fn a_restart_with_an_on_screen_correction_reverts_cleanly() {
    let mut m = corrected_matcher(vec![with_alias(
        "Grafana",
        TermSource::OnScreen,
        "graffana",
        0.99,
    )]);
    m.set_frontmost_app(Some("safari".into()));
    let ds = feed(
        &mut m,
        &utterance("quick quick search the web for rust graffana"),
    );
    let d = ds
        .iter()
        .find(|d| d.fires())
        .unwrap_or_else(|| panic!("{ds:#?}"));
    let c = d.correction.as_ref().expect("shown");
    assert_eq!(c.raw, "quick quick search the web for rust graffana");
    assert_eq!(c.text, "search the web for rust Grafana");
    assert_eq!(rebuild(&c.raw, &c.corrections, &[]), c.text);
    let unstorable: Vec<usize> = (0..c.corrections.len())
        .filter(|&i| !c.corrections[i].source.may_be_stored())
        .collect();
    assert_eq!(unstorable.len(), 1, "{c:#?}");
    let record = rebuild(&c.raw, &c.corrections, &unstorable);
    assert_eq!(record, "search the web for rust graffana");
    for x in &c.corrections {
        if x.rule == CorrectionRule::Restart {
            assert!(!x.canonical.contains("Grafana") && !x.heard.contains("Grafana"));
            assert_eq!(x.source, TermSource::User);
        }
    }
    // Learnable: no restart, no on-screen entry.
    assert!(learn_from_success(c)
        .iter()
        .all(|(canonical, _)| canonical != "Grafana"));
}
