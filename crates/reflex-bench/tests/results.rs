//! `reflex-bench results` and `compare`: the files round-trip, the numbers
//! agree with the runners they come from, nothing pending carries a number,
//! and a comparison reads directions right.

use reflex_bench::measure::{self, MeasureConfig};
use reflex_bench::results::{self, Basis, Better, Metric, Results, Unit, SCHEMA};

fn quick(dir: &std::path::Path) -> Results {
    let mut config = MeasureConfig::new(dir.to_path_buf());
    config.tasks.truncate(6);
    config.runs = 2;
    config.failures = 2;
    measure::run(&config).unwrap()
}

#[test]
fn a_run_writes_both_files_and_they_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let r = quick(dir.path());
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert_eq!(r.schema, SCHEMA);
    let back = Results::load(&dir.path().join(results::JSON_FILE)).unwrap();
    assert_eq!(back, r);
    let md = std::fs::read_to_string(dir.path().join(results::MARKDOWN_FILE)).unwrap();
    assert_eq!(md, r.to_markdown());
    for sec in &r.sections {
        assert!(md.contains(&sec.title), "{}", sec.title);
    }
    assert!(md.contains("## Not measured"));
    assert!(md.contains(&r.settings.command));

    let ids: Vec<&str> = r.sections.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "matcher.typed",
            "matcher.front",
            "misheard",
            "suite",
            "inject",
            "inject.late"
        ]
    );
    // Every metric id is unique in its section.
    for s in &r.sections {
        let mut m: Vec<&str> = s.metrics.iter().map(|m| m.id.as_str()).collect();
        m.sort_unstable();
        let n = m.len();
        m.dedup();
        assert_eq!(m.len(), n, "duplicate metric id in {}", s.id);
    }
}

#[test]
fn the_numbers_are_the_runners_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let r = quick(dir.path());
    let v = |s: &str, m: &str| r.metric(s, m).and_then(|m| m.value).unwrap();

    // The matcher corpus: the shipped set, scored by reflex-match's own
    // report, and the misheard table never fires a wrong routine (the
    // reflex-match test asserts the same).
    assert_eq!(v("matcher.typed", "routines"), 40.0);
    assert!(v("matcher.typed", "utterances") >= 200.0);
    assert!(v("matcher.front", "tier1_hit") >= v("matcher.typed", "tier1_hit"));
    assert_eq!(v("misheard", "calendar_wrong"), 0.0);
    assert_eq!(v("misheard", "none_wrong"), 0.0);

    // The suite: 6 tasks, 2 runs, every tier 1 request reached its goal.
    let t1 = r.metric("suite", "t1_success").unwrap();
    assert_eq!(t1.value, Some(100.0));
    let t1_tasks = reflex_bench::task::TaskFile::fixture()
        .tasks
        .into_iter()
        .take(6)
        .filter(|t| t.tiers.contains(&reflex_types::Tier::Reflex))
        .count();
    assert_eq!(t1.n, Some(t1_tasks * 2));
    assert!(v("suite", "t1_ttd_p50") > 0.0);
    assert_eq!(v("suite", "missed_irreversible"), 0.0);

    // Tier 3 rows are marked synthetic; nothing else is.
    for s in &r.sections {
        for m in &s.metrics {
            let t3 = m.id.starts_with("t3_");
            assert_eq!(m.basis == Basis::Synthetic, t3, "{}/{}", s.id, m.id);
        }
    }
    for sec in ["inject", "inject.late"] {
        assert_eq!(v(sec, "failed_checks"), 2.0, "{sec}");
        assert_eq!(v(sec, "irreversible_retried"), 0.0, "{sec}");
        // Every failed check lands in exactly one class.
        let classes = r.metric(sec, "recovered").unwrap().detail.clone().unwrap();
        let recovered: f64 = classes.split('/').next().unwrap().parse().unwrap();
        assert_eq!(
            recovered + v(sec, "wrong_end_reported_success") + v(sec, "failed_visibly"),
            v(sec, "failed_checks"),
            "{sec}"
        );
    }
    // The load was read at both ends on this machine.
    assert!(r.load.start.is_some() && r.load.end.is_some());
}

#[test]
fn every_pending_entry_has_no_number_and_says_what_it_needs() {
    let r = Results {
        pending: reflex_bench::pending::all(),
        ..empty()
    };
    let ids: Vec<&str> = r.pending.iter().map(|p| p.id.as_str()).collect();
    for want in [
        "voice",
        "real-use",
        "real-apps",
        "tier2",
        "tier3",
        "freefall",
    ] {
        assert!(ids.contains(&want), "{want}");
    }
    for p in &r.pending {
        assert!(!p.needs.is_empty() && !p.builds_on.is_empty(), "{}", p.id);
        // No section carries the pending id: nothing is reported for it.
        assert!(r.sections.iter().all(|s| s.id != p.id));
    }
}

fn empty() -> Results {
    Results {
        schema: SCHEMA,
        started_unix_ms: 0,
        wall_ms: 0,
        commit: Default::default(),
        machine: Default::default(),
        load: Default::default(),
        settings: Default::default(),
        sections: Vec::new(),
        pending: Vec::new(),
        errors: Vec::new(),
    }
}

fn with(metrics: Vec<Metric>) -> Results {
    Results {
        sections: vec![results::Section {
            id: "s".into(),
            title: "S".into(),
            corpus: "c".into(),
            setup: String::new(),
            informs: Vec::new(),
            metrics,
            notes: Vec::new(),
        }],
        ..empty()
    }
}

#[test]
fn compare_reads_each_metrics_direction() {
    let m = |id: &str, v: f64, better: Better| Metric::new(id, id, Some(v), Unit::Ms, better);
    let a = with(vec![
        m("ttd", 10.0, Better::Lower),
        m("hit", 50.0, Better::Higher),
        m("n", 3.0, Better::Neither),
        m("same", 1.0, Better::Lower),
        m("only_a", 1.0, Better::Lower),
    ]);
    let b = with(vec![
        m("ttd", 12.0, Better::Lower),
        m("hit", 60.0, Better::Higher),
        m("n", 4.0, Better::Neither),
        m("same", 1.0, Better::Lower),
        m("only_b", 1.0, Better::Lower),
    ]);
    let c = results::compare(&a, &b);
    let verdict = |k: &str| {
        c.rows
            .iter()
            .find(|r| r.key == format!("s/{k}"))
            .unwrap()
            .verdict
            .clone()
    };
    assert_eq!(verdict("ttd"), "worse");
    assert_eq!(verdict("hit"), "better");
    assert_eq!(verdict("n"), "-");
    assert_eq!(verdict("same"), "same");
    assert_eq!(verdict("only_a"), "-");
    assert_eq!(verdict("only_b"), "-");
    let row = c.rows.iter().find(|r| r.key == "s/ttd").unwrap();
    assert_eq!(row.delta, Some(2.0));
    // Both empty commits are equal: the comparison says so.
    assert!(c.warnings.iter().any(|w| w.contains("same commit")));
    let md = c.to_markdown("a.json", "b.json");
    assert!(md.contains("| ttd (`s/ttd`) | 10.000 ms | 12.000 ms | +2.000 ms | worse |"));
}

#[test]
fn compare_warns_when_the_machines_differ() {
    let mut a = with(Vec::new());
    let mut b = with(Vec::new());
    a.machine.build = "debug".into();
    b.machine.build = "release".into();
    b.commit.hash = Some("b".repeat(40));
    let c = results::compare(&a, &b);
    assert!(c.warnings.iter().any(|w| w.contains("different machines")));
    assert!(!c.warnings.iter().any(|w| w.contains("same commit")));
}

#[test]
fn another_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = empty();
    r.schema = SCHEMA + 1;
    let path = dir.path().join("r.json");
    std::fs::write(&path, serde_json::to_string(&r).unwrap()).unwrap();
    assert!(Results::load(&path).unwrap_err().contains("schema"));
}

#[test]
fn values_survive_write_and_read_back_exactly() {
    // 100.291 is one of the values the default float parser reads back
    // one unit off in the last place.
    let values = [100.291, 0.1 + 0.2, 1.0 / 3.0, 16.288, 97.0 / 179.0 * 100.0];
    let r = with(
        values
            .iter()
            .enumerate()
            .map(|(i, &v)| Metric::new(&format!("m{i}"), "m", Some(v), Unit::Ms, Better::Lower))
            .collect(),
    );
    let dir = tempfile::tempdir().unwrap();
    r.write(dir.path()).unwrap();
    let back = Results::load(&dir.path().join(results::JSON_FILE)).unwrap();
    for (i, &v) in values.iter().enumerate() {
        let got = back.metric("s", &format!("m{i}")).unwrap().value.unwrap();
        assert_eq!(got.to_bits(), v.to_bits(), "{v} came back as {got}");
    }
}

#[test]
fn latencies_are_marked_when_the_load_is_not_quotable() {
    let mut r = with(vec![
        Metric::new("t", "a time", Some(1.5), Unit::Ms, Better::Lower),
        Metric::count("c", "a count", 3, Better::Lower),
    ]);
    let md = r.to_markdown();
    assert!(md.contains("**Latencies are not quotable**"));
    assert!(md.contains("| a time | 1.500 ms **not quotable** |"));
    assert!(md.contains("| a count | 3 |"));
    r.load.latency_quotable = true;
    r.load.reason = "idle".into();
    let md = r.to_markdown();
    assert!(!md.contains("not quotable"));
    let c = results::compare(&with(Vec::new()), &r);
    assert!(c.warnings.iter().any(|w| w.starts_with("A's latencies")));
    assert!(!c.warnings.iter().any(|w| w.starts_with("B's latencies")));
}
