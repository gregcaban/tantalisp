//! Every benchmark in `benchmarks/suite` answers what its `bench.toml`
//! expects, when run the way `tbench` runs it: the benchmark file followed by
//! the timing driver, in the real binary.
//!
//! A benchmark that prints the wrong answer has no timing worth recording, so
//! run this before the suite:
//!
//!     cargo test --test benchmark_results -- --test-threads=1

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn suite_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("benchmarks/suite")
}

/// The value of `key = "…"` in a `bench.toml`.
fn toml_string(toml: &str, key: &str) -> Option<String> {
    toml.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches('"').to_string())
    })
}

/// What the driver prints after its `bench:result` marker.
fn driver_result(name: &str) -> String {
    let dir = suite_dir().join(name);
    let program = fs::read_to_string(dir.join(format!("{name}.tlsp"))).expect("benchmark source");
    let driver = fs::read_to_string(suite_dir().join("../drivers/driver.tlsp"))
        .expect("timing driver")
        .replace("%WARMUP%", "1")
        .replace("%ITERS%", "2");
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("benchmark_{name}.tlsp"));
    fs::write(&path, format!("{program}\n{driver}")).expect("write the driven benchmark");

    let out = Command::new(env!("CARGO_BIN_EXE_tantalisp"))
        .arg("--file")
        .arg(&path)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("failed to spawn tantalisp binary");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{name} exited with {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}", out.status.code());

    let mut lines = stdout.lines().skip_while(|line| *line != "bench:result");
    lines.next().unwrap_or_else(|| panic!("{name} never reached bench:result\nstdout:\n{stdout}\nstderr:\n{stderr}"));
    lines.next().unwrap_or_else(|| panic!("{name} printed no result\nstdout:\n{stdout}")).to_string()
}

fn answers_what_its_bench_toml_expects(name: &str) {
    let toml = fs::read_to_string(suite_dir().join(name).join("bench.toml")).expect("bench.toml");
    let expected = toml_string(&toml, "expected").expect("bench.toml has an expected result");
    assert_eq!(driver_result(name), expected, "result of benchmark {name}");
}

macro_rules! benchmark_tests {
    ($($name:ident),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                answers_what_its_bench_toml_expects(stringify!($name));
            }
        )*

        const TESTED: &[&str] = &[$(stringify!($name)),*];
    };
}

benchmark_tests!(
    boyer, browse, deriv, div2, fib, mapfilter, respec, sum, sumf, tak, takl, triang,
    // lazy sequences: lzcached and lzfor fail until `lazy-seq` and `for` exist
    lzcached, lzfind, lzfor, lzfused, lzrange, lztake, lzvec, lzwalk,
);

#[test]
fn every_benchmark_in_the_suite_has_a_test() {
    let mut in_suite: Vec<String> = fs::read_dir(suite_dir())
        .expect("benchmarks/suite")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().join("bench.toml").exists())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    in_suite.sort();
    let mut tested: Vec<String> = TESTED.iter().map(|name| name.to_string()).collect();
    tested.sort();
    assert_eq!(tested, in_suite, "add the benchmark to benchmark_tests! above");
}
