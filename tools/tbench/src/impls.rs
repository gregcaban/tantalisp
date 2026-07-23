//! Implementation registry: what "tantalisp", "clojure", "racket" mean in
//! terms of a rival suite-file extension, an invocation, and a self-timing
//! driver file under `benchmarks/drivers/`.
//!
//! Adding a new rival implementation is: one `ImplSpec` entry here, a
//! `benchmarks/drivers/driver.<ext>`, and per-benchmark `<name>.<ext>` files
//! under `benchmarks/suite/*/`. No other harness code needs to change.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy)]
pub struct ImplSpec {
    /// `--impl` name, and the `impl` field stamped into results JSON.
    pub name: &'static str,
    /// Extension of the per-benchmark suite file, e.g. `benchmarks/suite/fib/fib.clj`.
    pub source_ext: &'static str,
    /// Driver filename under `benchmarks/drivers/`.
    pub driver_file: &'static str,
}

pub const ALL: &[ImplSpec] = &[
    ImplSpec {
        name: "tantalisp",
        source_ext: "tlsp",
        driver_file: "driver.tlsp",
    },
    ImplSpec {
        name: "clojure",
        source_ext: "clj",
        driver_file: "driver.clj",
    },
    ImplSpec {
        name: "racket",
        source_ext: "rkt",
        driver_file: "driver.rkt",
    },
    ImplSpec {
        name: "sbcl",
        source_ext: "lisp",
        driver_file: "driver.lisp",
    },
    ImplSpec {
        name: "chez",
        source_ext: "ss",
        driver_file: "driver.ss",
    },
];

pub fn find(name: &str) -> Option<ImplSpec> {
    ALL.iter().copied().find(|s| s.name == name)
}

pub fn known_names() -> String {
    ALL.iter().map(|s| s.name).collect::<Vec<_>>().join(", ")
}

/// Why an implementation isn't runnable right now, if at all.
pub enum Availability {
    Ready { driver_path: PathBuf },
    Unavailable { reason: String },
}

/// Checks the implementation's binary is on PATH (rivals) or built
/// (tantalisp's own release binary), and that its driver file exists.
/// Never errors — unavailability is data (a SKIP), not a harness bug.
pub fn check(repo_root: &Path, spec: &ImplSpec) -> Availability {
    let driver_path = repo_root.join("benchmarks").join("drivers").join(spec.driver_file);
    if !driver_path.is_file() {
        return Availability::Unavailable {
            reason: format!("missing driver: {}", driver_path.display()),
        };
    }

    match spec.name {
        "tantalisp" => {
            let binary = tantalisp_binary(repo_root);
            if binary.is_file() {
                Availability::Ready { driver_path }
            } else {
                Availability::Unavailable {
                    reason: format!("binary not built: {} (run: cargo build --release)", binary.display()),
                }
            }
        }
        other => {
            if on_path(other) {
                Availability::Ready { driver_path }
            } else {
                Availability::Unavailable {
                    reason: format!("`{other}` not found on PATH"),
                }
            }
        }
    }
}

pub fn tantalisp_binary(repo_root: &Path) -> PathBuf {
    repo_root.join("target/release/tantalisp")
}

fn on_path(bin: &str) -> bool {
    Command::new("which")
        .arg(bin)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Builds the (not-yet-spawned) command that runs `tmp_file` under this
/// implementation.
pub fn build_command(repo_root: &Path, spec: &ImplSpec, tmp_file: &Path) -> Result<Command> {
    let mut cmd = match spec.name {
        "tantalisp" => {
            let mut c = Command::new(tantalisp_binary(repo_root));
            c.arg("--file").arg(tmp_file);
            c
        }
        "clojure" => {
            let mut c = Command::new("clojure");
            c.arg("-M").arg(tmp_file);
            c
        }
        "racket" => {
            let mut c = Command::new("racket");
            c.arg(tmp_file);
            c
        }
        "sbcl" => {
            let mut c = Command::new("sbcl");
            c.arg("--script").arg(tmp_file);
            c
        }
        "chez" => {
            let mut c = Command::new("chez");
            c.arg("--script").arg(tmp_file);
            c
        }
        other => bail!("no invocation registered for impl {other:?}"),
    };
    cmd.current_dir(repo_root);
    Ok(cmd)
}

/// Path to a benchmark's suite source file for this implementation, e.g.
/// `benchmarks/suite/fib/fib.clj`.
pub fn source_path(bench_dir: &Path, bench_name: &str, spec: &ImplSpec) -> PathBuf {
    bench_dir.join(format!("{bench_name}.{}", spec.source_ext))
}

/// Parses a comma-separated `--impl` value into specs, erroring on any name
/// not in the registry (a typo should fail loudly, unlike a missing binary
/// or missing suite file, which are legitimate skips).
pub fn parse_impl_list(raw: &[String]) -> Result<Vec<ImplSpec>> {
    raw.iter()
        .map(|name| {
            find(name).with_context(|| format!("unknown --impl {name:?} (known: {})", known_names()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_known_names() {
        assert!(find("tantalisp").is_some());
        assert!(find("clojure").is_some());
        assert!(find("racket").is_some());
        assert!(find("sbcl").is_some());
        assert!(find("chez").is_some());
        assert!(find("bogus").is_none());
    }

    #[test]
    fn parse_impl_list_rejects_unknown() {
        let err = parse_impl_list(&["tantalisp".to_string(), "nope".to_string()]).unwrap_err();
        assert!(err.to_string().contains("nope"));
    }

    #[test]
    fn parse_impl_list_accepts_known_multi() {
        let specs = parse_impl_list(&["tantalisp".to_string(), "racket".to_string()]).unwrap();
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].name, "tantalisp");
        assert_eq!(specs[1].name, "racket");
    }

    #[test]
    fn parse_impl_list_accepts_sbcl_and_chez() {
        let specs = parse_impl_list(&["sbcl".to_string(), "chez".to_string()]).unwrap();
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].name, "sbcl");
        assert_eq!(specs[0].source_ext, "lisp");
        assert_eq!(specs[1].name, "chez");
        assert_eq!(specs[1].source_ext, "ss");
    }

    #[test]
    fn check_missing_binary_is_unavailable_not_error() {
        // A bogus repo root has no built binary and no drivers dir at all,
        // so this exercises the "driver missing" branch without touching PATH.
        let bogus_root = std::env::temp_dir().join("tbench_test_bogus_root_does_not_exist");
        let spec = find("tantalisp").unwrap();
        match check(&bogus_root, &spec) {
            Availability::Unavailable { .. } => {}
            Availability::Ready { .. } => panic!("expected unavailable for a bogus repo root"),
        }
    }

    #[test]
    fn source_path_builds_expected_extension() {
        let dir = Path::new("/repo/benchmarks/suite/fib");
        let spec = find("clojure").unwrap();
        assert_eq!(
            source_path(dir, "fib", &spec),
            PathBuf::from("/repo/benchmarks/suite/fib/fib.clj")
        );
    }
}
