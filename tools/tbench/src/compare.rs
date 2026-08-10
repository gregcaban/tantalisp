//! `tbench compare <a> <b>` — resolves two saved runs and diffs matching
//! benchmark+impl pairs, flagging only changes that clear a noise guard.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

use crate::results::{self, BenchmarkResult, ResultsFile};
use crate::stats;

/// Resolves a run spec (the `<a>`/`<b>` CLI argument) to a results file:
/// an exact/relative path, or — if no such file exists — a match against
/// `benchmarks/results/*.json` by label, commit prefix, or bare filename
/// (without `.json`). Errors, listing candidates, if zero or more than one
/// file matches.
pub fn resolve_run(repo_root: &Path, spec: &str) -> Result<PathBuf> {
    let direct = Path::new(spec);
    if direct.is_file() {
        return Ok(direct.to_path_buf());
    }
    let joined = repo_root.join(spec);
    if joined.is_file() {
        return Ok(joined);
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    for path in results::list_result_files(repo_root)? {
        let Ok(file) = results::load(&path) else {
            continue; // unparsable file: not a candidate, don't hard-fail the lookup
        };
        let label_match = file.label.as_deref() == Some(spec);
        let commit_match = !spec.is_empty() && file.commit.starts_with(spec);
        let filename_match = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s == spec)
            .unwrap_or(false);
        if label_match || commit_match || filename_match {
            candidates.push(path);
        }
    }
    candidates.sort();
    candidates.dedup();

    match candidates.len() {
        0 => bail!(
            "no results file matches {spec:?} (tried as a path, and as a label/commit-prefix/filename under benchmarks/results/)"
        ),
        1 => Ok(candidates.remove(0)),
        _ => {
            let list = candidates
                .iter()
                .map(|p| format!("  {}", p.display()))
                .collect::<Vec<_>>()
                .join("\n");
            bail!("ambiguous run spec {spec:?}, candidates:\n{list}")
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Significance {
    Regression,
    Improvement,
    Noise,
}

impl Significance {
    pub fn label(self) -> &'static str {
        match self {
            Significance::Regression => "REGRESSION",
            Significance::Improvement => "IMPROVEMENT",
            Significance::Noise => "~",
        }
    }
}

/// Significance guard: a change is only real when it clears *both* bars —
/// the min delta exceeds 5% noise floor, AND the `[min, max]` iteration
/// ranges of the two runs don't overlap (if they overlap, the "improvement"
/// could just be one run getting a luckier sample). Anything else is noise.
pub fn classify(
    old_min: i64,
    new_min: i64,
    old_range: (i64, i64),
    new_range: (i64, i64),
) -> Significance {
    if old_min == 0 {
        return Significance::Noise;
    }
    let pct = (new_min - old_min) as f64 / old_min as f64 * 100.0;
    let ranges_overlap = old_range.0 <= new_range.1 && new_range.0 <= old_range.1;

    if pct.abs() > 5.0 && !ranges_overlap {
        if pct > 0.0 {
            Significance::Regression
        } else {
            Significance::Improvement
        }
    } else {
        Significance::Noise
    }
}

pub struct Row {
    pub name: String,
    pub impl_name: String,
    pub old_min: i64,
    pub new_min: i64,
    pub old_median: f64,
    pub new_median: f64,
    pub sig: Significance,
}

/// Diffs every benchmark+impl pair present in both runs; also returns the
/// (name, impl) pairs found in only one side.
pub fn diff(a: &ResultsFile, b: &ResultsFile) -> (Vec<Row>, Vec<String>, Vec<String>) {
    let key = |r: &BenchmarkResult| (r.name.clone(), r.impl_name.clone());

    let mut rows = Vec::new();
    for ra in &a.benchmarks {
        let Some(rb) = b.benchmarks.iter().find(|rb| key(rb) == key(ra)) else {
            continue;
        };
        let (Some(old_range), Some(new_range)) =
            (stats::range(ra.samples()), stats::range(rb.samples()))
        else {
            continue;
        };
        let (Some(os), Some(ns)) = (stats::compute(ra.samples()), stats::compute(rb.samples()))
        else {
            continue;
        };

        rows.push(Row {
            name: ra.name.clone(),
            impl_name: ra.impl_name.clone(),
            old_min: os.min,
            new_min: ns.min,
            old_median: os.median,
            new_median: ns.median,
            sig: classify(os.min, ns.min, old_range, new_range),
        });
    }

    let only_a: Vec<String> = a
        .benchmarks
        .iter()
        .filter(|ra| !b.benchmarks.iter().any(|rb| key(rb) == key(ra)))
        .map(|r| format!("{} [{}]", r.name, r.impl_name))
        .collect();
    let only_b: Vec<String> = b
        .benchmarks
        .iter()
        .filter(|rb| !a.benchmarks.iter().any(|ra| key(ra) == key(rb)))
        .map(|r| format!("{} [{}]", r.name, r.impl_name))
        .collect();

    (rows, only_a, only_b)
}

pub fn run_label(path: &Path, file: &ResultsFile) -> String {
    file.label.clone().unwrap_or_else(|| {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("?")
            .to_string()
    })
}

pub fn print_table(rows: &[Row], only_a: &[String], only_b: &[String], label_a: &str, label_b: &str) {
    println!("comparing {label_a}  ->  {label_b}\n");
    if rows.is_empty() {
        println!("(no benchmark+impl pairs present in both runs)");
    } else {
        println!(
            "{:<10} {:<10} {:>10} {:>10} {:>8} {:>10} {:>10}  {}",
            "bench", "impl", "min(a)", "min(b)", "\u{394}min", "med(a)", "med(b)", "status"
        );
        for r in rows {
            let delta_pct = if r.old_min != 0 {
                (r.new_min - r.old_min) as f64 / r.old_min as f64 * 100.0
            } else {
                0.0
            };
            println!(
                "{:<10} {:<10} {:>10} {:>10} {:>7.1}% {:>10} {:>10}  {}",
                r.name,
                r.impl_name,
                stats::format_duration_ns(r.old_min as f64),
                stats::format_duration_ns(r.new_min as f64),
                delta_pct,
                stats::format_duration_ns(r.old_median),
                stats::format_duration_ns(r.new_median),
                r.sig.label(),
            );
        }
    }

    if !only_a.is_empty() {
        println!("\nonly in {label_a}:");
        for n in only_a {
            println!("  {n}");
        }
    }
    if !only_b.is_empty() {
        println!("\nonly in {label_b}:");
        for n in only_b {
            println!("  {n}");
        }
    }
}

pub fn load(path: &Path) -> Result<ResultsFile> {
    results::load(path).with_context(|| format!("loading {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_ranges_never_significant_even_with_big_delta() {
        // 20% delta but ranges overlap heavily -> noise.
        let sig = classify(1000, 1200, (900, 1300), (1000, 1400));
        assert_eq!(sig, Significance::Noise);
    }

    #[test]
    fn big_delta_but_overlapping_ranges_is_noise() {
        let sig = classify(1000, 1100, (950, 1150), (1000, 1200));
        assert_eq!(sig, Significance::Noise);
    }

    #[test]
    fn small_delta_non_overlapping_ranges_is_still_noise() {
        // ranges don't overlap but delta is under 5% -> noise (needs BOTH).
        let sig = classify(1000, 1030, (990, 1010), (1020, 1040));
        assert_eq!(sig, Significance::Noise);
    }

    #[test]
    fn both_criteria_met_flags_regression() {
        // +20% delta, ranges don't overlap.
        let sig = classify(1000, 1200, (950, 1050), (1150, 1250));
        assert_eq!(sig, Significance::Regression);
    }

    #[test]
    fn both_criteria_met_flags_improvement() {
        // -20% delta, ranges don't overlap.
        let sig = classify(1200, 1000, (1150, 1250), (950, 1050));
        assert_eq!(sig, Significance::Improvement);
    }

    #[test]
    fn touching_ranges_count_as_overlapping() {
        // ranges [1000,1100] and [1100,1200] touch at 1100 -> overlap -> noise
        // even though the delta is large.
        let sig = classify(1000, 1150, (1000, 1100), (1100, 1200));
        assert_eq!(sig, Significance::Noise);
    }

    #[test]
    fn zero_old_min_guarded() {
        let sig = classify(0, 100, (0, 0), (100, 100));
        assert_eq!(sig, Significance::Noise);
    }

    fn make_result(name: &str, impl_name: &str, iters: Vec<i64>) -> BenchmarkResult {
        BenchmarkResult {
            name: name.to_string(),
            impl_name: impl_name.to_string(),
            params: results::BenchParams { warmup: 1, iters: iters.len() as u32 },
            warmup_ns: vec![],
            iters_ns: iters,
            result: Some("42".to_string()),
            expected: "42".to_string(),
            ok: true,
            process_wall_ms: 1.0,
            timeout: false,
        }
    }

    fn make_file(benchmarks: Vec<BenchmarkResult>) -> ResultsFile {
        ResultsFile {
            schema: 1,
            timestamp_utc: "2026-01-01T00:00:00Z".to_string(),
            commit: "abc123".to_string(),
            dirty: false,
            label: None,
            env: None,
            machine: results::Machine {
                host: "h".into(),
                os: "macos".into(),
                arch: "x86_64".into(),
                cpu: "cpu".into(),
                cores: 1,
            },
            defaults: results::Defaults { warmup: 1, iters: 1 },
            benchmarks,
        }
    }

    #[test]
    fn diff_matches_pairs_and_reports_one_sided() {
        let a = make_file(vec![
            make_result("fib", "tantalisp", vec![100, 110, 105]),
            make_result("only_a", "tantalisp", vec![1, 2, 3]),
        ]);
        let b = make_file(vec![
            make_result("fib", "tantalisp", vec![100, 108, 103]),
            make_result("only_b", "tantalisp", vec![1, 2, 3]),
        ]);
        let (rows, only_a, only_b) = diff(&a, &b);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "fib");
        assert_eq!(only_a, vec!["only_a [tantalisp]".to_string()]);
        assert_eq!(only_b, vec!["only_b [tantalisp]".to_string()]);
    }
}
