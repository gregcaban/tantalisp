mod compare;
mod discover;
mod html;
mod impls;
mod protocol;
mod report;
mod results;
mod runner;
mod stats;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use discover::Discovered;

#[derive(Parser)]
#[command(name = "tbench", about = "tantalisp benchmark harness")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run benchmarks.
    Run {
        #[arg(long, value_delimiter = ',')]
        bench: Option<Vec<String>>,
        #[arg(long)]
        suite: Option<String>,
        /// Comma-separated implementation names to run, in order. Known
        /// names: tantalisp, clojure, racket. An implementation whose
        /// binary isn't on PATH (or, for tantalisp, not built) is skipped
        /// with a note, not an error.
        #[arg(long, value_delimiter = ',', default_value = "tantalisp")]
        r#impl: Vec<String>,
        #[arg(long)]
        warmup: Option<u32>,
        #[arg(long)]
        iters: Option<u32>,
        #[arg(long, default_value_t = false)]
        save: bool,
        #[arg(long)]
        label: Option<String>,
        /// Save even when the machine looks throttled. The run is still
        /// stamped `suspect` in its JSON — this skips the refusal, it does
        /// not make the numbers trustworthy.
        #[arg(long, default_value_t = false)]
        force: bool,
    },
    /// List discovered benchmarks.
    List,
    /// Compare two saved runs. <a>/<b> may be exact file paths, or a label /
    /// commit-prefix / bare filename matched against benchmarks/results/*.json.
    Compare {
        #[arg(index = 1)]
        run_a: String,
        #[arg(index = 2)]
        run_b: String,
    },
    /// Report trends across saved runs.
    Report {
        #[arg(long)]
        last: Option<u32>,
        #[arg(long, default_value_t = false)]
        html: bool,
        /// Include dirty (uncommitted-worktree) runs in the trend (excluded
        /// by default).
        #[arg(long, default_value_t = false)]
        include_dirty: bool,
        /// Include runs recorded under bad machine conditions (a throttled
        /// CPU), excluded by default — their timings can be ~2x out.
        #[arg(long, default_value_t = false)]
        include_suspect: bool,
        /// Include runs from machines other than the current one (filtered
        /// to the current machine by default — results aren't comparable
        /// across hardware).
        #[arg(long, default_value_t = false)]
        machine_any: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Run {
            bench,
            suite,
            r#impl,
            warmup,
            iters,
            save,
            label,
            force,
        } => cmd_run(bench, suite, r#impl, warmup, iters, save, label, force),
        Commands::List => cmd_list(),
        Commands::Compare { run_a, run_b } => cmd_compare(run_a, run_b),
        Commands::Report {
            last,
            html,
            include_dirty,
            include_suspect,
            machine_any,
        } => cmd_report(last, html, include_dirty, include_suspect, machine_any),
    }
}

fn cmd_compare(run_a: String, run_b: String) -> Result<()> {
    let repo_root = discover::find_repo_root()?;

    let path_a = compare::resolve_run(&repo_root, &run_a)?;
    let path_b = compare::resolve_run(&repo_root, &run_b)?;

    let file_a = compare::load(&path_a)?;
    let file_b = compare::load(&path_b)?;

    let label_a = compare::run_label(&path_a, &file_a);
    let label_b = compare::run_label(&path_b, &file_b);

    let (rows, only_a, only_b) = compare::diff(&file_a, &file_b);
    compare::print_table(&rows, &only_a, &only_b, &label_a, &label_b);

    Ok(())
}

fn cmd_report(
    last: Option<u32>,
    want_html: bool,
    include_dirty: bool,
    include_suspect: bool,
    machine_any: bool,
) -> Result<()> {
    let repo_root = discover::find_repo_root()?;

    let all = report::load_all(&repo_root)?;
    let runs = report::filter(all, machine_any, include_dirty, include_suspect, last);

    report::print_terminal(&runs);

    if want_html {
        let path = html::write_report(&repo_root, &runs)?;
        println!("\nwrote: {}", path.display());
    }

    Ok(())
}

fn cmd_list() -> Result<()> {
    let repo_root = discover::find_repo_root()?;
    let benches = discover::discover(&repo_root, None, None)?;

    if benches.is_empty() {
        println!("no benchmarks found under benchmarks/suite/");
        return Ok(());
    }

    println!(
        "{:<12} {:<20} {:<12} {:<14} {}",
        "name", "tags", "warmup/iters", "expected", "status"
    );
    for b in &benches {
        let status = if b.toml.is_broken() {
            format!("SKIPPED ({})", b.toml.status)
        } else {
            b.toml.status.clone()
        };
        println!(
            "{:<12} {:<20} {:<12} {:<14} {}",
            b.toml.name,
            b.toml.tags.join(","),
            format!("{}/{}", b.toml.warmup, b.toml.iters),
            b.toml.expected,
            status
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_run(
    bench_filter: Option<Vec<String>>,
    suite_tag: Option<String>,
    impl_names: Vec<String>,
    warmup_override: Option<u32>,
    iters_override: Option<u32>,
    save: bool,
    label: Option<String>,
    force: bool,
) -> Result<()> {
    let repo_root = discover::find_repo_root()?;
    let impl_specs = impls::parse_impl_list(&impl_names)?;

    // Pre-flight the machine BEFORE measuring anything. A CPU capped below
    // full speed inflates every timing by up to 2x, and a run saved in that
    // state is indistinguishable from a real regression once it's in the
    // history — which is exactly what happened on 2026-08-07..09.
    let speed_start = results::cpu_speed_limit();
    if save {
        if let Some(limit) = speed_start.filter(|l| *l < 100) {
            if !force {
                bail!(
                    "CPU is throttled (CPU_Speed_Limit = {limit}, want 100) — refusing to save.\n                     Timings would be up to {:.1}x too slow and would look like a code regression.\n                     Quiesce the machine (close browsers, let builds finish, check for runaway\n                     helpers with `ps -Ao pcpu,comm | sort -rn | head`), then re-check:\n                       pmset -g therm | grep CPU_Speed_Limit\n                     Pass --force to save anyway; the run will be stamped `suspect`.",
                    100.0 / limit as f64
                );
            }
            println!("WARNING: CPU_Speed_Limit = {limit} — saving anyway (--force); run is marked suspect");
        }
    }

    let all = discover::discover(&repo_root, bench_filter.as_deref(), suite_tag.as_deref())?;
    let runnable: Vec<&Discovered> = all.iter().filter(|b| !b.toml.is_broken()).collect();

    if runnable.is_empty() {
        println!("no runnable benchmarks matched the given filters");
        return Ok(());
    }

    let mut rows = Vec::new();
    let mut bench_results = Vec::new();
    let mut any_failed = false;
    let mut any_impl_available = false;

    for spec in &impl_specs {
        let driver_path = match impls::check(&repo_root, spec) {
            impls::Availability::Ready { driver_path } => driver_path,
            impls::Availability::Unavailable { reason } => {
                println!("impl {}: SKIPPED ({reason})", spec.name);
                continue;
            }
        };
        any_impl_available = true;

        for b in &runnable {
            let bench_src = impls::source_path(&b.dir, &b.toml.name, spec);
            if !bench_src.is_file() {
                println!("{} [{}]: SKIP (no {} source)", b.toml.name, spec.name, spec.source_ext);
                rows.push(RowDisplay {
                    name: b.toml.name.clone(),
                    impl_name: spec.name.to_string(),
                    stats: None,
                    warmup_ratio: None,
                    ok: true, // a skip isn't a failure
                    timeout: false,
                    skipped: true,
                });
                continue;
            }

            let warmup = warmup_override.unwrap_or(b.toml.warmup);
            let iters = iters_override.unwrap_or(b.toml.iters);

            print!("running {} [{}] ... ", b.toml.name, spec.name);
            use std::io::Write;
            std::io::stdout().flush().ok();

            let run_out = runner::run(
                &repo_root,
                spec,
                &driver_path,
                &bench_src,
                warmup,
                iters,
                b.toml.timeout_secs,
            )
            .with_context(|| format!("running benchmark {} [{}]", b.toml.name, spec.name))?;

            let parsed = protocol::parse(&run_out.stdout);
            let ok = !run_out.timed_out
                && parsed.result.as_deref() == Some(b.toml.expected.as_str());

            if run_out.timed_out {
                println!("TIMEOUT after {}s", b.toml.timeout_secs);
            } else if ok {
                println!("ok");
            } else {
                println!(
                    "FAILED (expected {:?}, got {:?})",
                    b.toml.expected, parsed.result
                );
            }
            if !ok {
                any_failed = true;
                // Say why: the program's last diagnostics, and where its
                // output stopped.
                let stderr_tail: Vec<&str> = run_out.stderr.lines().rev().take(5).collect();
                for line in stderr_tail.iter().rev() {
                    println!("    stderr: {line}");
                }
                if let Some(last) = run_out.stdout.lines().last() {
                    println!("    last stdout line: {last}");
                }
            }

            let iter_stats = stats::compute(&parsed.iters_ns);
            let wr = stats::warmup_ratio(&parsed.warmup_ns, iter_stats.map(|s| s.min));

            rows.push(RowDisplay {
                name: b.toml.name.clone(),
                impl_name: spec.name.to_string(),
                stats: iter_stats,
                warmup_ratio: wr,
                ok,
                timeout: run_out.timed_out,
                skipped: false,
            });

            // A gate-failed benchmark records the *failure* (name, what it
            // produced, what was expected) but no timings: it did not run the
            // workload the name claims, so its samples would sit in history
            // looking like a data point. Found the hard way on 2026-07-29,
            // when a broken `println` made sumf report 1.08ms alongside
            // "FAILED (got None)" and the trend table charted the 1.08ms.
            let (warmup_ns, iters_ns) = if ok {
                (parsed.warmup_ns, parsed.iters_ns)
            } else {
                (Vec::new(), Vec::new())
            };

            bench_results.push(results::BenchmarkResult {
                name: b.toml.name.clone(),
                impl_name: spec.name.to_string(),
                params: results::BenchParams { warmup, iters },
                warmup_ns,
                iters_ns,
                result: parsed.result,
                expected: b.toml.expected.clone(),
                ok,
                process_wall_ms: run_out.process_wall_ms,
                timeout: run_out.timed_out,
            });
        }
    }

    if !any_impl_available {
        bail!("no implementation in --impl {:?} is available", impl_names);
    }

    print_table(&rows);

    if impl_specs.len() >= 2 {
        print_geomean_summary(&bench_results, &impl_specs);
    }

    if save {
        // Sample again: a long suite heats the machine under itself, so a run
        // that started at 100 can finish throttled. That can't be refused
        // retroactively — the work is done — so it's recorded and flagged.
        let speed_end = results::cpu_speed_limit();
        let suspect = results::suspect_reason(speed_start, speed_end);
        if let Some(reason) = &suspect {
            println!("WARNING: run marked suspect ({reason}); excluded from trends by default");
        }
        let file = results::ResultsFile {
            schema: 1,
            timestamp_utc: results::now_utc_timestamp(),
            commit: results::full_commit(),
            dirty: results::is_dirty(),
            label,
            machine: results::detect_machine(),
            defaults: results::Defaults {
                warmup: warmup_override.unwrap_or(3),
                iters: iters_override.unwrap_or(10),
            },
            env: Some(results::RunEnv {
                cpu_speed_limit_start: speed_start,
                cpu_speed_limit_end: speed_end,
                load_avg_1m: results::load_avg_1m(),
                suspect,
            }),
            benchmarks: bench_results,
        };
        let path = results::save(&repo_root, &file)?;
        println!("saved: {}", path.display());
    }

    if any_failed {
        bail!("one or more benchmarks failed");
    }
    Ok(())
}

/// Per-impl geomean of (tantalisp min / impl min), benchmark-matched pairs
/// only — i.e. how much faster/slower tantalisp is than each rival, across
/// only the benchmarks both actually ran and passed. >1.0 means tantalisp is
/// faster; <1.0 means the rival is faster.
fn print_geomean_summary(bench_results: &[results::BenchmarkResult], impl_specs: &[impls::ImplSpec]) {
    let tantalisp_mins: std::collections::HashMap<&str, i64> = bench_results
        .iter()
        .filter(|b| b.impl_name == "tantalisp" && b.ok)
        .filter_map(|b| stats::compute(b.samples()).map(|s| (b.name.as_str(), s.min)))
        .collect();

    if tantalisp_mins.is_empty() {
        return;
    }

    // Ratio is tantalisp_time / rival_time, so >1.0 means tantalisp is slower.
    println!("\ntantalisp runtime relative to rival (geomean of min-time ratios; <1.0 = tantalisp faster):");
    for spec in impl_specs {
        if spec.name == "tantalisp" {
            continue;
        }
        let ratios: Vec<f64> = bench_results
            .iter()
            .filter(|b| b.impl_name == spec.name && b.ok)
            .filter_map(|b| {
                let rival_min = stats::compute(b.samples())?.min;
                let tanta_min = *tantalisp_mins.get(b.name.as_str())?;
                if rival_min <= 0 {
                    return None;
                }
                Some(tanta_min as f64 / rival_min as f64)
            })
            .collect();
        match stats::geomean(&ratios) {
            Some(g) => println!("  vs {:<10} {:>6.2}x  (n={})", spec.name, g, ratios.len()),
            None => println!("  vs {:<10} (no matched benchmarks)", spec.name),
        }
    }
}

struct RowDisplay {
    name: String,
    impl_name: String,
    stats: Option<stats::Stats>,
    warmup_ratio: Option<f64>,
    ok: bool,
    timeout: bool,
    skipped: bool,
}

fn print_table(rows: &[RowDisplay]) {
    println!(
        "{:<10} {:<10} {:>10} {:>10} {:>16} {:>9} {:<10}",
        "bench", "impl", "min", "median", "mean\u{b1}sd", "warmup\u{d7}", "result"
    );
    for r in rows {
        let (min_s, median_s, meansd_s) = match r.stats {
            Some(s) => (
                stats::format_duration_ns(s.min as f64),
                stats::format_duration_ns(s.median),
                format!(
                    "{}\u{b1}{}",
                    stats::format_duration_ns(s.mean),
                    stats::format_duration_ns(s.stddev)
                ),
            ),
            None => ("-".into(), "-".into(), "-".into()),
        };
        let warmup_s = r
            .warmup_ratio
            .map(|w| format!("{w:.2}x"))
            .unwrap_or_else(|| "-".into());
        let status = if r.skipped {
            "SKIP"
        } else if r.timeout {
            "TIMEOUT"
        } else if r.ok {
            "ok"
        } else {
            "FAILED"
        };
        println!(
            "{:<10} {:<10} {:>10} {:>10} {:>16} {:>9} {:<10}",
            r.name, r.impl_name, min_s, median_s, meansd_s, warmup_s, status
        );
    }
}
