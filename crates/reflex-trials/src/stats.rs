//! Small summaries of measured samples.

use serde::Serialize;

/// Count, median, 95th percentile, minimum and maximum of a sample.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Summary {
    /// Samples.
    pub n: usize,
    /// Median, `None` for an empty sample.
    pub p50: Option<f64>,
    /// 95th percentile (nearest rank), `None` for an empty sample.
    pub p95: Option<f64>,
    /// Smallest sample.
    pub min: Option<f64>,
    /// Largest sample.
    pub max: Option<f64>,
}

impl Summary {
    /// Summarizes `samples`. NaN samples are left out.
    pub fn of(samples: &[f64]) -> Self {
        let mut v: Vec<f64> = samples.iter().copied().filter(|x| !x.is_nan()).collect();
        v.sort_by(f64::total_cmp);
        let rank = |q: f64| -> Option<f64> {
            if v.is_empty() {
                return None;
            }
            let i = ((q * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1;
            Some(v[i])
        };
        let p50 = if v.is_empty() {
            None
        } else if v.len() % 2 == 1 {
            Some(v[v.len() / 2])
        } else {
            Some((v[v.len() / 2 - 1] + v[v.len() / 2]) / 2.0)
        };
        Summary {
            n: v.len(),
            p50,
            p95: rank(0.95),
            min: v.first().copied(),
            max: v.last().copied(),
        }
    }

    /// The median as text with one decimal, `-` when empty.
    pub fn p50_text(&self) -> String {
        fmt(self.p50)
    }

    /// The 95th percentile as text with one decimal, `-` when empty.
    pub fn p95_text(&self) -> String {
        fmt(self.p95)
    }
}

/// A number with one decimal, `-` for `None`.
pub fn fmt(x: Option<f64>) -> String {
    x.map(|x| format!("{x:.1}")).unwrap_or_else(|| "-".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_and_p95() {
        let s = Summary::of(&[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(s.p50, Some(2.5));
        assert_eq!(s.p95, Some(4.0));
        let s = Summary::of(&[5.0]);
        assert_eq!((s.p50, s.p95), (Some(5.0), Some(5.0)));
        assert_eq!(Summary::of(&[]).p50, None);
    }
}
