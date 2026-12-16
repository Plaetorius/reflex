//! Vocabulary correction bench (D35): term error rate before and after
//! correction, false corrections on clean requests, and the time of
//! `Corrector::correct` with 2,000 terms.
//!
//! The utterances and terms are author-written, not real transcripts.

use reflex_match::bench;
use reflex_match::vocab::{Context, CorrectConfig, Corrected, Corrector, Vocabulary};
use reflex_match::{MatchConfig, Matcher};
use reflex_types::{Term, TermSource};
use serde::Deserialize;
use std::process::ExitCode;
use std::time::Instant;

const TERMS: &str = include_str!("../../data/terms.json");
const SET: &str = include_str!("../../data/corrections.jsonl");
const NOW: u64 = 1_765_800_000_000;

#[derive(Deserialize)]
struct TermsFile {
    terms: Vec<Term>,
}

#[derive(Deserialize)]
struct Row {
    id: String,
    raw: String,
    term: Option<String>,
}

/// True when `text` holds `term` as whole words, ignoring case.
fn holds(text: &str, term: &str) -> bool {
    let t: Vec<String> = text.split_whitespace().map(norm).collect();
    let k: Vec<String> = term.split_whitespace().map(norm).collect();
    !k.is_empty() && t.windows(k.len()).any(|w| w == k.as_slice())
}

fn norm(w: &str) -> String {
    w.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Deterministic made-up project and people names, to grow the vocabulary,
/// none equal to a name in `taken`.
fn synthetic(n: usize, taken: &[Term]) -> Vec<Term> {
    let mut seen: std::collections::HashSet<String> =
        taken.iter().map(|t| t.canonical.clone()).collect();
    const SYL: &[&str] = &[
        "zor", "bel", "quin", "tav", "mor", "lex", "rin", "dax", "vel", "kor", "sip", "ul", "fen",
        "gra", "hol", "jun", "nim", "pax", "rho", "sol", "tek", "vor", "wix", "yor", "zan", "cal",
        "dri", "eph", "fal", "gim",
    ];
    let mut s: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let a = SYL[(next() % SYL.len() as u64) as usize];
        let b = SYL[(next() % SYL.len() as u64) as usize];
        let c = SYL[(next() % SYL.len() as u64) as usize];
        let name = match next() % 4 {
            0 => format!("{}{}{}", cap(a), b, c),
            1 => format!("{}{}", cap(a), cap(b)),
            2 => format!("{a}-{b}{}", next() % 10),
            _ => format!("{} {}{}", cap(a), cap(b), c),
        };
        let source = if next() % 2 == 0 {
            TermSource::Project
        } else {
            TermSource::Entity
        };
        if seen.insert(name.clone()) {
            out.push(Term::new(&name, source));
        }
    }
    out
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    let i = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[i]
}

struct Score {
    planted: usize,
    before: usize,
    after: usize,
    wrong: usize,
    clean: usize,
    changed: usize,
    p50: f64,
    p95: f64,
    max: f64,
}

fn run(
    corrector: &Corrector,
    vocab: &Vocabulary,
    ctx: &Context,
    rows: &[Row],
    verbose: bool,
) -> Score {
    let mut s = Score {
        planted: 0,
        before: 0,
        after: 0,
        wrong: 0,
        clean: 0,
        changed: 0,
        p50: 0.0,
        p95: 0.0,
        max: 0.0,
    };
    let mut times = Vec::new();
    for row in rows {
        let mut out: Option<Corrected> = None;
        // Five timed runs per request; every run is one sample.
        for _ in 0..5 {
            let t = Instant::now();
            let c = corrector.correct(&row.raw, vocab, ctx);
            times.push(t.elapsed().as_secs_f64() * 1e6);
            out = Some(c);
        }
        let c = out.expect("ran");
        match &row.term {
            Some(term) => {
                s.planted += 1;
                let before = holds(&row.raw, term);
                let after = holds(&c.text, term);
                s.before += usize::from(!before);
                s.after += usize::from(!after);
                let wrong = c.corrections.iter().any(|x| &x.canonical != term);
                s.wrong += usize::from(wrong);
                if verbose && (!after || wrong) {
                    println!("  {} {:?} -> {:?} (want {term})", row.id, row.raw, c.text);
                }
            }
            None => {
                s.clean += 1;
                s.changed += usize::from(c.changed());
                if verbose && c.changed() {
                    println!("  {} clean changed: {:?} -> {:?}", row.id, row.raw, c.text);
                }
            }
        }
    }
    s.p50 = pct(&mut times, 0.5);
    s.p95 = pct(&mut times, 0.95);
    s.max = pct(&mut times, 1.0);
    s
}

fn main() -> ExitCode {
    let verbose = std::env::args().any(|a| a == "--verbose");
    let base: Vec<Term> = match serde_json::from_str::<TermsFile>(TERMS) {
        Ok(f) => f.terms,
        Err(e) => {
            eprintln!("terms: {e}");
            return ExitCode::FAILURE;
        }
    };
    let rows: Vec<Row> = SET
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with("//"))
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let routines = match bench::parse_routines(bench::ROUTINES) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("routines: {e}");
            return ExitCode::FAILURE;
        }
    };
    let matcher = match Matcher::new(routines, None, MatchConfig::default()) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("matcher: {e}");
            return ExitCode::FAILURE;
        }
    };
    let relaxed = std::env::args().any(|a| a == "--relaxed");
    let config = CorrectConfig {
        exact_forms_may_hold_trigger_words: relaxed,
        ..CorrectConfig::default()
    };
    let corrector = Corrector::for_tier1(config, matcher.tier1());
    let ctx = Context {
        project: base
            .iter()
            .filter(|t| t.source == TermSource::Project)
            .map(|t| t.canonical.clone())
            .collect(),
        now_unix_ms: NOW,
        ..Context::default()
    };

    println!("reflex-match correction bench: author-written set, not real transcripts.");
    if relaxed {
        println!("--relaxed: exact multi-word spoken forms may hold trigger words");
    }
    println!(
        "{} requests with a planted mishearing, {} clean requests",
        rows.iter().filter(|r| r.term.is_some()).count(),
        rows.iter().filter(|r| r.term.is_none()).count()
    );
    let mut large = base.clone();
    large.extend(synthetic(2000 - base.len(), &base));
    for (label, terms) in [("shipped terms", base), ("2,000 terms", large)] {
        let t = Instant::now();
        let vocab = Vocabulary::build(terms);
        let build_ms = t.elapsed().as_secs_f64() * 1e3;
        if verbose {
            println!("{label}:");
        }
        let s = run(&corrector, &vocab, &ctx, &rows, verbose);
        println!();
        println!(
            "{label} ({} terms, {} distinct compact forms; index built in {build_ms:.1} ms)",
            vocab.len(),
            vocab.form_count()
        );
        println!(
            "  term error rate before   {:5.1}% ({}/{})",
            100.0 * s.before as f64 / s.planted as f64,
            s.before,
            s.planted
        );
        println!(
            "  term error rate after    {:5.1}% ({}/{})",
            100.0 * s.after as f64 / s.planted as f64,
            s.after,
            s.planted
        );
        println!(
            "  wrong term written       {:5.1}% ({}/{})",
            100.0 * s.wrong as f64 / s.planted as f64,
            s.wrong,
            s.planted
        );
        println!(
            "  false corrections, clean {:5.1}% ({}/{})",
            100.0 * s.changed as f64 / s.clean as f64,
            s.changed,
            s.clean
        );
        println!(
            "  correct() time           p50 {:.1} us  p95 {:.1} us  max {:.1} us ({} calls)",
            s.p50,
            s.p95,
            s.max,
            rows.len() * 5
        );
    }
    ExitCode::SUCCESS
}
