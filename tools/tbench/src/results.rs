//! JSON results schema (Layer 3) and save-with-dedup.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Serialize, Deserialize)]
pub struct Machine {
    pub host: String,
    pub os: String,
    pub arch: String,
    pub cpu: String,
    pub cores: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Defaults {
    pub warmup: u32,
    pub iters: u32,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BenchParams {
    pub warmup: u32,
    pub iters: u32,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BenchmarkResult {
    pub name: String,
    #[serde(rename = "impl")]
    pub impl_name: String,
    pub params: BenchParams,
    pub warmup_ns: Vec<i64>,
    pub iters_ns: Vec<i64>,
    pub result: Option<String>,
    pub expected: String,
    pub ok: bool,
    pub process_wall_ms: f64,
    pub timeout: bool,
}

impl BenchmarkResult {
    /// The iteration samples, but **only for a benchmark that passed its
    /// `expected` gate**. A run that produced the wrong answer, no answer, or
    /// timed out measured something that isn't the workload, so its timings
    /// are not data. Every consumer goes through here instead of reading
    /// `iters_ns` directly.
    ///
    /// `cmd_run` also refuses to persist samples for a failed benchmark, so
    /// for newly-saved files this is belt-and-braces; it is what makes the
    /// files saved *before* that (2026-07-29 and earlier) safe to report on.
    pub fn samples(&self) -> &[i64] {
        if self.ok { &self.iters_ns } else { &[] }
    }

    /// The warmup samples, under the same gate as [`Self::samples`].
    pub fn warmup_samples(&self) -> &[i64] {
        if self.ok { &self.warmup_ns } else { &[] }
    }
}

/// Machine *conditions* sampled around a run, as opposed to `Machine`'s static
/// description of the hardware. Exists because a throttled CPU silently
/// inflates every timing in a run by up to 2x, and nothing in the file used to
/// record that — three runs saved 2026-08-07..09 read as a catastrophic
/// regression for 40 days before `pmset -g therm` explained them.
///
/// Every field is `Option` because the probes are platform-specific, and the
/// whole struct is `#[serde(default)]` on `ResultsFile` because
/// `report::load_all` **silently skips files that fail to parse** — a required
/// field here would make the entire pre-2026-08-10 history vanish from the
/// trend with no error message at all.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct RunEnv {
    /// `CPU_Speed_Limit` before the first benchmark.
    pub cpu_speed_limit_start: Option<u8>,
    /// And after the last one — sampled separately because a long suite
    /// throttles the machine under itself; one reading at the start is not
    /// enough to call a run clean.
    pub cpu_speed_limit_end: Option<u8>,
    pub load_avg_1m: Option<f64>,
    /// Populated reason this run's timings shouldn't be trusted. `None` means
    /// the conditions looked fine (or couldn't be probed on this platform).
    pub suspect: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ResultsFile {
    pub schema: u32,
    pub timestamp_utc: String,
    pub commit: String,
    pub dirty: bool,
    pub label: Option<String>,
    pub machine: Machine,
    pub defaults: Defaults,
    /// Absent in files saved before 2026-08-10 — treated as "conditions
    /// unknown", which reports as not-suspect so the existing history keeps
    /// showing.
    #[serde(default)]
    pub env: Option<RunEnv>,
    pub benchmarks: Vec<BenchmarkResult>,
}

impl ResultsFile {
    pub fn suspect_reason(&self) -> Option<&str> {
        self.env.as_ref()?.suspect.as_deref()
    }

    pub fn is_suspect(&self) -> bool {
        self.suspect_reason().is_some()
    }
}

/// The percentage of full speed the CPU is currently permitted, via macOS
/// `pmset -g therm`. 100 is healthy; sustained load or thermal pressure drops
/// it (38–40 observed on an i9-9980HK on 2026-08-09, which put every timing
/// roughly 2x out). `None` where the probe doesn't exist — those platforms are
/// never gated, and record `None` rather than a fabricated 100.
pub fn cpu_speed_limit() -> Option<u8> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = Command::new("pmset").args(["-g", "therm"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_cpu_speed_limit(&String::from_utf8_lossy(&out.stdout))
}

/// Split out from [`cpu_speed_limit`] so the parse is testable without a
/// subprocess. `pmset -g therm` prints the field as `\tCPU_Speed_Limit \t= 100`
/// among other lines, and prints nothing at all on machines that never report.
pub fn parse_cpu_speed_limit(output: &str) -> Option<u8> {
    output
        .lines()
        .find_map(|l| l.split_once("CPU_Speed_Limit"))
        .and_then(|(_, rest)| {
            rest.trim_start()
                .trim_start_matches('=')
                .trim()
                .parse::<u8>()
                .ok()
        })
}

/// 1-minute load average, read from `/proc/loadavg` (Linux) or
/// `sysctl -n vm.loadavg` (macOS/BSD) rather than taking a dependency for it.
pub fn load_avg_1m() -> Option<f64> {
    if let Ok(s) = std::fs::read_to_string("/proc/loadavg") {
        return s.split_whitespace().next()?.parse().ok();
    }
    let out = Command::new("sysctl").args(["-n", "vm.loadavg"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    // Formatted as `{ 1.85 2.05 2.16 }`, so the 1-minute figure is field 1.
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// Why a run measured under these conditions shouldn't be trusted, if so.
/// A start-of-run reading below 100 means it was throttled before it began;
/// an end-of-run one means it throttled itself partway through, which is just
/// as disqualifying but can only be detected after the fact.
pub fn suspect_reason(start: Option<u8>, end: Option<u8>) -> Option<String> {
    match (start, end) {
        (Some(s), _) if s < 100 => Some(format!("cpu_speed_limit={s} at start")),
        (_, Some(e)) if e < 100 => {
            Some(format!("cpu_speed_limit={e} at end (throttled during the run)"))
        }
        _ => None,
    }
}

fn git_output(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn full_commit() -> String {
    git_output(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".to_string())
}

pub fn short_commit() -> String {
    git_output(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".to_string())
}

pub fn is_dirty() -> bool {
    git_output(&["status", "--porcelain"])
        .map(|s| !s.is_empty())
        .unwrap_or(false)
}

/// `YYYY-MM-DD` in UTC, via `date -u +%F` (avoids adding a chrono dependency).
pub fn today_utc() -> String {
    Command::new("date")
        .args(["-u", "+%F"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown-date".to_string())
}

/// RFC3339-ish UTC timestamp via `date -u`.
pub fn now_utc_timestamp() -> String {
    Command::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown-timestamp".to_string())
}

pub fn detect_machine() -> Machine {
    let host = Command::new("hostname")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());

    let cpu = Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());

    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    Machine {
        host,
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        cpu,
        cores,
    }
}

/// Lists every `benchmarks/results/*.json`, sorted by filename (which sorts
/// chronologically given the `<date>_<commit>` naming). Empty (not an error)
/// if the directory doesn't exist yet.
pub fn list_result_files(repo_root: &Path) -> Result<Vec<PathBuf>> {
    let results_dir = repo_root.join("benchmarks").join("results");
    if !results_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(&results_dir)
        .with_context(|| format!("reading {}", results_dir.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    files.sort();
    Ok(files)
}

/// Loads and parses a single results file.
pub fn load(path: &Path) -> Result<ResultsFile> {
    let contents = std::fs::read_to_string(path)
        .with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&contents).with_context(|| format!("parsing {}", path.display()))
}

/// Writes `benchmarks/results/<date>_<short-commit>[_dirty].json`, appending
/// `-2`, `-3`, ... before the extension if the name is already taken.
pub fn save(repo_root: &Path, file: &ResultsFile) -> Result<PathBuf> {
    let results_dir = repo_root.join("benchmarks").join("results");
    std::fs::create_dir_all(&results_dir)
        .with_context(|| format!("creating {}", results_dir.display()))?;

    let dirty_suffix = if file.dirty { "_dirty" } else { "" };
    let base_name = format!("{}_{}{}", today_utc(), short_commit(), dirty_suffix);

    let mut candidate = results_dir.join(format!("{base_name}.json"));
    let mut n = 2;
    while candidate.exists() {
        candidate = results_dir.join(format!("{base_name}-{n}.json"));
        n += 1;
    }

    let json = serde_json::to_string_pretty(file).context("serializing results")?;
    std::fs::write(&candidate, json).with_context(|| format!("writing {}", candidate.display()))?;

    Ok(candidate)
}

#[cfg(test)]
mod env_tests {
    use super::*;

    const PMSET_SAMPLE: &str = "Note: No thermal warning level has been recorded\n\
        2026-08-09 20:02:29 +0100 CPU Power notify\n\
        \tCPU_Scheduler_Limit \t= 100\n\
        \tCPU_Available_CPUs \t= 16\n\
        \tCPU_Speed_Limit \t= 38\n";

    #[test]
    fn parses_the_speed_limit_out_of_real_pmset_output() {
        assert_eq!(Some(38), parse_cpu_speed_limit(PMSET_SAMPLE));
    }

    #[test]
    fn does_not_confuse_the_scheduler_limit_for_the_speed_limit() {
        // Both fields contain "Limit" and sit adjacent; CPU_Scheduler_Limit was
        // 100 in the sample above while the speed limit was 38, so a loose
        // match here would report a throttled machine as healthy.
        assert_eq!(Some(38), parse_cpu_speed_limit(PMSET_SAMPLE));
        assert_eq!(None, parse_cpu_speed_limit("\tCPU_Scheduler_Limit \t= 100\n"));
    }

    #[test]
    fn absent_or_unparseable_output_reads_as_unknown_not_as_healthy() {
        assert_eq!(None, parse_cpu_speed_limit(""));
        assert_eq!(None, parse_cpu_speed_limit("no such field here"));
        assert_eq!(None, parse_cpu_speed_limit("\tCPU_Speed_Limit \t= banana\n"));
    }

    #[test]
    fn a_healthy_machine_is_not_suspect() {
        assert_eq!(None, suspect_reason(Some(100), Some(100)));
    }

    #[test]
    fn unprobeable_platforms_are_not_suspect() {
        // Linux/CI record None rather than a fabricated 100; that must not
        // gate every run on those machines.
        assert_eq!(None, suspect_reason(None, None));
    }

    #[test]
    fn throttled_at_start_is_suspect() {
        let r = suspect_reason(Some(40), Some(40)).expect("must flag");
        assert!(r.contains("40"), "reason should name the limit: {r}");
        assert!(r.contains("start"), "reason should say when: {r}");
    }

    #[test]
    fn throttling_that_develops_during_the_run_is_still_suspect() {
        // The case a single pre-flight check cannot catch: a long suite heats
        // the machine under itself, so it starts clean and finishes capped.
        let r = suspect_reason(Some(100), Some(52)).expect("must flag");
        assert!(r.contains("52"), "reason should name the limit: {r}");
        assert!(r.contains("during"), "reason should say it developed: {r}");
    }

    #[test]
    fn a_missing_env_block_reads_as_not_suspect() {
        // Every run saved before 2026-08-10 has no env block. Those must keep
        // showing in trends — "conditions unknown" is not "conditions bad".
        let f = ResultsFile {
            schema: 1,
            timestamp_utc: "2026-07-29T00:00:00Z".into(),
            commit: "abc".into(),
            dirty: true,
            label: None,
            machine: Machine {
                host: "h".into(), os: "macos".into(), arch: "x86_64".into(),
                cpu: "c".into(), cores: 8,
            },
            defaults: Defaults { warmup: 3, iters: 10 },
            env: None,
            benchmarks: vec![],
        };
        assert!(!f.is_suspect());
        assert_eq!(None, f.suspect_reason());
    }
}
