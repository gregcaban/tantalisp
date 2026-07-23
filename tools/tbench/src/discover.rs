//! Finding the repo root and enumerating `benchmarks/suite/*/bench.toml`.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Deserialize)]
pub struct BenchToml {
    pub name: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub expected: String,
    pub warmup: u32,
    pub iters: u32,
    pub timeout_secs: u64,
    #[serde(default = "default_status")]
    pub status: String,
}

fn default_status() -> String {
    "ok".to_string()
}

impl BenchToml {
    pub fn is_broken(&self) -> bool {
        self.status.starts_with("broken:")
    }
}

#[derive(Debug, Clone)]
pub struct Discovered {
    pub dir: PathBuf,
    pub toml: BenchToml,
}

impl Discovered {
    pub fn tlsp_path(&self) -> PathBuf {
        self.dir.join(format!("{}.tlsp", self.toml.name))
    }
}

/// `git rev-parse --show-toplevel`, falling back to walking up from `cwd`
/// looking for a `Cargo.toml` containing a `[workspace]` section.
pub fn find_repo_root() -> Result<PathBuf> {
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Ok(PathBuf::from(s));
            }
        }
    }

    let mut dir = std::env::current_dir().context("getting current dir")?;
    loop {
        let candidate = dir.join("Cargo.toml");
        if candidate.is_file() {
            let contents = std::fs::read_to_string(&candidate)?;
            if contents.contains("[workspace]") {
                return Ok(dir);
            }
        }
        if !dir.pop() {
            bail!("could not locate repo root (no [workspace] Cargo.toml found)");
        }
    }
}

/// Discover all benchmarks under `benchmarks/suite/*/bench.toml`, optionally
/// filtered by explicit bench names or a suite tag. `None`/`None` returns all.
pub fn discover(
    repo_root: &Path,
    bench_filter: Option<&[String]>,
    suite_tag: Option<&str>,
) -> Result<Vec<Discovered>> {
    let suite_dir = repo_root.join("benchmarks").join("suite");
    let mut found = Vec::new();

    if !suite_dir.is_dir() {
        return Ok(found);
    }

    let mut entries: Vec<PathBuf> = std::fs::read_dir(&suite_dir)
        .with_context(|| format!("reading {}", suite_dir.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    entries.sort();

    for dir in entries {
        let toml_path = dir.join("bench.toml");
        if !toml_path.is_file() {
            continue;
        }
        let contents = std::fs::read_to_string(&toml_path)
            .with_context(|| format!("reading {}", toml_path.display()))?;
        let toml: BenchToml = toml::from_str(&contents)
            .with_context(|| format!("parsing {}", toml_path.display()))?;

        if let Some(names) = bench_filter {
            if !names.iter().any(|n| n == &toml.name) {
                continue;
            }
        }
        if let Some(tag) = suite_tag {
            if !toml.tags.iter().any(|t| t == tag) {
                continue;
            }
        }

        found.push(Discovered { dir, toml });
    }

    Ok(found)
}
