//! Summary statistics over a set of nanosecond samples.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    pub min: i64,
    pub median: f64,
    pub mean: f64,
    pub stddev: f64,
}

/// Returns `None` for an empty sample set.
pub fn compute(samples: &[i64]) -> Option<Stats> {
    if samples.is_empty() {
        return None;
    }

    let min = *samples.iter().min().unwrap();

    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let median = median_of_sorted(&sorted);

    let n = samples.len() as f64;
    let mean = samples.iter().map(|&x| x as f64).sum::<f64>() / n;

    let variance = if samples.len() > 1 {
        samples
            .iter()
            .map(|&x| {
                let d = x as f64 - mean;
                d * d
            })
            .sum::<f64>()
            / n
    } else {
        0.0
    };
    let stddev = variance.sqrt();

    Some(Stats {
        min,
        median,
        mean,
        stddev,
    })
}

fn median_of_sorted(sorted: &[i64]) -> f64 {
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2] as f64
    } else {
        (sorted[n / 2 - 1] as f64 + sorted[n / 2] as f64) / 2.0
    }
}

/// `first_warmup_sample / min_iter_sample`, guarding against divide-by-zero
/// and missing warmup samples. Returns `None` when it can't be computed.
pub fn warmup_ratio(warmup_ns: &[i64], min_iter_ns: Option<i64>) -> Option<f64> {
    let first_warmup = *warmup_ns.first()?;
    let min_iter = min_iter_ns?;
    if min_iter == 0 {
        return None;
    }
    Some(first_warmup as f64 / min_iter as f64)
}

/// The `[min, max]` range of a sample set. `None` for empty input.
pub fn range(samples: &[i64]) -> Option<(i64, i64)> {
    if samples.is_empty() {
        return None;
    }
    let min = *samples.iter().min().unwrap();
    let max = *samples.iter().max().unwrap();
    Some((min, max))
}

/// Linear-interpolation quantile (numpy's default `"linear"` method) over an
/// already-sorted sample set. `q` is clamped to `[0, 1]`. `None` for empty
/// input. A single-element input returns that element for any `q`.
pub fn quantile(sorted: &[i64], q: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let n = sorted.len();
    if n == 1 {
        return Some(sorted[0] as f64);
    }
    let q = q.clamp(0.0, 1.0);
    let pos = q * (n - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        return Some(sorted[lo] as f64);
    }
    let frac = pos - lo as f64;
    Some(sorted[lo] as f64 + frac * (sorted[hi] as f64 - sorted[lo] as f64))
}

/// Geometric mean of positive ratios (e.g. per-benchmark speedups). `None`
/// for empty input or any non-positive ratio (a ratio of times is only
/// meaningful when both sides are positive).
pub fn geomean(ratios: &[f64]) -> Option<f64> {
    if ratios.is_empty() || ratios.iter().any(|&r| r <= 0.0) {
        return None;
    }
    let n = ratios.len() as f64;
    let sum_ln: f64 = ratios.iter().map(|r| r.ln()).sum();
    Some((sum_ln / n).exp())
}

/// Human-readable, adaptively scaled duration: ns -> µs -> ms -> s.
pub fn format_duration_ns(ns: f64) -> String {
    if ns.abs() < 1_000.0 {
        format!("{ns:.0}ns")
    } else if ns.abs() < 1_000_000.0 {
        format!("{:.1}\u{b5}s", ns / 1_000.0)
    } else if ns.abs() < 1_000_000_000.0 {
        format!("{:.2}ms", ns / 1_000_000.0)
    } else {
        format!("{:.3}s", ns / 1_000_000_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_samples_returns_none() {
        assert!(compute(&[]).is_none());
    }

    #[test]
    fn single_sample() {
        let s = compute(&[100]).unwrap();
        assert_eq!(s.min, 100);
        assert_eq!(s.median, 100.0);
        assert_eq!(s.mean, 100.0);
        assert_eq!(s.stddev, 0.0);
    }

    #[test]
    fn odd_count_median() {
        let s = compute(&[3, 1, 2]).unwrap();
        assert_eq!(s.min, 1);
        assert_eq!(s.median, 2.0);
        assert_eq!(s.mean, 2.0);
    }

    #[test]
    fn even_count_median() {
        let s = compute(&[1, 2, 3, 4]).unwrap();
        assert_eq!(s.median, 2.5);
    }

    #[test]
    fn stddev_known_values() {
        // population stddev of [2, 4, 4, 4, 5, 5, 7, 9] is 2.0
        let s = compute(&[2, 4, 4, 4, 5, 5, 7, 9]).unwrap();
        assert!((s.stddev - 2.0).abs() < 1e-9);
    }

    #[test]
    fn warmup_ratio_basic() {
        assert_eq!(warmup_ratio(&[100], Some(10)), Some(10.0));
    }

    #[test]
    fn warmup_ratio_missing_warmup() {
        assert_eq!(warmup_ratio(&[], Some(10)), None);
    }

    #[test]
    fn warmup_ratio_missing_min() {
        assert_eq!(warmup_ratio(&[100], None), None);
    }

    #[test]
    fn warmup_ratio_divide_by_zero_guard() {
        assert_eq!(warmup_ratio(&[100], Some(0)), None);
    }

    #[test]
    fn range_basic() {
        assert_eq!(range(&[3, 1, 2]), Some((1, 3)));
    }

    #[test]
    fn range_empty() {
        assert_eq!(range(&[]), None);
    }

    #[test]
    fn geomean_basic() {
        // geomean(1, 4) = 2
        let g = geomean(&[1.0, 4.0]).unwrap();
        assert!((g - 2.0).abs() < 1e-9);
    }

    #[test]
    fn geomean_empty_is_none() {
        assert!(geomean(&[]).is_none());
    }

    #[test]
    fn geomean_rejects_non_positive() {
        assert!(geomean(&[1.0, 0.0]).is_none());
        assert!(geomean(&[1.0, -2.0]).is_none());
    }

    #[test]
    fn quantile_empty_is_none() {
        assert!(quantile(&[], 0.5).is_none());
    }

    #[test]
    fn quantile_single_sample_any_q() {
        assert_eq!(quantile(&[42], 0.0), Some(42.0));
        assert_eq!(quantile(&[42], 0.5), Some(42.0));
        assert_eq!(quantile(&[42], 1.0), Some(42.0));
    }

    #[test]
    fn quantile_odd_count() {
        let s = [1, 2, 3, 4, 5];
        assert_eq!(quantile(&s, 0.0), Some(1.0));
        assert_eq!(quantile(&s, 0.5), Some(3.0));
        assert_eq!(quantile(&s, 1.0), Some(5.0));
        // p25 of [1..5]: pos = 0.25*4 = 1.0 -> exact index 1
        assert_eq!(quantile(&s, 0.25), Some(2.0));
    }

    #[test]
    fn quantile_even_count() {
        let s = [1, 2, 3, 4];
        assert_eq!(quantile(&s, 0.0), Some(1.0));
        // pos = 0.5*3 = 1.5 -> interpolate between index 1 (2) and 2 (3)
        assert_eq!(quantile(&s, 0.5), Some(2.5));
        assert_eq!(quantile(&s, 1.0), Some(4.0));
        // p25: pos = 0.25*3 = 0.75 -> interpolate between index 0 (1) and 1 (2)
        assert_eq!(quantile(&s, 0.25), Some(1.75));
    }

    #[test]
    fn quantile_clamps_out_of_range_q() {
        let s = [1, 2, 3];
        assert_eq!(quantile(&s, -1.0), Some(1.0));
        assert_eq!(quantile(&s, 2.0), Some(3.0));
    }

    #[test]
    fn format_duration_scales() {
        assert_eq!(format_duration_ns(500.0), "500ns");
        assert_eq!(format_duration_ns(423_000.0), "423.0\u{b5}s");
        assert_eq!(format_duration_ns(1_200_000.0), "1.20ms");
        assert_eq!(format_duration_ns(2_500_000_000.0), "2.500s");
    }
}
