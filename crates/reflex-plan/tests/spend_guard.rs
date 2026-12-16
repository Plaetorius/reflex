//! The spend guard with a fake clock and fake usage: limits, the warning,
//! month rollover, clock changes, refusal before sending, and a ledger that
//! holds no request text.

use reflex_plan::anthropic::{
    ledger_line, worst_case_cost, year_month, BudgetLimits, BudgetRefusal, BudgetWarning, Period,
    PriceCard, SpendGuard, SpendRecord, TurnUsage,
};
use reflex_types::LlmError;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// 2025-12-15 12:00 UTC.
const DEC_15: u64 = 1_765_800_000_000;
const DAY: u64 = 86_400_000;

fn temp_ledger(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "reflex-plan-guard-{}-{name}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    dir.join("Reflex").join("tier3-spend.tsv")
}

fn guard(ledger: Option<PathBuf>, now: &Arc<AtomicU64>) -> SpendGuard {
    let clock = Arc::clone(now);
    SpendGuard::new(
        BudgetLimits {
            per_request_usd: 0.02,
            per_day_usd: 0.50,
            per_month_usd: 1.00,
            warn_at: 0.8,
        },
        ledger,
    )
    .with_clock(move || clock.load(Ordering::SeqCst))
}

fn call(at: u64, cost: f64) -> SpendRecord {
    SpendRecord {
        at_unix_ms: at,
        model: "claude-haiku-5-5".into(),
        request: at,
        usage: TurnUsage {
            input_tokens: 100,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: 2000,
            output_tokens: 50,
        },
        cost_usd: cost,
    }
}

fn message(e: LlmError) -> String {
    match e {
        LlmError::Provider(m) => m,
        other => panic!("{other:?}"),
    }
}

#[test]
fn dates_are_utc_calendar_months() {
    assert_eq!(year_month(DEC_15), (2025, 12));
    assert_eq!(year_month(0), (1970, 1));
    // 2024-02-29 23:59:59.999 UTC, then 2024-03-01.
    assert_eq!(year_month(1_709_251_199_999), (2024, 2));
    assert_eq!(year_month(1_709_251_200_000), (2024, 3));
}

#[test]
fn a_call_above_the_per_request_limit_is_refused_before_sending() {
    let now = Arc::new(AtomicU64::new(DEC_15));
    let g = guard(None, &now);
    let refusal = g.check(0.03).unwrap_err();
    assert_eq!(
        refusal,
        BudgetRefusal::PerRequest {
            estimate_usd: 0.03,
            limit_usd: 0.02
        }
    );
    let msg = message(refusal.into());
    assert!(msg.contains("per-request limit $0.0200"), "{msg}");
    assert!(g.check(0.01).is_ok());
    // A typical text turn's worst case is far below the default limit.
    let haiku = PriceCard::listed("claude-haiku-5-5").unwrap();
    let worst = worst_case_cost(&haiku, 40_000, 1024);
    assert!(worst < 0.003, "{worst}");
}

#[test]
fn day_and_month_limits_refuse_with_a_message_the_app_can_show() {
    let now = Arc::new(AtomicU64::new(DEC_15));
    let g = guard(None, &now);
    for i in 0..24 {
        g.record(call(DEC_15 + i, 0.02)).unwrap();
    }
    assert!(g.check(0.019).is_ok());
    g.record(call(DEC_15 + 24, 0.02)).unwrap();
    let refusal = g.check(0.001).unwrap_err();
    assert!(
        matches!(refusal, BudgetRefusal::Daily { spent_usd, limit_usd }
            if (spent_usd - 0.50).abs() < 1e-9 && limit_usd == 0.50),
        "{refusal:?}"
    );
    let msg = message(refusal.into());
    assert_eq!(msg, "daily fallback budget reached: $0.50 of $0.50");

    // Next days: each day is fresh, the month is not. A call already sent
    // is recorded even past a limit: its cost is real.
    for i in 0..24 {
        g.record(call(DEC_15 + DAY + i, 0.02)).unwrap();
    }
    now.store(DEC_15 + 2 * DAY, Ordering::SeqCst);
    g.record(call(DEC_15 + 2 * DAY, 0.03)).unwrap();
    let refusal = g.check(0.001).unwrap_err();
    assert!(
        matches!(refusal, BudgetRefusal::Monthly { limit_usd, .. } if limit_usd == 1.00),
        "{refusal:?}"
    );
    assert_eq!(
        refusal.to_string(),
        "monthly fallback budget reached: $1.01 of $1.00"
    );
}

#[test]
fn the_warning_fires_once_per_period_at_80_percent() {
    let now = Arc::new(AtomicU64::new(DEC_15));
    let seen: Arc<Mutex<Vec<BudgetWarning>>> = Arc::default();
    let sink = Arc::clone(&seen);
    let g = guard(None, &now).with_warning(move |w| sink.lock().unwrap().push(*w));
    g.record(call(DEC_15, 0.39)).unwrap();
    assert!(seen.lock().unwrap().is_empty());
    assert!(!g.report().unwrap().warning);
    g.record(call(DEC_15 + 1, 0.02)).unwrap();
    g.record(call(DEC_15 + 2, 0.02)).unwrap();
    let w = seen.lock().unwrap().clone();
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].period, Period::Day);
    assert!((w[0].spent_usd - 0.41).abs() < 1e-9 && w[0].limit_usd == 0.50);
    assert!(g.report().unwrap().warning);

    // Next day, same month: crossing 80% of the month warns once.
    now.store(DEC_15 + DAY, Ordering::SeqCst);
    g.record(call(DEC_15 + DAY, 0.40)).unwrap();
    let w = seen.lock().unwrap().clone();
    assert_eq!(
        w.iter().map(|w| w.period).collect::<Vec<_>>(),
        [Period::Day, Period::Month, Period::Day]
    );
}

#[test]
fn a_new_month_starts_at_zero_and_a_clock_set_back_does_not() {
    let now = Arc::new(AtomicU64::new(DEC_15));
    let path = temp_ledger("rollover");
    let g = guard(Some(path.clone()), &now);
    g.record(call(DEC_15, 0.49)).unwrap();
    assert!(g.check(0.019).is_err());

    // 20 days later: January.
    now.store(DEC_15 + 20 * DAY, Ordering::SeqCst);
    assert_eq!(year_month(DEC_15 + 20 * DAY), (2026, 1));
    let r = g.report().unwrap();
    assert_eq!((r.month_usd, r.calls_month), (0.0, 0));
    assert!(g.check(0.019).is_ok());

    // A January call, then a fresh process whose clock was set back into
    // December: the guard's time does not go back past the ledger's latest
    // call, so it stays in January and counts that call.
    g.record(call(DEC_15 + 20 * DAY, 0.10)).unwrap();
    now.store(DEC_15, Ordering::SeqCst);
    let g2 = guard(Some(path.clone()), &now);
    let r = g2.report().unwrap();
    assert!((r.month_usd - 0.10).abs() < 1e-9, "{r:?}");
    std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).ok();
}

#[test]
fn the_ledger_survives_a_restart_and_holds_no_request_text() {
    let now = Arc::new(AtomicU64::new(DEC_15));
    let path = temp_ledger("restart");
    let g = guard(Some(path.clone()), &now);
    g.record(call(DEC_15, 0.30)).unwrap();
    g.record(call(DEC_15 + 5, 0.10)).unwrap();
    drop(g);

    let g = guard(Some(path.clone()), &now);
    let r = g.report().unwrap();
    assert!((r.today_usd - 0.40).abs() < 1e-9);
    assert_eq!((r.calls_today, r.requests_month), (2, 2));
    assert!((r.avg_per_request_usd.unwrap() - 0.20).abs() < 1e-9);

    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        text,
        ledger_line(&call(DEC_15, 0.30)) + &ledger_line(&call(DEC_15 + 5, 0.10))
    );
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 9);
        // Only the version, the model id and numbers.
        assert!(fields
            .iter()
            .enumerate()
            .all(|(i, f)| i == 0 || i == 2 || f.parse::<f64>().is_ok()));
    }
    std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).ok();
}

#[test]
fn a_ledger_deleted_while_running_or_damaged_never_resets_spend() {
    let now = Arc::new(AtomicU64::new(DEC_15));
    let path = temp_ledger("damaged");
    let g = guard(Some(path.clone()), &now);
    g.record(call(DEC_15, 0.49)).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(g.check(0.019).is_err(), "memory still counts the spend");

    // A cut-off last line (a crash mid-write) is tolerated, and dropped by
    // the next write.
    std::fs::write(&path, ledger_line(&call(DEC_15, 0.01)) + "v1\t17658").unwrap();
    assert!(g.report().is_ok());
    g.record(call(DEC_15 + 1, 0.01)).unwrap();
    assert!(g.report().is_ok());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        ledger_line(&call(DEC_15, 0.01)) + &ledger_line(&call(DEC_15 + 1, 0.01))
    );

    // A damaged line in the middle refuses every call.
    std::fs::write(
        &path,
        "garbage\n".to_owned() + &ledger_line(&call(DEC_15, 0.01)),
    )
    .unwrap();
    let refusal = g.check(0.001).unwrap_err();
    assert_eq!(refusal, BudgetRefusal::LedgerDamaged { line: 1 });
    assert!(refusal.to_string().contains("damaged at line 1"));
    std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).ok();
}
