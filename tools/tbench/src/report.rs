//! `tbench report` — trend table across saved runs (Layer 3, terminal mode).
//! HTML rendering lives in `html.rs`.

use anyhow::Result;
use std::path::{Path, PathBuf};

use crate::results::{self, ResultsFile};
use crate::stats;

pub struct Run {
    // Kept for future use (e.g. a `--verbose` mode listing source files);
    // not read by the current terminal/HTML renderers.
    #[allow(dead_code)]
    pub path: PathBuf,
    pub file: ResultsFile,
}

/// Loads every `benchmarks/results/*.json`. Files that fail to parse (e.g. a
/// future schema version) are silently skipped rather than failing the whole
/// report.
pub fn load_all(repo_root: &Path) -> Result<Vec<Run>> {
    let mut runs = Vec::new();
    for path in results::list_result_files(repo_root)? {
        if let Ok(file) = results::load(&path) {
            runs.push(Run { path, file });
        }
    }
    Ok(runs)
}

/// Filters to the current machine (unless `machine_any`), excludes dirty
/// runs from trends (unless `include_dirty`) and runs measured under bad
/// machine conditions (unless `include_suspect`), sorts chronologically, then
/// applies `--last N`.
///
/// Note the difference between the two exclusions: `dirty` is *provenance* —
/// the numbers are real, you just can't reproduce the source. `suspect` means
/// the numbers themselves are wrong.
pub fn filter(
    mut runs: Vec<Run>,
    machine_any: bool,
    include_dirty: bool,
    include_suspect: bool,
    last: Option<u32>,
) -> Vec<Run> {
    runs.sort_by(|a, b| a.file.timestamp_utc.cmp(&b.file.timestamp_utc));

    if !machine_any {
        let host = results::detect_machine().host;
        runs.retain(|r| r.file.machine.host == host);
    }
    if !include_dirty {
        runs.retain(|r| !r.file.dirty);
    }
    if !include_suspect {
        runs.retain(|r| !r.file.is_suspect());
    }
    if let Some(n) = last {
        let n = n as usize;
        if runs.len() > n {
            let drop = runs.len() - n;
            runs.drain(0..drop);
        }
    }
    runs
}

/// The min sample time for `bench_name`+`impl_name` in a given run, if it has
/// one. Gate-failed benchmarks have no samples (`BenchmarkResult::samples`), so
/// they read as absent here rather than as a measurement.
pub fn min_for(run: &Run, bench_name: &str, impl_name: &str) -> Option<i64> {
    run.file
        .benchmarks
        .iter()
        .find(|b| b.name == bench_name && b.impl_name == impl_name)
        .and_then(|b| stats::compute(b.samples()))
        .map(|s| s.min)
}

/// Benchmark names appearing for `impl_name` across the given runs, in
/// first-seen order.
pub fn benchmark_names(runs: &[Run], impl_name: &str) -> Vec<String> {
    let mut names = Vec::new();
    for r in runs {
        for b in &r.file.benchmarks {
            if b.impl_name == impl_name && !names.contains(&b.name) {
                names.push(b.name.clone());
            }
        }
    }
    names
}

pub fn commit_label(run: &Run) -> String {
    run.file.commit.chars().take(7).collect()
}

/// Geometric mean, over `names`, of `a_min / b_min` — the speedup from run `a`
/// to run `b`, computed over the benchmarks that have valid samples in **both**.
/// Returns the ratio and the number of benchmarks it was computed from (its
/// basis), or `None` if the two runs share none.
pub fn geomean_speedup(names: &[String], a: &Run, b: &Run, impl_name: &str) -> Option<(f64, usize)> {
    let mut ratios = Vec::new();
    for n in names {
        if let (Some(x), Some(y)) = (min_for(a, n, impl_name), min_for(b, n, impl_name)) {
            if x > 0 && y > 0 {
                ratios.push(x as f64 / y as f64);
            }
        }
    }
    stats::geomean(&ratios).map(|g| (g, ratios.len()))
}

/// One run's place in the cumulative speedup series.
pub struct GeoPoint {
    /// Cumulative chain-linked speedup relative to the first run (higher =
    /// faster). 1.0 for the first run.
    pub index: f64,
    /// Speedup versus the *previous* run, and the number of benchmarks that
    /// link was computed from. `None` for the first run, or when this run
    /// shares no benchmark with its predecessor.
    pub link: Option<(f64, usize)>,
}

/// Cumulative speedup per run, **chain-linked**: each consecutive pair is
/// compared on the benchmarks they share, and those links are multiplied.
///
/// The obvious alternative — ratio every run against the first one — silently
/// drops every benchmark the first run didn't have. That is not a hypothetical:
/// on 2026-07-29 the typed-collections branch improved `mapfilter` 2.7× and
/// `sumf` 2.9×, both added long after the first tracked run, and the headline
/// moved 5.56× → 5.57×, i.e. reported the work as having done nothing.
/// Chain-linking picks up a new benchmark from the run after it appears, so
/// growing the suite no longer erases its own results.
///
/// The cost, stated plainly: links accumulate their noise (each is a separate
/// measurement session), and the series is no longer a single pure comparison
/// against a fixed base — it is an index, like a chained price index. Read the
/// per-benchmark columns for attribution; read this for the trend.
pub fn geomean_index(names: &[String], runs: &[Run], impl_name: &str) -> Vec<GeoPoint> {
    let mut points = Vec::with_capacity(runs.len());
    let mut cumulative = 1.0;
    for (i, run) in runs.iter().enumerate() {
        let link = if i == 0 {
            None
        } else {
            geomean_speedup(names, &runs[i - 1], run, impl_name)
        };
        if let Some((g, _)) = link {
            cumulative *= g;
        }
        points.push(GeoPoint { index: cumulative, link });
    }
    points
}

pub fn print_terminal(runs: &[Run]) {
    if runs.is_empty() {
        println!("no results to report (try --include-dirty or --machine-any)");
        return;
    }

    let names = benchmark_names(runs, "tantalisp");
    if names.is_empty() {
        println!("no tantalisp results found in the selected runs");
        return;
    }

    let geo = geomean_index(&names, runs, "tantalisp");

    print!("{:<11} {:<9} {:<16}", "date", "commit", "label");
    for n in &names {
        print!(" {n:>10}");
    }
    println!(" {:>10} {:>10}", "vs prev", "cumulative");

    for (r, g) in runs.iter().zip(&geo) {
        let date = r.file.timestamp_utc.get(0..10).unwrap_or("?");
        let label = r.file.label.as_deref().unwrap_or("-");
        // A visible `!` on any run that only appears because --include-suspect
        // was passed, so a bad measurement can't be read as a normal one.
        let label = if r.file.is_suspect() {
            format!("{label} !")
        } else {
            label.to_string()
        };
        print!("{date:<11} {:<9} {:<16}", commit_label(r), label);

        for n in &names {
            match min_for(r, n, "tantalisp") {
                Some(v) => print!(" {:>10}", stats::format_duration_ns(v as f64)),
                None => print!(" {:>10}", "-"),
            }
        }

        match g.link {
            Some((l, n)) => print!(" {:>10}", format!("{l:.2}x/{n}")),
            None => print!(" {:>10}", "-"),
        }
        println!(" {:>9.2}x", g.index);
    }

    println!(
        "\nvs prev = speedup over the previous run (>1 = faster), /n = benchmarks \
         that link was computed from.\ncumulative = those links multiplied \
         (chain-linked), so adding a benchmark doesn't erase its own results."
    );

    let suspect: Vec<&Run> = runs.iter().filter(|r| r.file.is_suspect()).collect();
    if !suspect.is_empty() {
        println!("\n! = measured under bad machine conditions; timings can be ~2x out:");
        for r in suspect {
            println!(
                "    {} {}: {}",
                r.file.timestamp_utc.get(0..10).unwrap_or("?"),
                commit_label(r),
                r.file.suspect_reason().unwrap_or("unknown")
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::results::{self, BenchmarkResult, ResultsFile};

    fn bench(name: &str, iters: Vec<i64>, ok: bool) -> BenchmarkResult {
        BenchmarkResult {
            name: name.to_string(),
            impl_name: "tantalisp".to_string(),
            params: results::BenchParams { warmup: 1, iters: iters.len() as u32 },
            warmup_ns: vec![],
            iters_ns: iters,
            result: if ok { Some("42".into()) } else { None },
            expected: "42".to_string(),
            ok,
            process_wall_ms: 1.0,
            timeout: false,
        }
    }

    /// A run with the given machine conditions attached.
    fn run_with_env(day: &str, benchmarks: Vec<BenchmarkResult>, suspect: Option<&str>) -> Run {
        let mut r = run(day, benchmarks);
        r.file.env = Some(results::RunEnv {
            cpu_speed_limit_start: Some(if suspect.is_some() { 40 } else { 100 }),
            cpu_speed_limit_end: Some(100),
            load_avg_1m: Some(1.0),
            suspect: suspect.map(|s| s.to_string()),
        });
        r
    }

    #[test]
    fn suspect_runs_are_excluded_from_trends_by_default() {
        let runs = vec![
            run_with_env("01", vec![], None),
            run_with_env("02", vec![], Some("cpu_speed_limit=40 at start")),
        ];
        let kept = filter(runs, true, true, false, None);
        assert_eq!(1, kept.len(), "the throttled run must not sit in the trend");
        assert!(kept[0].file.timestamp_utc.contains("01"));
    }

    #[test]
    fn include_suspect_brings_them_back() {
        let runs = vec![
            run_with_env("01", vec![], None),
            run_with_env("02", vec![], Some("cpu_speed_limit=40 at start")),
        ];
        assert_eq!(2, filter(runs, true, true, true, None).len());
    }

    #[test]
    fn runs_with_no_env_block_survive_the_suspect_filter() {
        // The whole pre-2026-08-10 history has no env block; excluding it
        // would silently empty the trend.
        let runs = vec![run("01", vec![]), run("02", vec![])];
        assert_eq!(2, filter(runs, true, true, false, None).len());
    }

    fn run(day: &str, benchmarks: Vec<BenchmarkResult>) -> Run {
        Run {
            path: PathBuf::from(format!("{day}.json")),
            file: ResultsFile {
                schema: 1,
                timestamp_utc: format!("2026-01-{day}T00:00:00Z"),
                commit: "abc1234".to_string(),
                dirty: false,
                label: None,
                env: None,
                machine: results::Machine {
                    host: "h".into(),
                    os: "macos".into(),
                    arch: "arm64".into(),
                    cpu: "cpu".into(),
                    cores: 1,
                },
                defaults: results::Defaults { warmup: 1, iters: 1 },
                benchmarks,
            },
        }
    }

    #[test]
    fn gate_failed_benchmark_is_not_a_measurement() {
        // The 2026-07-29 sumf case: timings recorded alongside a wrong/absent
        // answer. They must not read back as data.
        let r = run("01", vec![bench("sumf", vec![1_080_000], false)]);
        assert_eq!(min_for(&r, "sumf", "tantalisp"), None);
    }

    #[test]
    fn chain_linking_counts_a_benchmark_added_after_the_first_run() {
        // Regression test for the reporting bug that hid the typed-collections
        // branch: `fib` is flat across all three runs, `mapfilter` appears only
        // in runs 2 and 3 and gets 3x faster in run 3. Ratioing everything
        // against run 1 would find only `fib` in common and report ~1.00x.
        let names = vec!["fib".to_string(), "mapfilter".to_string()];
        let runs = vec![
            run("01", vec![bench("fib", vec![1000], true)]),
            run("02", vec![bench("fib", vec![1000], true), bench("mapfilter", vec![3000], true)]),
            run("03", vec![bench("fib", vec![1000], true), bench("mapfilter", vec![1000], true)]),
        ];

        let geo = geomean_index(&names, &runs, "tantalisp");

        assert_eq!(geo[0].index, 1.0);
        assert!(geo[0].link.is_none(), "the first run has nothing to link to");

        // Run 2 shares only `fib` with run 1, and it didn't move.
        let (l1, n1) = geo[1].link.expect("runs 1->2 share fib");
        assert!((l1 - 1.0).abs() < 1e-9, "flat link, got {l1}");
        assert_eq!(n1, 1);

        // Run 3 shares both: fib flat, mapfilter 3x => geomean sqrt(3).
        let (l2, n2) = geo[2].link.expect("runs 2->3 share both");
        assert_eq!(n2, 2);
        assert!((l2 - 3f64.sqrt()).abs() < 1e-9, "expected sqrt(3), got {l2}");
        assert!(
            (geo[2].index - 3f64.sqrt()).abs() < 1e-9,
            "the improvement must reach the cumulative index, got {}",
            geo[2].index
        );
    }

    #[test]
    fn a_link_with_no_shared_benchmark_carries_the_index_forward() {
        let names = vec!["fib".to_string(), "tak".to_string()];
        let runs = vec![
            run("01", vec![bench("fib", vec![2000], true)]),
            run("02", vec![bench("fib", vec![1000], true)]),
            run("03", vec![bench("tak", vec![500], true)]),
        ];

        let geo = geomean_index(&names, &runs, "tantalisp");

        assert!((geo[1].index - 2.0).abs() < 1e-9);
        assert!(geo[2].link.is_none(), "runs 2->3 share no benchmark");
        assert!(
            (geo[2].index - 2.0).abs() < 1e-9,
            "a broken link carries the index, never resets or invents progress"
        );
    }

    #[test]
    fn a_gate_failure_breaks_the_link_rather_than_faking_a_speedup() {
        // If a failed bench's samples leaked through, run 2 would look 4x
        // faster on mapfilter instead of dropping out of the basis.
        let names = vec!["fib".to_string(), "mapfilter".to_string()];
        let runs = vec![
            run("01", vec![bench("fib", vec![1000], true), bench("mapfilter", vec![4000], true)]),
            run("02", vec![bench("fib", vec![1000], true), bench("mapfilter", vec![1000], false)]),
        ];

        let geo = geomean_index(&names, &runs, "tantalisp");
        let (l, n) = geo[1].link.expect("fib still links");
        assert_eq!(n, 1, "the failed benchmark is not part of the basis");
        assert!((l - 1.0).abs() < 1e-9, "no phantom speedup, got {l}");
    }
}
