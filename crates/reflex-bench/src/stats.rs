//! Percentiles by the nearest-rank method, and how they are printed.
//!
//! Nearest rank: for `n` sorted samples and a percentile `p` in (0, 100],
//! the value is the sample at rank `ceil(p / 100 * n)` (ranks from one).
//! It is always one of the samples; nothing is interpolated.

use serde::Serialize;

/// Fewest samples for a p50 printed without a mark.
pub const MIN_SAMPLES_P50: usize = 5;

/// Fewest samples for a p95 printed without a mark. Below 20 samples the
/// nearest-rank p95 is the maximum.
pub const MIN_SAMPLES_P95: usize = 20;

/// The mark printed after a percentile computed over fewer samples than its
/// minimum.
pub const LOW_SAMPLE_MARK: &str = "*";

/// The nearest-rank percentile of samples already sorted ascending.
/// `None` when there is no sample. `p` is clamped to (0, 100].
pub fn nearest_rank(sorted: &[u64], p: f64) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let n = sorted.len();
    let p = if p.is_nan() {
        100.0
    } else {
        p.clamp(0.0, 100.0)
    };
    // Ranks are small integers: n fits in f64 exactly for any real log.
    let rank = ((p / 100.0) * n as f64).ceil() as usize;
    Some(sorted[rank.clamp(1, n) - 1])
}

/// Count, minimum, maximum, p50 and p95 of a set of samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Dist {
    /// Number of samples.
    pub n: usize,
    /// Smallest sample.
    pub min: u64,
    /// Largest sample.
    pub max: u64,
    /// Nearest-rank median.
    pub p50: u64,
    /// Nearest-rank 95th percentile.
    pub p95: u64,
    /// True when `n` is below [`MIN_SAMPLES_P50`].
    pub p50_low_n: bool,
    /// True when `n` is below [`MIN_SAMPLES_P95`].
    pub p95_low_n: bool,
}

impl Dist {
    /// The distribution of the samples, or `None` when there are none.
    pub fn of(samples: impl IntoIterator<Item = u64>) -> Option<Dist> {
        let mut v: Vec<u64> = samples.into_iter().collect();
        if v.is_empty() {
            return None;
        }
        v.sort_unstable();
        let n = v.len();
        Some(Dist {
            n,
            min: v[0],
            max: v[n - 1],
            p50: nearest_rank(&v, 50.0)?,
            p95: nearest_rank(&v, 95.0)?,
            p50_low_n: n < MIN_SAMPLES_P50,
            p95_low_n: n < MIN_SAMPLES_P95,
        })
    }
}

/// Microseconds as milliseconds with three decimals (microsecond
/// resolution), for tables.
pub fn ms(us: u64) -> String {
    format!("{}.{:03}", us / 1000, us % 1000)
}

/// A percentile in milliseconds, with [`LOW_SAMPLE_MARK`] when it rests on
/// too few samples.
pub fn ms_marked(us: u64, low_n: bool) -> String {
    if low_n {
        format!("{}{LOW_SAMPLE_MARK}", ms(us))
    } else {
        ms(us)
    }
}

/// The legend printed under every table with percentiles.
pub fn legend() -> String {
    format!(
        "Percentiles: nearest-rank method (value at rank ceil(p/100*n), no interpolation). \
         Times in ms. {LOW_SAMPLE_MARK} = fewer than {MIN_SAMPLES_P50} samples for p50 or \
         fewer than {MIN_SAMPLES_P95} for p95: not a reliable percentile."
    )
}
