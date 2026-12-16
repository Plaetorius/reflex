//! A local spend guard for tier 3: estimated cost of every call, a monthly
//! ledger on disk, and limits checked before anything is sent.
//!
//! Costs are estimates from the provider's listed prices ([`PriceCard`]),
//! not the provider's bill. The authoritative limit is the monthly spend
//! limit set in the provider's console; this guard is a second, local one.

use super::{PriceCard, TurnUsage};
use reflex_types::LlmError;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Why the spend guard refused a call. Raised before anything is sent.
///
/// `Display` gives one line that names the limit and the amounts, and
/// never a key or request text. Planner calls must return
/// `reflex_types::LlmError`; there it becomes `LlmError::Provider` with
/// this text (see `From<BudgetRefusal> for LlmError`), and the typed value
/// is kept by `AnthropicProvider::last_budget_refusal`.
#[derive(Debug, Clone, PartialEq)]
pub enum BudgetRefusal {
    /// The call's worst-case cost is above the per-request limit.
    PerRequest {
        /// Worst-case cost of the call.
        estimate_usd: f64,
        /// The per-request limit.
        limit_usd: f64,
    },
    /// Today's spend (UTC) plus the call would pass the daily limit.
    Daily {
        /// Spent today.
        spent_usd: f64,
        /// The daily limit.
        limit_usd: f64,
    },
    /// This month's spend (UTC) plus the call would pass the monthly limit.
    Monthly {
        /// Spent this month.
        spent_usd: f64,
        /// The monthly limit.
        limit_usd: f64,
    },
    /// The ledger exists but cannot be read: every call is refused until
    /// it can.
    LedgerUnreadable,
    /// The ledger has a damaged line (other than a cut-off last line):
    /// every call is refused until it is fixed.
    LedgerDamaged {
        /// The damaged line, from 1.
        line: usize,
    },
}

impl std::fmt::Display for BudgetRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BudgetRefusal::PerRequest {
                estimate_usd,
                limit_usd,
            } => write!(
                f,
                "fallback call could cost up to ${estimate_usd:.4}, above the per-request limit ${limit_usd:.4}"
            ),
            BudgetRefusal::Daily {
                spent_usd,
                limit_usd,
            } => write!(
                f,
                "daily fallback budget reached: ${spent_usd:.2} of ${limit_usd:.2}"
            ),
            BudgetRefusal::Monthly {
                spent_usd,
                limit_usd,
            } => write!(
                f,
                "monthly fallback budget reached: ${spent_usd:.2} of ${limit_usd:.2}"
            ),
            BudgetRefusal::LedgerUnreadable => write!(
                f,
                "fallback spend ledger cannot be read; calls are refused until it can"
            ),
            BudgetRefusal::LedgerDamaged { line } => write!(
                f,
                "fallback spend ledger is damaged at line {line}; calls are refused until it is fixed"
            ),
        }
    }
}

impl std::error::Error for BudgetRefusal {}

impl From<BudgetRefusal> for LlmError {
    fn from(r: BudgetRefusal) -> Self {
        LlmError::Provider(r.to_string())
    }
}

/// Spend limits, in US dollars of estimated cost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudgetLimits {
    /// Most one call may cost at worst (input estimated from the request
    /// size, output at `max_tokens`). A call above it is refused. The
    /// planner holds a whole request to the same amount
    /// (`PlannerConfig::max_request_cost_usd`).
    pub per_request_usd: f64,
    /// Most spent in one day (UTC).
    pub per_day_usd: f64,
    /// Most spent in one month (UTC).
    pub per_month_usd: f64,
    /// Fraction of the day or month limit at which a warning is raised.
    pub warn_at: f64,
}

impl Default for BudgetLimits {
    fn default() -> Self {
        BudgetLimits {
            per_request_usd: 0.02,
            per_day_usd: 0.50,
            per_month_usd: 10.0,
            warn_at: 0.8,
        }
    }
}

/// One call in the ledger. Holds no request or response text.
#[derive(Debug, Clone, PartialEq)]
pub struct SpendRecord {
    /// When the call ended, in Unix milliseconds.
    pub at_unix_ms: u64,
    /// Model id.
    pub model: String,
    /// Which planner request the call belonged to: the request's start
    /// time in Unix milliseconds, shared by all its calls.
    pub request: u64,
    /// Token counts the API reported (output estimated at `max_tokens`
    /// when the stream was cut before the API reported it).
    pub usage: TurnUsage,
    /// Estimated cost in US dollars.
    pub cost_usd: f64,
}

/// Which period a limit or warning is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    /// The current UTC day.
    Day,
    /// The current UTC month.
    Month,
}

/// Raised once per period when spend crosses `warn_at` of its limit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudgetWarning {
    /// The period.
    pub period: Period,
    /// Spent so far in it.
    pub spent_usd: f64,
    /// Its limit.
    pub limit_usd: f64,
}

/// Spend so far, for the app's doctor and menu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpendReport {
    /// Estimated spend today (UTC).
    pub today_usd: f64,
    /// Estimated spend this month (UTC).
    pub month_usd: f64,
    /// Calls today.
    pub calls_today: u64,
    /// Calls this month.
    pub calls_month: u64,
    /// Planner requests this month.
    pub requests_month: u64,
    /// Average estimated cost of one call this month.
    pub avg_per_call_usd: Option<f64>,
    /// Average estimated cost of one fallback request this month.
    pub avg_per_request_usd: Option<f64>,
    /// The limits.
    pub limits: BudgetLimits,
    /// True when today or this month is at or above `warn_at`.
    pub warning: bool,
}

type Clock = Box<dyn Fn() -> u64 + Send + Sync>;
type OnWarning = Box<dyn Fn(&BudgetWarning) + Send + Sync>;

#[derive(Default)]
struct State {
    /// Calls recorded by this process.
    mine: Vec<SpendRecord>,
    /// Latest time seen, in the ledger or on the clock.
    latest_ms: u64,
    warned_day: Option<u64>,
    warned_month: Option<(i64, u32)>,
}

/// The guard. Shared by a provider and its sessions behind an `Arc`.
///
/// Rules that keep a month from being reset to zero by accident:
///
/// - Time never goes backwards for the guard: "now" is the later of the
///   clock and the latest call in the ledger, so setting the clock back
///   keeps the current month's spend.
/// - The ledger is re-read before every check, and the guard counts the
///   larger of what the ledger says and what this process recorded, so a
///   ledger deleted or truncated while the app runs changes nothing until
///   restart.
/// - A ledger that exists but cannot be read, or has a damaged line other
///   than a cut-off last line, refuses every call until it is fixed.
/// - A ledger missing at start looks exactly like a first start and is
///   counted as zero; the console limit is the backstop for that case.
/// - Setting the clock forward into a new month does start that month.
pub struct SpendGuard {
    limits: BudgetLimits,
    ledger: Option<PathBuf>,
    clock: Clock,
    on_warning: Option<OnWarning>,
    state: Mutex<State>,
    /// Planning turns open right now, on any session sharing this guard.
    planning_turns: AtomicUsize,
    /// Last time planning was active, in Unix ms (0: never).
    planning_last_ms: AtomicU64,
}

/// How long after the last planning activity planning still counts as in
/// flight for [`SpendGuard::planning_busy`]: a request runs several model
/// turns with the step's execution between them, and nothing marks its
/// end, so a quiet gap this long is taken as the end.
pub const PLANNING_QUIET_MS: u64 = 15_000;

/// Marks one planning turn as open on a guard until dropped.
/// See [`SpendGuard::planning_turn`].
#[derive(Debug)]
pub struct PlanningTurn(Arc<SpendGuard>);

impl Drop for PlanningTurn {
    fn drop(&mut self) {
        self.0.note_planning();
        self.0.planning_turns.fetch_sub(1, Ordering::SeqCst);
    }
}

impl std::fmt::Debug for SpendGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpendGuard")
            .field("limits", &self.limits)
            .field("ledger", &self.ledger)
            .finish_non_exhaustive()
    }
}

/// The ledger file name.
pub const LEDGER_FILE: &str = "tier3-spend.tsv";

impl SpendGuard {
    /// A guard with these limits and a ledger at `ledger` (`None` keeps it
    /// in memory only, for this process). Uses the system clock.
    pub fn new(limits: BudgetLimits, ledger: Option<PathBuf>) -> Self {
        SpendGuard {
            limits,
            ledger,
            clock: Box::new(reflex_types::now_unix_ms),
            on_warning: None,
            state: Mutex::new(State::default()),
            planning_turns: AtomicUsize::new(0),
            planning_last_ms: AtomicU64::new(0),
        }
    }

    /// The default ledger: `~/Library/Application Support/Reflex/`
    /// [`LEDGER_FILE`]. `None` when `HOME` is not set.
    pub fn default_ledger_path() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library/Application Support/Reflex")
                .join(LEDGER_FILE),
        )
    }

    /// The default guard: default limits, default ledger.
    pub fn with_defaults() -> Self {
        SpendGuard::new(BudgetLimits::default(), SpendGuard::default_ledger_path())
    }

    /// Replaces the clock (Unix milliseconds). For tests.
    pub fn with_clock(mut self, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    /// Called once per day and once per month when spend crosses
    /// `warn_at` of the limit.
    pub fn with_warning(mut self, f: impl Fn(&BudgetWarning) + Send + Sync + 'static) -> Self {
        self.on_warning = Some(Box::new(f));
        self
    }

    /// The limits.
    pub fn limits(&self) -> BudgetLimits {
        self.limits
    }

    /// The ledger path, when there is one.
    pub fn ledger_path(&self) -> Option<&Path> {
        self.ledger.as_deref()
    }

    /// Marks a planning turn as open until the returned value is dropped.
    /// The Claude session holds one for each turn it streams.
    pub fn planning_turn(self: &Arc<Self>) -> PlanningTurn {
        self.planning_turns.fetch_add(1, Ordering::SeqCst);
        self.note_planning();
        PlanningTurn(Arc::clone(self))
    }

    /// Notes planning activity now, such as the start of a request.
    pub fn note_planning(&self) {
        self.planning_last_ms
            .fetch_max((self.clock)(), Ordering::SeqCst);
    }

    /// True while a planning turn is open on a session sharing this guard,
    /// or planning was active less than [`PLANNING_QUIET_MS`] ago.
    /// Background work such as spoken-form generation does not start then.
    pub fn planning_busy(&self) -> bool {
        if self.planning_turns.load(Ordering::SeqCst) > 0 {
            return true;
        }
        let last = self.planning_last_ms.load(Ordering::SeqCst);
        last != 0 && (self.clock)().saturating_sub(last) < PLANNING_QUIET_MS
    }

    /// Refuses a call whose worst-case cost `estimate_usd` would break a
    /// limit. Called before anything is sent.
    pub fn check(&self, estimate_usd: f64) -> Result<(), BudgetRefusal> {
        let l = self.limits;
        if estimate_usd > l.per_request_usd {
            return Err(BudgetRefusal::PerRequest {
                estimate_usd,
                limit_usd: l.per_request_usd,
            });
        }
        let t = self.totals()?;
        if t.month + estimate_usd > l.per_month_usd {
            return Err(BudgetRefusal::Monthly {
                spent_usd: t.month,
                limit_usd: l.per_month_usd,
            });
        }
        if t.day + estimate_usd > l.per_day_usd {
            return Err(BudgetRefusal::Daily {
                spent_usd: t.day,
                limit_usd: l.per_day_usd,
            });
        }
        Ok(())
    }

    /// Records a call: appends it to the ledger and raises a warning when a
    /// period crosses `warn_at`. The call is kept in memory even when the
    /// ledger cannot be written, and the error is returned.
    pub fn record(&self, rec: SpendRecord) -> Result<(), LlmError> {
        {
            let mut s = lock(&self.state);
            s.latest_ms = s.latest_ms.max(rec.at_unix_ms);
            s.mine.push(rec.clone());
        }
        let written = match &self.ledger {
            Some(path) => append(path, &rec),
            None => Ok(()),
        };
        self.warn()?;
        written
    }

    /// Spend so far.
    pub fn report(&self) -> Result<SpendReport, LlmError> {
        let t = self.totals()?;
        let l = self.limits;
        Ok(SpendReport {
            today_usd: t.day,
            month_usd: t.month,
            calls_today: t.calls_day,
            calls_month: t.calls_month,
            requests_month: t.requests_month,
            avg_per_call_usd: (t.calls_month > 0).then(|| t.month / t.calls_month as f64),
            avg_per_request_usd: (t.requests_month > 0).then(|| t.month / t.requests_month as f64),
            limits: l,
            warning: t.day >= l.warn_at * l.per_day_usd || t.month >= l.warn_at * l.per_month_usd,
        })
    }

    fn warn(&self) -> Result<(), LlmError> {
        let t = self.totals()?;
        let l = self.limits;
        let mut fire = Vec::new();
        {
            let mut s = lock(&self.state);
            if t.month >= l.warn_at * l.per_month_usd && s.warned_month != Some(t.month_key) {
                s.warned_month = Some(t.month_key);
                fire.push(BudgetWarning {
                    period: Period::Month,
                    spent_usd: t.month,
                    limit_usd: l.per_month_usd,
                });
            }
            if t.day >= l.warn_at * l.per_day_usd && s.warned_day != Some(t.day_key) {
                s.warned_day = Some(t.day_key);
                fire.push(BudgetWarning {
                    period: Period::Day,
                    spent_usd: t.day,
                    limit_usd: l.per_day_usd,
                });
            }
        }
        if let Some(f) = &self.on_warning {
            for w in &fire {
                f(w);
            }
        }
        Ok(())
    }

    fn totals(&self) -> Result<Totals, BudgetRefusal> {
        let from_file = match &self.ledger {
            Some(path) => read_ledger(path)?,
            None => Vec::new(),
        };
        let mut s = lock(&self.state);
        let latest_file = from_file.iter().map(|r| r.at_unix_ms).max().unwrap_or(0);
        s.latest_ms = s.latest_ms.max(latest_file).max((self.clock)());
        let now = s.latest_ms;
        let a = Totals::of(&from_file, now);
        let b = Totals::of(&s.mine, now);
        Ok(Totals::max(a, b))
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Totals {
    day: f64,
    month: f64,
    calls_day: u64,
    calls_month: u64,
    requests_month: u64,
    day_key: u64,
    month_key: (i64, u32),
}

impl Totals {
    fn of(records: &[SpendRecord], now_ms: u64) -> Totals {
        let day_key = now_ms / 86_400_000;
        let month_key = year_month(now_ms);
        let mut t = Totals {
            day_key,
            month_key,
            ..Totals::default()
        };
        let mut requests = std::collections::BTreeSet::new();
        for r in records {
            if year_month(r.at_unix_ms) == month_key {
                t.month += r.cost_usd;
                t.calls_month += 1;
                requests.insert(r.request);
                if r.at_unix_ms / 86_400_000 == day_key {
                    t.day += r.cost_usd;
                    t.calls_day += 1;
                }
            }
        }
        t.requests_month = requests.len() as u64;
        t
    }

    /// Field by field, the larger of two counts of the same period.
    fn max(a: Totals, b: Totals) -> Totals {
        Totals {
            day: a.day.max(b.day),
            month: a.month.max(b.month),
            calls_day: a.calls_day.max(b.calls_day),
            calls_month: a.calls_month.max(b.calls_month),
            requests_month: a.requests_month.max(b.requests_month),
            ..a
        }
    }
}

/// UTC year and month of a Unix time in milliseconds.
pub fn year_month(unix_ms: u64) -> (i64, u32) {
    // Days to civil date (H. Hinnant's algorithm), proleptic Gregorian.
    let z = (unix_ms / 86_400_000) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m)
}

fn lock(m: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn clean_model(m: &str) -> String {
    m.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
        .take(100)
        .collect()
}

/// One ledger line: version, time, model, request, the four token counts
/// and the estimated cost, tab-separated.
pub fn ledger_line(r: &SpendRecord) -> String {
    let u = &r.usage;
    format!(
        "v1\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.6}\n",
        r.at_unix_ms,
        clean_model(&r.model),
        r.request,
        u.input_tokens,
        u.cache_creation_input_tokens,
        u.cache_read_input_tokens,
        u.output_tokens,
        r.cost_usd
    )
}

fn parse_line(line: &str) -> Option<SpendRecord> {
    let f: Vec<&str> = line.split('\t').collect();
    if f.len() != 9 || f[0] != "v1" {
        return None;
    }
    let n = |i: usize| f[i].parse::<u64>().ok();
    let cost: f64 = f[8].parse().ok()?;
    if !cost.is_finite() || cost < 0.0 {
        return None;
    }
    Some(SpendRecord {
        at_unix_ms: n(1)?,
        model: f[2].to_owned(),
        request: n(3)?,
        usage: TurnUsage {
            input_tokens: n(4)?,
            cache_creation_input_tokens: n(5)?,
            cache_read_input_tokens: n(6)?,
            output_tokens: n(7)?,
        },
        cost_usd: cost,
    })
}

fn read_ledger(path: &Path) -> Result<Vec<SpendRecord>, BudgetRefusal> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(BudgetRefusal::LedgerUnreadable),
    };
    let complete = text.ends_with('\n');
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match parse_line(line) {
            Some(r) => out.push(r),
            // A crash can leave the last line cut off.
            None if i + 1 == lines.len() && !complete => {}
            None => return Err(BudgetRefusal::LedgerDamaged { line: i + 1 }),
        }
    }
    Ok(out)
}

fn append(path: &Path, rec: &SpendRecord) -> Result<(), LlmError> {
    let fail = || LlmError::Provider("fallback spend ledger cannot be written".into());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|_| fail())?;
    }
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|_| fail())?;
    // A previous crash may have left a cut-off last line: drop it, so the
    // new line does not land after a damaged one.
    let text = std::fs::read(path).map_err(|_| fail())?;
    if text.last().is_some_and(|&b| b != b'\n') {
        let keep = text.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        f.set_len(keep as u64).map_err(|_| fail())?;
    }
    f.write_all(ledger_line(rec).as_bytes())
        .and_then(|()| f.sync_data())
        .map_err(|_| fail())
}

/// Worst-case cost of one call: every input token billed at the higher of
/// the input and cache-write prices, with the input counted from the body
/// size at 3 bytes a token (text averages about 4 for English, so this
/// errs high), and `max_tokens` of output.
pub fn worst_case_cost(prices: &PriceCard, body_bytes: usize, max_tokens: u32) -> f64 {
    let input = (body_bytes as u64).div_ceil(3);
    let p = match prices.long {
        Some((above, long)) if input > above => long,
        _ => prices.normal,
    };
    (input as f64 * p.input.max(p.cache_write) + f64::from(max_tokens) * p.output) / 1_000_000.0
}
