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

#[derive(Debug, Serialize, Deserialize)]
pub struct ResultsFile {
    pub schema: u32,
    pub timestamp_utc: String,
    pub commit: String,
    pub dirty: bool,
    pub label: Option<String>,
    pub machine: Machine,
    pub defaults: Defaults,
    pub benchmarks: Vec<BenchmarkResult>,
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
