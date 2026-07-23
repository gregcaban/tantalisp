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
/// runs from trends (unless `include_dirty`), sorts chronologically, then
/// applies `--last N`.
pub fn filter(mut runs: Vec<Run>, machine_any: bool, include_dirty: bool, last: Option<u32>) -> Vec<Run> {
    runs.sort_by(|a, b| a.file.timestamp_utc.cmp(&b.file.timestamp_utc));

    if !machine_any {
        let host = results::detect_machine().host;
        runs.retain(|r| r.file.machine.host == host);
    }
    if !include_dirty {
        runs.retain(|r| !r.file.dirty);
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

/// The min iters_ns for `bench_name`+`impl_name` in a given run, if present.
pub fn min_for(run: &Run, bench_name: &str, impl_name: &str) -> Option<i64> {
    run.file
        .benchmarks
        .iter()
        .find(|b| b.name == bench_name && b.impl_name == impl_name)
        .and_then(|b| stats::compute(&b.iters_ns))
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

/// Geometric mean, over `names`, of `first_min / current_min` — i.e. the
/// speedup of `run` relative to `first`. `None` if no name is present in
/// both runs.
pub fn geomean_speedup(names: &[String], first: &Run, run: &Run, impl_name: &str) -> Option<f64> {
    let mut ratios = Vec::new();
    for n in names {
        if let (Some(f0), Some(cur)) = (min_for(first, n, impl_name), min_for(run, n, impl_name)) {
            if cur > 0 {
                ratios.push(f0 as f64 / cur as f64);
            }
        }
    }
    stats::geomean(&ratios)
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

    let first = &runs[0];

    print!("{:<11} {:<9} {:<16}", "date", "commit", "label");
    for n in &names {
        print!(" {n:>10}");
    }
    println!(" {:>10}", "geomean");

    for r in runs {
        let date = r.file.timestamp_utc.get(0..10).unwrap_or("?");
        let label = r.file.label.as_deref().unwrap_or("-");
        print!("{date:<11} {:<9} {:<16}", commit_label(r), label);

        for n in &names {
            match min_for(r, n, "tantalisp") {
                Some(v) => print!(" {:>10}", stats::format_duration_ns(v as f64)),
                None => print!(" {:>10}", "-"),
            }
        }

        match geomean_speedup(&names, first, r, "tantalisp") {
            Some(g) => println!(" {g:>9.2}x"),
            None => println!(" {:>10}", "-"),
        }
    }
}
