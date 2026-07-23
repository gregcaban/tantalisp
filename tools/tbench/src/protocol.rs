//! Stateful line parser for the tbench driver protocol.
//!
//! The driver (`benchmarks/drivers/driver.tlsp`) prints marker lines
//! (`bench:warmup`, `bench:iters`, `bench:result`) that switch which section
//! subsequent lines belong to. Lines before the first marker (prelude banner,
//! blank lines) are ignored. In the warmup/iters sections, lines that parse as
//! `i64` are samples; anything else is ignored. In the result section, the
//! first non-empty line is the result value; everything else in that section
//! is ignored.

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ParsedOutput {
    pub warmup_ns: Vec<i64>,
    pub iters_ns: Vec<i64>,
    pub result: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    None,
    Warmup,
    Iters,
    Result,
}

pub fn parse(stdout: &str) -> ParsedOutput {
    let mut section = Section::None;
    let mut out = ParsedOutput::default();

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        match line {
            "bench:warmup" => {
                section = Section::Warmup;
                continue;
            }
            "bench:iters" => {
                section = Section::Iters;
                continue;
            }
            "bench:result" => {
                section = Section::Result;
                continue;
            }
            _ => {}
        }

        match section {
            Section::None => {} // prelude banner / blank lines, ignored
            Section::Warmup => {
                if let Ok(n) = line.parse::<i64>() {
                    out.warmup_ns.push(n);
                }
            }
            Section::Iters => {
                if let Ok(n) = line.parse::<i64>() {
                    out.iters_ns.push(n);
                }
            }
            Section::Result => {
                if out.result.is_none() && !line.is_empty() {
                    out.result = Some(line.to_string());
                }
                // everything else in the result section is ignored
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input() {
        let p = parse("");
        assert_eq!(p, ParsedOutput::default());
    }

    #[test]
    fn full_protocol_happy_path() {
        let input = "Loaded standard library from prelude.tlsp\n\
                     bench:warmup\n\
                     100\n\
                     200\n\
                     bench:iters\n\
                     10\n\
                     11\n\
                     12\n\
                     bench:result\n\
                     42\n";
        let p = parse(input);
        assert_eq!(p.warmup_ns, vec![100, 200]);
        assert_eq!(p.iters_ns, vec![10, 11, 12]);
        assert_eq!(p.result.as_deref(), Some("42"));
    }

    #[test]
    fn prelude_banner_and_blank_lines_before_first_marker_ignored() {
        let input = "Loaded standard library from prelude.tlsp\n\n\nbench:result\nhello\n";
        let p = parse(input);
        assert!(p.warmup_ns.is_empty());
        assert!(p.iters_ns.is_empty());
        assert_eq!(p.result.as_deref(), Some("hello"));
    }

    #[test]
    fn junk_lines_interspersed_with_samples_are_ignored() {
        let input = "bench:warmup\nnot-a-number\n5\n\n6\nfoo bar\nbench:iters\n1\n2\n";
        let p = parse(input);
        assert_eq!(p.warmup_ns, vec![5, 6]);
        assert_eq!(p.iters_ns, vec![1, 2]);
    }

    #[test]
    fn missing_warmup_section() {
        let input = "bench:iters\n1\n2\n3\nbench:result\nok\n";
        let p = parse(input);
        assert!(p.warmup_ns.is_empty());
        assert_eq!(p.iters_ns, vec![1, 2, 3]);
        assert_eq!(p.result.as_deref(), Some("ok"));
    }

    #[test]
    fn missing_result_section() {
        let input = "bench:warmup\n1\nbench:iters\n2\n";
        let p = parse(input);
        assert_eq!(p.warmup_ns, vec![1]);
        assert_eq!(p.iters_ns, vec![2]);
        assert_eq!(p.result, None);
    }

    #[test]
    fn markers_in_unusual_order() {
        // result before iters before warmup — parser just tracks current section,
        // doesn't enforce ordering.
        let input = "bench:result\nR\nbench:iters\n7\nbench:warmup\n3\n";
        let p = parse(input);
        assert_eq!(p.result.as_deref(), Some("R"));
        assert_eq!(p.iters_ns, vec![7]);
        assert_eq!(p.warmup_ns, vec![3]);
    }

    #[test]
    fn repeated_markers_reset_section_but_accumulate_samples() {
        let input = "bench:iters\n1\nbench:iters\n2\n3\n";
        let p = parse(input);
        assert_eq!(p.iters_ns, vec![1, 2, 3]);
    }

    #[test]
    fn only_first_non_empty_result_line_kept() {
        let input = "bench:result\n\nfirst\nsecond\nthird\n";
        let p = parse(input);
        assert_eq!(p.result.as_deref(), Some("first"));
    }

    #[test]
    fn no_markers_at_all() {
        let input = "just some random program output\n123\n456\n";
        let p = parse(input);
        assert_eq!(p, ParsedOutput::default());
    }

    #[test]
    fn negative_and_zero_samples_parse() {
        let input = "bench:warmup\n0\n-5\nbench:iters\n-1\n";
        let p = parse(input);
        assert_eq!(p.warmup_ns, vec![0, -5]);
        assert_eq!(p.iters_ns, vec![-1]);
    }
}
