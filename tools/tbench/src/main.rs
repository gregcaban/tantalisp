mod compare;
mod discover;
mod html;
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
        #[arg(long, default_value = "tantalisp")]
        r#impl: String,
        #[arg(long)]
        warmup: Option<u32>,
        #[arg(long)]
        iters: Option<u32>,
        #[arg(long, default_value_t = false)]
        save: bool,
        #[arg(long)]
        label: Option<String>,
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
        } => cmd_run(bench, suite, r#impl, warmup, iters, save, label),
        Commands::List => cmd_list(),
        Commands::Compare { run_a, run_b } => cmd_compare(run_a, run_b),
        Commands::Report {
            last,
            html,
            include_dirty,
            machine_any,
        } => cmd_report(last, html, include_dirty, machine_any),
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

fn cmd_report(last: Option<u32>, want_html: bool, include_dirty: bool, machine_any: bool) -> Result<()> {
    let repo_root = discover::find_repo_root()?;

    let all = report::load_all(&repo_root)?;
    let runs = report::filter(all, machine_any, include_dirty, last);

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
    impl_name: String,
    warmup_override: Option<u32>,
    iters_override: Option<u32>,
    save: bool,
    label: Option<String>,
) -> Result<()> {
    if impl_name != "tantalisp" {
        bail!("only --impl tantalisp is supported in this version");
    }

    let repo_root = discover::find_repo_root()?;
    let binary = repo_root.join("target/release/tantalisp");
    if !binary.is_file() {
        bail!("run: cargo build --release");
    }
    let driver_path = repo_root
        .join("benchmarks")
        .join("drivers")
        .join("driver.tlsp");
    if !driver_path.is_file() {
        bail!(
            "missing driver at {} — run: cargo run -p tbench -- list",
            driver_path.display()
        );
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

    for b in &runnable {
        let warmup = warmup_override.unwrap_or(b.toml.warmup);
        let iters = iters_override.unwrap_or(b.toml.iters);

        print!("running {} ... ", b.toml.name);
        use std::io::Write;
        std::io::stdout().flush().ok();

        let run_out = runner::run(
            &binary,
            &b.tlsp_path(),
            &driver_path,
            warmup,
            iters,
            b.toml.timeout_secs,
        )
        .with_context(|| format!("running benchmark {}", b.toml.name))?;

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
        }

        let iter_stats = stats::compute(&parsed.iters_ns);
        let wr = stats::warmup_ratio(&parsed.warmup_ns, iter_stats.map(|s| s.min));

        rows.push(RowDisplay {
            name: b.toml.name.clone(),
            impl_name: impl_name.clone(),
            stats: iter_stats,
            warmup_ratio: wr,
            ok,
            timeout: run_out.timed_out,
        });

        bench_results.push(results::BenchmarkResult {
            name: b.toml.name.clone(),
            impl_name: impl_name.clone(),
            params: results::BenchParams { warmup, iters },
            warmup_ns: parsed.warmup_ns,
            iters_ns: parsed.iters_ns,
            result: parsed.result,
            expected: b.toml.expected.clone(),
            ok,
            process_wall_ms: run_out.process_wall_ms,
            timeout: run_out.timed_out,
        });
    }

    print_table(&rows);

    if save {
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

struct RowDisplay {
    name: String,
    impl_name: String,
    stats: Option<stats::Stats>,
    warmup_ratio: Option<f64>,
    ok: bool,
    timeout: bool,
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
        let status = if r.timeout {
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
