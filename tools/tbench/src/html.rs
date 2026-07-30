//! Self-contained HTML report renderer (`tbench report --html`).
//!
//! Two views, per proposals/benchmark-harness.md §3.4:
//!   1. History view (always) — one line-chart panel per benchmark, tracking
//!      tantalisp's own min time across saved runs, plus a headline
//!      geomean-speedup-vs-first-run panel.
//!   2. Cross-implementation view — grouped bars normalized to tantalisp=1.0
//!      with min/max whiskers, only when the newest run has >=2 impls;
//!      otherwise a placeholder note.
//!
//! Colors, mark specs (thin lines, rounded data-ends, 2px gaps, hover
//! tooltips) and the light/dark chart chrome follow the dataviz skill's
//! reference palette.

use anyhow::{Context, Result};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::report::{self, Run};
use crate::stats;

const CATEGORICAL_LIGHT: [&str; 8] = [
    "#2a78d6", "#008300", "#e87ba4", "#eda100", "#1baf7a", "#eb6834", "#4a3aa7", "#e34948",
];
const CATEGORICAL_DARK: [&str; 8] = [
    "#3987e5", "#008300", "#d55181", "#c98500", "#199e70", "#d95926", "#9085e9", "#e66767",
];

/// Renders the full report and writes `benchmarks/results/report.html`.
/// Returns the written path.
pub fn write_report(repo_root: &Path, runs: &[Run]) -> Result<PathBuf> {
    let body = render_body(runs);
    let html = wrap_page(&body);

    let out_path = repo_root
        .join("benchmarks")
        .join("results")
        .join("report.html");
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    std::fs::write(&out_path, html).with_context(|| format!("writing {}", out_path.display()))?;
    Ok(out_path)
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn pick_unit(max_val: f64) -> (f64, &'static str) {
    if max_val < 1_000.0 {
        (1.0, "ns")
    } else if max_val < 1_000_000.0 {
        (1_000.0, "\u{b5}s")
    } else if max_val < 1_000_000_000.0 {
        (1_000_000.0, "ms")
    } else {
        (1_000_000_000.0, "s")
    }
}

fn run_x_label(r: &Run) -> String {
    let date = r.file.timestamp_utc.get(0..10).unwrap_or("?");
    format!("{date} {}", report::commit_label(r))
}

// ---------------------------------------------------------------------
// Page shell
// ---------------------------------------------------------------------

fn wrap_page(body: &str) -> String {
    format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>tbench report</title>
<style>
  :root {{
    color-scheme: light;
    --surface-1: #fcfcfb;
    --page: #f9f9f7;
    --text-primary: #0b0b0b;
    --text-secondary: #52514e;
    --muted: #898781;
    --gridline: #e1e0d9;
    --baseline: #c3c2b7;
    --border: rgba(11,11,11,0.10);
    --good: #0ca30c;
    --series-1: {s1l}; --series-2: {s2l}; --series-3: {s3l}; --series-4: {s4l};
    --series-5: {s5l}; --series-6: {s6l}; --series-7: {s7l}; --series-8: {s8l};
  }}
  @media (prefers-color-scheme: dark) {{
    :root {{
      color-scheme: dark;
      --surface-1: #1a1a19;
      --page: #0d0d0d;
      --text-primary: #ffffff;
      --text-secondary: #c3c2b7;
      --muted: #898781;
      --gridline: #2c2c2a;
      --baseline: #383835;
      --border: rgba(255,255,255,0.10);
      --good: #0ca30c;
      --series-1: {s1d}; --series-2: {s2d}; --series-3: {s3d}; --series-4: {s4d};
      --series-5: {s5d}; --series-6: {s6d}; --series-7: {s7d}; --series-8: {s8d};
    }}
  }}
  * {{ box-sizing: border-box; }}
  body {{
    margin: 0;
    padding: 24px;
    background: var(--page);
    color: var(--text-primary);
    font: 14px/1.4 system-ui, -apple-system, "Segoe UI", sans-serif;
  }}
  h1 {{ font-size: 20px; margin: 0 0 4px; }}
  h2 {{ font-size: 15px; margin: 0 0 8px; color: var(--text-primary); }}
  .sub {{ color: var(--text-secondary); margin: 0 0 24px; font-size: 13px; }}
  .panel {{
    background: var(--surface-1);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 16px;
    margin-bottom: 16px;
    overflow-x: auto;
  }}
  .grid {{
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(360px, 1fr));
    gap: 16px;
  }}
  svg {{ display: block; max-width: 100%; height: auto; }}
  .axis-label {{ fill: var(--muted); font-size: 10px; }}
  .tick-line {{ stroke: var(--gridline); stroke-width: 1; }}
  .baseline {{ stroke: var(--baseline); stroke-width: 1; }}
  .guide {{ stroke: var(--muted); stroke-width: 1; stroke-dasharray: 4 3; }}
  .note {{ color: var(--text-secondary); font-size: 13px; }}
  .dir {{ color: var(--text-secondary); font-size: 12px; font-weight: 400; white-space: nowrap; }}
  .legend {{ margin: 0 0 10px; }}
  .legend-item {{ display: inline-flex; align-items: center; gap: 5px; margin-right: 14px; font-size: 12.5px; color: var(--text-secondary); }}
  .legend-swatch {{ width: 10px; height: 10px; border-radius: 2px; display: inline-block; }}
  .headline {{ max-width: 860px; margin: 0 auto 24px; }}
  .headline h2 {{ font-size: 18px; }}
  .headline .dir {{ display: block; margin-top: 2px; }}
  table {{ border-collapse: collapse; font-size: 12.5px; width: 100%; }}
  table.data-table {{ margin-top: 8px; }}
  th, td {{ text-align: right; padding: 3px 8px; border-bottom: 1px solid var(--gridline); }}
  th:first-child, td:first-child {{ text-align: left; }}
  th {{ color: var(--text-secondary); font-weight: 600; }}
  details summary {{ cursor: pointer; color: var(--text-secondary); font-size: 12.5px; margin-top: 6px; }}
  .pt {{ cursor: pointer; }}
  .tbench-tooltip {{
    position: fixed;
    display: none;
    background: var(--surface-1);
    color: var(--text-primary);
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 4px 8px;
    font-size: 12px;
    pointer-events: none;
    z-index: 1000;
    box-shadow: 0 2px 8px rgba(0,0,0,0.15);
    white-space: pre;
  }}
</style>
</head>
<body>
{body}
<script>
(function() {{
  var tip = document.createElement('div');
  tip.className = 'tbench-tooltip';
  document.body.appendChild(tip);
  document.addEventListener('mouseover', function(e) {{
    var t = e.target.closest ? e.target.closest('.pt') : null;
    if (!t) return;
    tip.textContent = t.getAttribute('data-tooltip') || '';
    tip.style.display = 'block';
  }});
  document.addEventListener('mousemove', function(e) {{
    if (tip.style.display === 'block') {{
      tip.style.left = (e.clientX + 12) + 'px';
      tip.style.top = (e.clientY + 12) + 'px';
    }}
  }});
  document.addEventListener('mouseout', function(e) {{
    var t = e.target.closest ? e.target.closest('.pt') : null;
    if (t) tip.style.display = 'none';
  }});
}})();
</script>
</body>
</html>
"##,
        body = body,
        s1l = CATEGORICAL_LIGHT[0], s2l = CATEGORICAL_LIGHT[1], s3l = CATEGORICAL_LIGHT[2], s4l = CATEGORICAL_LIGHT[3],
        s5l = CATEGORICAL_LIGHT[4], s6l = CATEGORICAL_LIGHT[5], s7l = CATEGORICAL_LIGHT[6], s8l = CATEGORICAL_LIGHT[7],
        s1d = CATEGORICAL_DARK[0], s2d = CATEGORICAL_DARK[1], s3d = CATEGORICAL_DARK[2], s4d = CATEGORICAL_DARK[3],
        s5d = CATEGORICAL_DARK[4], s6d = CATEGORICAL_DARK[5], s7d = CATEGORICAL_DARK[6], s8d = CATEGORICAL_DARK[7],
    )
}

fn render_body(runs: &[Run]) -> String {
    if runs.is_empty() {
        return "<h1>tbench report</h1><p class=\"note\">no results to report (try --include-dirty or --machine-any).</p>".to_string();
    }

    let mut out = String::new();
    out.push_str("<h1>tbench report</h1>\n");
    out.push_str(&format!(
        "<p class=\"sub\">{} run(s), {} .. {}</p>\n",
        runs.len(),
        escape_html(&run_x_label(&runs[0])),
        escape_html(&run_x_label(&runs[runs.len() - 1])),
    ));

    out.push_str("<h2>History</h2>\n");
    out.push_str(&history_view(runs));

    out.push_str("<h2>Cross-implementation (newest run)</h2>\n");
    out.push_str(&cross_impl_view(runs));

    out.push_str("<h2>Distributions (per benchmark)</h2>\n");
    out.push_str(&distributions_view(runs));

    out
}

// ---------------------------------------------------------------------
// View 1: history (per-benchmark trend + geomean headline)
// ---------------------------------------------------------------------

fn history_view(runs: &[Run]) -> String {
    let names = report::benchmark_names(runs, "tantalisp");
    if names.is_empty() {
        return "<p class=\"note\">no tantalisp results found in the selected runs.</p>".to_string();
    }

    let n_runs = runs.len();
    let x_labels: Vec<String> = runs.iter().map(run_x_label).collect();

    let mut out = String::new();

    // Headline: the whole-suite summary. Rendered OUTSIDE the per-benchmark
    // grid, centered and larger — it aggregates the panels below and means
    // something different (unitless ratio, not a time), so it must not look
    // like just another benchmark.
    {
        // Inverted from the cumulative speedup index so this panel reads the
        // same way as every raw-time panel around it: down = faster. (1.0 =
        // first run; 0.5 = on average twice as fast as when tracking began.)
        // The index is chain-linked — see report::geomean_index for why a
        // fixed first-run base silently discarded every later-added benchmark.
        let mut points: Vec<(usize, f64, String)> = Vec::new();
        for ((i, r), g) in runs.iter().enumerate().zip(report::geomean_index(&names, runs, "tantalisp")) {
            if g.index > 0.0 {
                let rel = 1.0 / g.index;
                let link = match g.link {
                    Some((l, n)) => format!("\nvs previous run: {l:.2}x (n={n})"),
                    None => String::new(),
                };
                points.push((
                    i,
                    rel,
                    format!(
                        "{}\nrelative runtime: {:.2}x ({:.2}x cumulative speedup){}",
                        run_x_label(r), rel, g.index, link
                    ),
                ));
            }
        }
        out.push_str(&panel_wrap_class(
            "panel headline",
            "whole-suite summary: chain-linked geomean runtime",
            "↓ lower = faster · unitless: consecutive runs compared on the benchmarks they share, links multiplied (0.5 = suite runs in half its original time)",
            &render_line_panel(
                &points,
                n_runs,
                &x_labels,
                "x",
                Some((1.0, "1.0")),
                0,
            ),
            None,
        ));
    }

    // One panel per benchmark.
    out.push_str("<div class=\"grid\">\n");
    for (bi, name) in names.iter().enumerate() {
        let raw: Vec<(usize, i64)> = runs
            .iter()
            .enumerate()
            .filter_map(|(i, r)| report::min_for(r, name, "tantalisp").map(|v| (i, v)))
            .collect();
        if raw.is_empty() {
            continue;
        }
        let max_ns = raw.iter().map(|(_, v)| *v as f64).fold(f64::MIN, f64::max);
        let (divisor, unit) = pick_unit(max_ns);
        let points: Vec<(usize, f64, String)> = raw
            .iter()
            .map(|(i, v)| {
                let display = *v as f64 / divisor;
                let tooltip = format!("{}\n{}", x_labels[*i], stats::format_duration_ns(*v as f64));
                (*i, display, tooltip)
            })
            .collect();

        let table = data_table(&x_labels, &raw);
        out.push_str(&panel_wrap(
            &format!("{} (min, {})", escape_html(name), unit),
            "↓ lower = faster",
            &render_line_panel(&points, n_runs, &x_labels, unit, None, (bi + 1) % CATEGORICAL_LIGHT.len()),
            Some(&table),
        ));
    }

    out.push_str("</div>\n");
    out
}

fn panel_wrap(title: &str, direction: &str, svg: &str, table: Option<&str>) -> String {
    panel_wrap_class("panel", title, direction, svg, table)
}

fn panel_wrap_class(class: &str, title: &str, direction: &str, svg: &str, table: Option<&str>) -> String {
    let table_html = table
        .map(|t| format!("<details><summary>table</summary>{t}</details>"))
        .unwrap_or_default();
    format!(
        "<div class=\"{class}\"><h2>{title} <span class=\"dir\">{direction}</span></h2>{svg}{table_html}</div>\n"
    )
}

fn data_table(x_labels: &[String], raw: &[(usize, i64)]) -> String {
    let mut rows = String::new();
    for (i, v) in raw {
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td></tr>",
            escape_html(&x_labels[*i]),
            stats::format_duration_ns(*v as f64),
        ));
    }
    format!("<table class=\"data-table\"><thead><tr><th>run</th><th>min</th></tr></thead><tbody>{rows}</tbody></table>")
}

/// Renders one line-chart panel. `points`: (run_index in `[0, n_runs)`,
/// already-scaled display value, tooltip text). Handles 0/1/2-point series
/// gracefully (points only, no degenerate line).
fn render_line_panel(
    points: &[(usize, f64, String)],
    n_runs: usize,
    x_labels: &[String],
    unit_suffix: &str,
    guide: Option<(f64, &str)>,
    color_idx: usize,
) -> String {
    let w = 620.0_f64;
    let h = 200.0_f64;
    let pad_l = 44.0_f64;
    let pad_r = 12.0_f64;
    let pad_t = 12.0_f64;
    let pad_b = 26.0_f64;
    let plot_w = w - pad_l - pad_r;
    let plot_h = h - pad_t - pad_b;

    if points.is_empty() {
        return format!(
            "<svg viewBox=\"0 0 {w} {h}\" role=\"img\" aria-label=\"no data\"><text x=\"{}\" y=\"{}\" class=\"axis-label\" text-anchor=\"middle\">no data</text></svg>",
            w / 2.0, h / 2.0
        );
    }

    let mut values: Vec<f64> = points.iter().map(|(_, v, _)| *v).collect();
    if let Some((g, _)) = guide {
        values.push(g);
    }
    let max_v = values.iter().cloned().fold(f64::MIN, f64::max);
    let min_v = values.iter().cloned().fold(f64::MAX, f64::min);
    let span = (max_v - min_v).max(max_v.abs() * 0.05).max(1e-9);
    let lo = min_v - span * 0.15;
    let hi = max_v + span * 0.15;

    let x_of = |i: usize| -> f64 {
        if n_runs <= 1 {
            pad_l + plot_w / 2.0
        } else {
            pad_l + plot_w * (i as f64) / ((n_runs - 1) as f64)
        }
    };
    let y_of = |v: f64| -> f64 { pad_t + plot_h * (1.0 - (v - lo) / (hi - lo)) };

    let mut svg = String::new();
    svg.push_str(&format!(
        "<svg viewBox=\"0 0 {w} {h}\" role=\"img\" aria-label=\"line chart\">"
    ));
    svg.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" fill=\"var(--surface-1)\"/>"
    ));

    // 3 horizontal gridlines with y-axis labels.
    for step in 0..=2 {
        let frac = step as f64 / 2.0;
        let v = hi - frac * (hi - lo);
        let y = pad_t + plot_h * frac;
        svg.push_str(&format!(
            "<line class=\"tick-line\" x1=\"{pad_l}\" y1=\"{y:.1}\" x2=\"{}\" y2=\"{y:.1}\"/>",
            w - pad_r
        ));
        svg.push_str(&format!(
            "<text class=\"axis-label\" x=\"{}\" y=\"{:.1}\" text-anchor=\"end\">{:.2}{unit_suffix}</text>",
            pad_l - 4.0,
            y + 3.0,
            v
        ));
    }

    // Guide line (e.g. 1.0x baseline).
    if let Some((g, label)) = guide {
        if g >= lo && g <= hi {
            let y = y_of(g);
            svg.push_str(&format!(
                "<line class=\"guide\" x1=\"{pad_l}\" y1=\"{y:.1}\" x2=\"{}\" y2=\"{y:.1}\"/>",
                w - pad_r
            ));
            svg.push_str(&format!(
                "<text class=\"axis-label\" x=\"{}\" y=\"{:.1}\">{label}</text>",
                w - pad_r - 20.0,
                y - 4.0
            ));
        }
    }

    // Baseline (x-axis).
    svg.push_str(&format!(
        "<line class=\"baseline\" x1=\"{pad_l}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"/>",
        pad_t + plot_h,
        w - pad_r,
        pad_t + plot_h
    ));

    let color_var = format!("var(--series-{})", color_idx + 1);

    // Polyline (only when >=2 points).
    if points.len() >= 2 {
        let mut d = String::from("M");
        for (i, (idx, v, _)) in points.iter().enumerate() {
            let x = x_of(*idx);
            let y = y_of(*v);
            if i == 0 {
                d.push_str(&format!(" {x:.1} {y:.1}"));
            } else {
                d.push_str(&format!(" L {x:.1} {y:.1}"));
            }
        }
        svg.push_str(&format!(
            "<path d=\"{d}\" fill=\"none\" stroke=\"{color_var}\" stroke-width=\"2\" stroke-linecap=\"round\"/>"
        ));
    }

    // Points.
    for (idx, v, tooltip) in points {
        let x = x_of(*idx);
        let y = y_of(*v);
        svg.push_str(&format!(
            "<circle class=\"pt\" cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"4.5\" fill=\"{color_var}\" stroke=\"var(--surface-1)\" stroke-width=\"1.5\" data-tooltip=\"{}\"><title>{}</title></circle>",
            escape_html(tooltip),
            escape_html(tooltip),
        ));
    }

    // X-axis labels: first, last, and up to 4 evenly spaced in between.
    let label_indices = pick_x_label_indices(n_runs);
    for i in label_indices {
        let x = x_of(i);
        svg.push_str(&format!(
            "<text class=\"axis-label\" x=\"{x:.1}\" y=\"{}\" text-anchor=\"middle\">{}</text>",
            h - 6.0,
            escape_html(x_labels.get(i).map(|s| s.as_str()).unwrap_or("")),
        ));
    }

    svg.push_str("</svg>");
    svg
}

fn pick_x_label_indices(n_runs: usize) -> Vec<usize> {
    if n_runs == 0 {
        return vec![];
    }
    if n_runs <= 6 {
        return (0..n_runs).collect();
    }
    let mut idxs = BTreeSet::new();
    idxs.insert(0);
    idxs.insert(n_runs - 1);
    for step in 1..5 {
        idxs.insert(step * (n_runs - 1) / 5);
    }
    idxs.into_iter().collect()
}

// ---------------------------------------------------------------------
// View 2: cross-implementation (newest run only)
// ---------------------------------------------------------------------

struct Bar {
    bench: String,
    impl_name: String,
    norm: f64,
    norm_lo: f64,
    norm_hi: f64,
    abs_min: i64,
}

fn cross_impl_view(runs: &[Run]) -> String {
    let Some(newest) = runs.last() else {
        return "<p class=\"note\">no results loaded.</p>".to_string();
    };

    let impls: BTreeSet<String> = newest
        .file
        .benchmarks
        .iter()
        .map(|b| b.impl_name.clone())
        .collect();

    if impls.len() < 2 {
        return format!(
            "<p class=\"note\">only tantalisp data exists so far (run {}) — cross-implementation \
             comparisons will appear here once a rival driver (Clojure/SBCL/Racket) is run and \
             saved alongside it.</p>",
            escape_html(&run_x_label(newest))
        );
    }

    // Ordered impl list: tantalisp (baseline) first, rest alphabetical.
    let mut impl_list: Vec<String> = impls.into_iter().collect();
    impl_list.sort_by_key(|i| (i != "tantalisp", i.clone()));

    let bench_names: BTreeSet<String> = newest.file.benchmarks.iter().map(|b| b.name.clone()).collect();

    let mut bars: Vec<Bar> = Vec::new();
    let mut group_names: Vec<String> = Vec::new();
    let mut sub_resolution: Vec<(String, String)> = Vec::new();

    for bench in &bench_names {
        let baseline = newest
            .file
            .benchmarks
            .iter()
            .find(|b| b.name == *bench && b.impl_name == "tantalisp")
            .and_then(|b| stats::compute(b.samples()));
        let Some(baseline) = baseline else { continue };
        if baseline.min <= 0 {
            continue;
        }
        group_names.push(bench.clone());
        for impl_name in &impl_list {
            if let Some(b) = newest
                .file
                .benchmarks
                .iter()
                .find(|b| b.name == *bench && b.impl_name == *impl_name)
            {
                if let (Some(s), Some(range)) = (stats::compute(b.samples()), stats::range(b.samples())) {
                    // A 0ns min is a below-timer-resolution reading, not data:
                    // a zero bar would annihilate the geomean (it multiplies)
                    // and draw as a lying empty slot. Excluded here; the table
                    // marks it "< timer res" and the geomean reports its n.
                    if s.min <= 0 {
                        sub_resolution.push((bench.clone(), impl_name.clone()));
                        continue;
                    }
                    bars.push(Bar {
                        bench: bench.clone(),
                        impl_name: impl_name.clone(),
                        norm: s.min as f64 / baseline.min as f64,
                        norm_lo: range.0 as f64 / baseline.min as f64,
                        norm_hi: range.1 as f64 / baseline.min as f64,
                        abs_min: s.min,
                    });
                }
            }
        }
    }

    if bars.is_empty() {
        return "<p class=\"note\">no comparable benchmark+tantalisp baseline pairs in the newest run.</p>".to_string();
    }

    // geomean group, per impl, across the benchmarks that impl has VALID
    // (above-resolution) measurements for. Standard practice: invalid pairs
    // are excluded rather than zeroing the whole geomean, and n is reported
    // whenever it's less than the full benchmark count so a partial geomean
    // can't masquerade as a complete one.
    let mut geo_bars: Vec<(String, f64, usize)> = Vec::new();
    for impl_name in &impl_list {
        let norms: Vec<f64> = bars
            .iter()
            .filter(|b| b.impl_name == *impl_name)
            .map(|b| b.norm)
            .collect();
        if let Some(g) = stats::geomean(&norms) {
            geo_bars.push((impl_name.clone(), g, norms.len()));
        }
    }

    let max_norm = bars.iter().map(|b| b.norm_hi).fold(f64::MIN, f64::max).max(1.0);
    let min_norm = bars.iter().map(|b| b.norm_lo).fold(f64::MAX, f64::min).min(1.0).max(1e-6);
    let use_log = max_norm / min_norm.max(1e-9) > 10.0;

    let svg = render_bar_chart(&group_names, &impl_list, &bars, &geo_bars, use_log);

    let table = cross_impl_table(&group_names, &impl_list, &bars, &geo_bars, &sub_resolution);

    let scale_note = if use_log {
        " (log y-axis — spread exceeds 10x)"
    } else {
        ""
    };

    format!(
        "<div class=\"panel\"><h2>relative time, normalized to tantalisp = 1.0{scale_note} \
         <span class=\"dir\">↓ shorter bar = faster</span></h2>{svg}\
         <details><summary>absolute times</summary>{table}</details></div>\n"
    )
}

/// Grouped bar chart: one group per benchmark (plus a trailing "geomean"
/// group), one bar per impl within a group, colored by categorical slot
/// (tantalisp always slot 1 / blue, since it's the normalization baseline).
/// Min-max whiskers come from the raw iteration samples; y-axis switches to
/// log scale when the value spread exceeds 10x.
fn render_bar_chart(
    group_names: &[String],
    impl_list: &[String],
    bars: &[Bar],
    geo_bars: &[(String, f64, usize)],
    use_log: bool,
) -> String {
    let w = 720.0_f64;
    let h = 260.0_f64;
    let pad_l = 48.0_f64;
    let pad_r = 12.0_f64;
    let pad_t = 12.0_f64;
    let pad_b = 34.0_f64;
    let plot_w = w - pad_l - pad_r;
    let plot_h = h - pad_t - pad_b;

    let n_groups = group_names.len() + if geo_bars.is_empty() { 0 } else { 1 };
    if n_groups == 0 {
        return String::new();
    }

    let max_v = bars
        .iter()
        .map(|b| b.norm_hi)
        .chain(geo_bars.iter().map(|(_, g, _)| *g))
        .fold(1.0_f64, f64::max);
    let min_v = bars
        .iter()
        .map(|b| b.norm_lo)
        .chain(geo_bars.iter().map(|(_, g, _)| *g))
        .fold(1.0_f64, f64::min)
        .max(1e-6);

    // Value -> plot-height fraction, linear or log10.
    let to_frac = |v: f64| -> f64 {
        if use_log {
            let lo = (min_v.min(1.0) * 0.8).max(1e-6).log10();
            let hi = (max_v.max(1.0) * 1.15).log10();
            ((v.max(1e-6).log10() - lo) / (hi - lo)).clamp(0.0, 1.0)
        } else {
            let hi = max_v * 1.15;
            (v / hi).clamp(0.0, 1.0)
        }
    };

    let group_w = plot_w / n_groups as f64;
    let bar_gap = 3.0_f64;
    let bar_w = ((group_w - bar_gap * (impl_list.len() as f64 + 1.0)) / impl_list.len() as f64).max(4.0);

    let mut svg = String::new();
    svg.push_str(&format!(
        "<svg viewBox=\"0 0 {w} {h}\" role=\"img\" aria-label=\"grouped bar chart\">"
    ));
    svg.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" fill=\"var(--surface-1)\"/>"
    ));

    // Gridlines at 0.5x/1x/2x (linear) or decades (log) — keep simple: 3 lines
    // at 25/50/75% of plot height, labeled by their value.
    for step in 0..=2 {
        let frac = step as f64 / 2.0;
        let y = pad_t + plot_h * frac;
        svg.push_str(&format!(
            "<line class=\"tick-line\" x1=\"{pad_l}\" y1=\"{y:.1}\" x2=\"{}\" y2=\"{y:.1}\"/>",
            w - pad_r
        ));
    }
    // 1.0x baseline guide.
    let base_y = pad_t + plot_h * (1.0 - to_frac(1.0));
    svg.push_str(&format!(
        "<line class=\"guide\" x1=\"{pad_l}\" y1=\"{base_y:.1}\" x2=\"{}\" y2=\"{base_y:.1}\"/>",
        w - pad_r
    ));
    svg.push_str(&format!(
        "<text class=\"axis-label\" x=\"{}\" y=\"{:.1}\">1.0x</text>",
        w - pad_r - 24.0,
        base_y - 4.0
    ));

    // Baseline (x-axis).
    svg.push_str(&format!(
        "<line class=\"baseline\" x1=\"{pad_l}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"/>",
        pad_t + plot_h,
        w - pad_r,
        pad_t + plot_h
    ));

    let color_of = |impl_idx: usize| -> String { format!("var(--series-{})", (impl_idx % 8) + 1) };

    let draw_group = |svg: &mut String, group_x0: f64, label: &str, values: &[(usize, f64, Option<(f64, f64)>, String)]| {
        for (impl_idx, norm, whisker, tooltip) in values {
            let x = group_x0 + bar_gap + (*impl_idx as f64) * (bar_w + bar_gap);
            let y_top = pad_t + plot_h * (1.0 - to_frac(*norm));
            let y_base = pad_t + plot_h;
            let color = color_of(*impl_idx);
            svg.push_str(&format!(
                "<rect class=\"pt\" x=\"{x:.1}\" y=\"{y_top:.1}\" width=\"{bar_w:.1}\" height=\"{:.1}\" \
                 fill=\"{color}\" rx=\"2\" data-tooltip=\"{}\"><title>{}</title></rect>",
                (y_base - y_top).max(0.0),
                escape_html(tooltip),
                escape_html(tooltip),
            ));
            if let Some((lo, hi)) = whisker {
                let y_lo = pad_t + plot_h * (1.0 - to_frac(*lo));
                let y_hi = pad_t + plot_h * (1.0 - to_frac(*hi));
                let cx = x + bar_w / 2.0;
                svg.push_str(&format!(
                    "<line class=\"baseline\" x1=\"{cx:.1}\" y1=\"{y_lo:.1}\" x2=\"{cx:.1}\" y2=\"{y_hi:.1}\"/>"
                ));
            }
        }
        svg.push_str(&format!(
            "<text class=\"axis-label\" x=\"{:.1}\" y=\"{}\" text-anchor=\"middle\">{}</text>",
            group_x0 + group_w / 2.0,
            h - 8.0,
            escape_html(label),
        ));
    };

    for (gi, name) in group_names.iter().enumerate() {
        let group_x0 = pad_l + gi as f64 * group_w;
        let values: Vec<(usize, f64, Option<(f64, f64)>, String)> = impl_list
            .iter()
            .enumerate()
            .filter_map(|(ii, impl_name)| {
                bars.iter()
                    .find(|b| b.bench == *name && b.impl_name == *impl_name)
                    .map(|b| {
                        (
                            ii,
                            b.norm,
                            Some((b.norm_lo, b.norm_hi)),
                            format!(
                                "{} [{}]\n{:.2}x ({})",
                                name,
                                impl_name,
                                b.norm,
                                stats::format_duration_ns(b.abs_min as f64)
                            ),
                        )
                    })
            })
            .collect();
        draw_group(&mut svg, group_x0, name, &values);
    }

    if !geo_bars.is_empty() {
        let gi = group_names.len();
        let group_x0 = pad_l + gi as f64 * group_w;
        let values: Vec<(usize, f64, Option<(f64, f64)>, String)> = impl_list
            .iter()
            .enumerate()
            .filter_map(|(ii, impl_name)| {
                geo_bars
                    .iter()
                    .find(|(n, _, _)| n == impl_name)
                    .map(|(_, g, n_ok)| (ii, *g, None, format!("geomean [{impl_name}]\n{g:.2}x (n={n_ok})")))
            })
            .collect();
        draw_group(&mut svg, group_x0, "geomean", &values);
    }

    svg.push_str("</svg>");
    svg
}

fn cross_impl_table(
    group_names: &[String],
    impl_list: &[String],
    bars: &[Bar],
    geo_bars: &[(String, f64, usize)],
    sub_resolution: &[(String, String)],
) -> String {
    let mut header = String::from("<tr><th>benchmark</th>");
    for impl_name in impl_list {
        header.push_str(&format!("<th>{}</th>", escape_html(impl_name)));
    }
    header.push_str("</tr>");

    let mut rows = String::new();
    for name in group_names {
        rows.push_str(&format!("<tr><td>{}</td>", escape_html(name)));
        for impl_name in impl_list {
            match bars.iter().find(|b| b.bench == *name && b.impl_name == *impl_name) {
                Some(b) => rows.push_str(&format!(
                    "<td>{} ({:.2}x)</td>",
                    stats::format_duration_ns(b.abs_min as f64),
                    b.norm
                )),
                None => {
                    if sub_resolution.iter().any(|(b, i)| b == name && i == impl_name) {
                        rows.push_str("<td>&lt; timer res</td>");
                    } else {
                        rows.push_str("<td>-</td>");
                    }
                }
            }
        }
        rows.push_str("</tr>");
    }

    if !geo_bars.is_empty() {
        rows.push_str("<tr><td>geomean</td>");
        for impl_name in impl_list {
            match geo_bars.iter().find(|(n, _, _)| n == impl_name) {
                Some((_, g, n_ok)) if *n_ok < group_names.len() => {
                    rows.push_str(&format!("<td>{g:.2}x (n={n_ok})</td>"))
                }
                Some((_, g, _)) => rows.push_str(&format!("<td>{g:.2}x</td>")),
                None => rows.push_str("<td>-</td>"),
            }
        }
        rows.push_str("</tr>");
    }

    format!("<table class=\"data-table\"><thead>{header}</thead><tbody>{rows}</tbody></table>")
}

// ---------------------------------------------------------------------
// View 3: distributions (per benchmark, box plot of pooled iters_ns)
// ---------------------------------------------------------------------

/// One box-plot's worth of summary stats over a pooled, filtered
/// (samples > 0) set of `iters_ns` values.
struct BoxStat {
    impl_name: String,
    n: usize,
    min: i64,
    p25: f64,
    median: f64,
    p75: f64,
    max: i64,
}

/// Renders one panel per benchmark, each a box plot (one box per
/// implementation) over samples pooled across the selected `runs`.
///
/// Pooling rule (deliberately asymmetric): rival implementations don't
/// change between runs, so history only ever *adds* samples for them —
/// pool across every selected run. tantalisp's own compiler DOES change
/// commit to commit, so pooling its samples across commits would smear
/// together distributions produced by different compilers (this morning's
/// div2 can be 22x tonight's) — pool only the runs that share the newest
/// run's commit.
fn distributions_view(runs: &[Run]) -> String {
    let Some(newest) = runs.last() else {
        return "<p class=\"note\">no results loaded.</p>".to_string();
    };
    let newest_commit = newest.file.commit.clone();

    let mut impls: BTreeSet<String> = BTreeSet::new();
    let mut bench_names: BTreeSet<String> = BTreeSet::new();
    for r in runs {
        for b in &r.file.benchmarks {
            impls.insert(b.impl_name.clone());
            bench_names.insert(b.name.clone());
        }
    }
    if impls.is_empty() || bench_names.is_empty() {
        return "<p class=\"note\">no results loaded.</p>".to_string();
    }

    // Ordered impl list: tantalisp (baseline) first, rest alphabetical —
    // same rule as the cross-implementation view, so a given impl gets the
    // same categorical color slot in both sections.
    let mut impl_list: Vec<String> = impls.into_iter().collect();
    impl_list.sort_by_key(|i| (i != "tantalisp", i.clone()));

    let mut out = String::new();
    out.push_str(
        "<p class=\"note\">box = interquartile range (p25\u{2013}p75) \u{b7} line = median \u{b7} \
         whiskers = min/max of pooled samples (no outlier culling \u{2014} with pooled history \
         this grows meaningful) \u{b7} quartiles via linear interpolation. \
         <strong>Pooling:</strong> rival implementations pool samples across every selected run \
         (their behavior doesn't change run to run, so history only adds samples); tantalisp \
         pools only the runs sharing the newest run's commit (the compiler itself changes across \
         commits, so pooling across commits would smear distributions from different compilers \
         together).</p>\n",
    );
    out.push_str(&legend_html(&impl_list));

    out.push_str("<div class=\"grid\">\n");
    for bench in &bench_names {
        out.push_str(&distribution_panel(runs, bench, &impl_list, &newest_commit));
    }
    out.push_str("</div>\n");
    out
}

fn legend_html(impl_list: &[String]) -> String {
    let mut items = String::new();
    for (i, name) in impl_list.iter().enumerate() {
        let color = format!("var(--series-{})", (i % CATEGORICAL_LIGHT.len()) + 1);
        items.push_str(&format!(
            "<span class=\"legend-item\"><span class=\"legend-swatch\" style=\"background:{color}\"></span>{}</span>",
            escape_html(name)
        ));
    }
    format!("<p class=\"legend\">{items}</p>\n")
}

fn distribution_panel(runs: &[Run], bench: &str, impl_list: &[String], newest_commit: &str) -> String {
    // Pool raw (unfiltered) samples per impl under the asymmetric rule above.
    let mut pooled: Vec<(String, Vec<i64>)> = Vec::new();
    for impl_name in impl_list {
        let mut samples: Vec<i64> = Vec::new();
        let mut found = false;
        for r in runs {
            if impl_name == "tantalisp" && r.file.commit != newest_commit {
                continue;
            }
            for b in &r.file.benchmarks {
                if b.name == bench && &b.impl_name == impl_name {
                    found = true;
                    samples.extend(b.samples().iter().copied());
                }
            }
        }
        if found {
            pooled.push((impl_name.clone(), samples));
        }
    }
    if pooled.is_empty() {
        return String::new();
    }

    // A 0ns (or negative) sample is below timer resolution, not data — same
    // exclusion rule as cross_impl_view. Excluded from n; an impl left with
    // zero valid samples gets no box, just a "< timer res" table note.
    let mut boxes: Vec<BoxStat> = Vec::new();
    let mut empties: Vec<String> = Vec::new();
    for (impl_name, samples) in &pooled {
        let mut filtered: Vec<i64> = samples.iter().copied().filter(|&x| x > 0).collect();
        if filtered.is_empty() {
            empties.push(impl_name.clone());
            continue;
        }
        filtered.sort_unstable();
        let n = filtered.len();
        let min = filtered[0];
        let max = filtered[n - 1];
        let p25 = stats::quantile(&filtered, 0.25).unwrap_or(min as f64);
        let median = stats::quantile(&filtered, 0.5).unwrap_or(min as f64);
        let p75 = stats::quantile(&filtered, 0.75).unwrap_or(max as f64);
        boxes.push(BoxStat {
            impl_name: impl_name.clone(),
            n,
            min,
            p25,
            median,
            p75,
            max,
        });
    }

    let table = distribution_table(impl_list, &boxes, &empties);

    if boxes.is_empty() {
        return panel_wrap(
            &format!("{} (n/a)", escape_html(bench)),
            "\u{2193} lower = faster",
            "<p class=\"note\">all samples for this benchmark are below timer resolution.</p>",
            Some(&table),
        );
    }

    let max_ns = boxes.iter().map(|b| b.max as f64).fold(f64::MIN, f64::max);
    let min_ns = boxes.iter().map(|b| b.min as f64).fold(f64::MAX, f64::min).max(1e-9);
    let (divisor, unit) = pick_unit(max_ns);
    let use_log = max_ns / min_ns.max(1e-9) > 10.0;

    let svg = render_box_svg(impl_list, &boxes, divisor, unit, use_log);
    let scale_note = if use_log {
        " \u{b7} log scale (spread exceeds 10x)"
    } else {
        ""
    };
    let n_note: Vec<String> = boxes.iter().map(|b| format!("{}: n={}", b.impl_name, b.n)).collect();

    let body = format!(
        "<p class=\"note\">{}{scale_note}</p>{svg}",
        escape_html(&n_note.join(" \u{b7} "))
    );

    panel_wrap(
        &format!("{} ({unit})", escape_html(bench)),
        "\u{2193} lower = faster",
        &body,
        Some(&table),
    )
}

fn distribution_table(impl_list: &[String], boxes: &[BoxStat], empties: &[String]) -> String {
    let mut rows = String::new();
    for impl_name in impl_list {
        if let Some(b) = boxes.iter().find(|b| &b.impl_name == impl_name) {
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(impl_name),
                b.n,
                stats::format_duration_ns(b.min as f64),
                stats::format_duration_ns(b.p25),
                stats::format_duration_ns(b.median),
                stats::format_duration_ns(b.p75),
                stats::format_duration_ns(b.max as f64),
            ));
        } else if empties.iter().any(|e| e == impl_name) {
            rows.push_str(&format!(
                "<tr><td>{}</td><td>0</td><td colspan=\"5\">&lt; timer res</td></tr>",
                escape_html(impl_name)
            ));
        }
        // impls with no data at all for this benchmark are omitted entirely.
    }
    format!(
        "<table class=\"data-table\"><thead><tr><th>impl</th><th>n</th><th>min</th><th>p25</th>\
         <th>median</th><th>p75</th><th>max</th></tr></thead><tbody>{rows}</tbody></table>"
    )
}

/// Vertical box-and-whisker plot: one box per impl (in `order`, skipping
/// impls with no valid samples), y-axis is time (adaptively scaled to
/// `unit`/`divisor` by the caller), linear or log10 per `use_log` — mirrors
/// the log-scale threshold rule in `cross_impl_view`.
fn render_box_svg(order: &[String], boxes: &[BoxStat], divisor: f64, unit: &str, use_log: bool) -> String {
    let w = 620.0_f64;
    let h = 200.0_f64;
    let pad_l = 48.0_f64;
    let pad_r = 12.0_f64;
    let pad_t = 12.0_f64;
    let pad_b = 30.0_f64;
    let plot_w = w - pad_l - pad_r;
    let plot_h = h - pad_t - pad_b;

    let present: Vec<&BoxStat> = order
        .iter()
        .filter_map(|name| boxes.iter().find(|b| &b.impl_name == name))
        .collect();
    if present.is_empty() {
        return format!(
            "<svg viewBox=\"0 0 {w} {h}\" role=\"img\" aria-label=\"no data\"><text x=\"{}\" y=\"{}\" class=\"axis-label\" text-anchor=\"middle\">no data</text></svg>",
            w / 2.0, h / 2.0
        );
    }

    let to_disp = |ns: f64| ns / divisor;
    let max_v = present.iter().map(|b| to_disp(b.max as f64)).fold(f64::MIN, f64::max);
    let min_v = present
        .iter()
        .map(|b| to_disp(b.min as f64))
        .fold(f64::MAX, f64::min)
        .max(1e-9);

    // Explicit lo/hi (in the scale's own space) so gridlines can be labeled
    // with their inverse value, same spirit as render_line_panel.
    let (lo, hi) = if use_log {
        ((min_v * 0.8).max(1e-9).log10(), (max_v * 1.15).log10())
    } else {
        let span = (max_v - min_v).max(max_v.abs() * 0.05).max(1e-9);
        (((min_v - span * 0.1).max(0.0)), max_v + span * 0.1)
    };
    let to_frac = |v: f64| -> f64 {
        let v = if use_log { v.max(1e-9).log10() } else { v };
        ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
    };
    let value_at_frac = |frac: f64| -> f64 {
        let v = lo + frac * (hi - lo);
        if use_log { 10f64.powf(v) } else { v }
    };

    let mut svg = String::new();
    svg.push_str(&format!(
        "<svg viewBox=\"0 0 {w} {h}\" role=\"img\" aria-label=\"box plot\">"
    ));
    svg.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" fill=\"var(--surface-1)\"/>"
    ));

    // 3 horizontal gridlines with y-axis labels (top/mid/bottom of scale).
    for step in 0..=2 {
        let frac = step as f64 / 2.0;
        let y = pad_t + plot_h * frac;
        svg.push_str(&format!(
            "<line class=\"tick-line\" x1=\"{pad_l}\" y1=\"{y:.1}\" x2=\"{}\" y2=\"{y:.1}\"/>",
            w - pad_r
        ));
        svg.push_str(&format!(
            "<text class=\"axis-label\" x=\"{}\" y=\"{:.1}\" text-anchor=\"end\">{:.2}{unit}</text>",
            pad_l - 4.0,
            y + 3.0,
            value_at_frac(1.0 - frac),
        ));
    }

    // Baseline (x-axis).
    svg.push_str(&format!(
        "<line class=\"baseline\" x1=\"{pad_l}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"/>",
        pad_t + plot_h,
        w - pad_r,
        pad_t + plot_h
    ));

    let n_boxes = present.len();
    let slot_w = plot_w / n_boxes as f64;
    let box_w = (slot_w * 0.45).clamp(10.0, 48.0);

    for (i, b) in present.iter().enumerate() {
        let color_idx = order.iter().position(|n| n == &b.impl_name).unwrap_or(i);
        let color = format!("var(--series-{})", (color_idx % CATEGORICAL_LIGHT.len()) + 1);
        let cx = pad_l + slot_w * (i as f64 + 0.5);

        let y_min = pad_t + plot_h * (1.0 - to_frac(to_disp(b.min as f64)));
        let y_p25 = pad_t + plot_h * (1.0 - to_frac(to_disp(b.p25)));
        let y_med = pad_t + plot_h * (1.0 - to_frac(to_disp(b.median)));
        let y_p75 = pad_t + plot_h * (1.0 - to_frac(to_disp(b.p75)));
        let y_max = pad_t + plot_h * (1.0 - to_frac(to_disp(b.max as f64)));

        let tooltip = format!(
            "{} [{}]\nn={}\nmax {}\np75 {}\nmedian {}\np25 {}\nmin {}",
            b.impl_name,
            b.impl_name,
            b.n,
            stats::format_duration_ns(b.max as f64),
            stats::format_duration_ns(b.p75),
            stats::format_duration_ns(b.median),
            stats::format_duration_ns(b.p25),
            stats::format_duration_ns(b.min as f64),
        );
        let tooltip_esc = escape_html(&tooltip);

        // Whisker: vertical line min->max, with small horizontal caps.
        svg.push_str(&format!(
            "<line class=\"baseline\" x1=\"{cx:.1}\" y1=\"{y_min:.1}\" x2=\"{cx:.1}\" y2=\"{y_max:.1}\"/>"
        ));
        let cap_half = box_w * 0.2;
        svg.push_str(&format!(
            "<line class=\"baseline\" x1=\"{:.1}\" y1=\"{y_min:.1}\" x2=\"{:.1}\" y2=\"{y_min:.1}\"/>",
            cx - cap_half,
            cx + cap_half,
        ));
        svg.push_str(&format!(
            "<line class=\"baseline\" x1=\"{:.1}\" y1=\"{y_max:.1}\" x2=\"{:.1}\" y2=\"{y_max:.1}\"/>",
            cx - cap_half,
            cx + cap_half,
        ));

        // Box: p25..p75, filled at low opacity, solid stroke.
        let box_x = cx - box_w / 2.0;
        let box_top = y_p75.min(y_p25);
        let box_h = (y_p25 - y_p75).abs().max(1.0);
        svg.push_str(&format!(
            "<rect class=\"pt\" x=\"{box_x:.1}\" y=\"{box_top:.1}\" width=\"{box_w:.1}\" height=\"{box_h:.1}\" \
             fill=\"{color}\" fill-opacity=\"0.18\" stroke=\"{color}\" stroke-width=\"1.5\" rx=\"2\" \
             data-tooltip=\"{tooltip_esc}\"><title>{tooltip_esc}</title></rect>"
        ));

        // Median line.
        svg.push_str(&format!(
            "<line x1=\"{:.1}\" y1=\"{y_med:.1}\" x2=\"{:.1}\" y2=\"{y_med:.1}\" stroke=\"{color}\" stroke-width=\"2\"/>",
            box_x,
            box_x + box_w,
        ));

        // X-axis label: impl name + n, small.
        svg.push_str(&format!(
            "<text class=\"axis-label\" x=\"{cx:.1}\" y=\"{}\" text-anchor=\"middle\">{} (n={})</text>",
            h - 6.0,
            escape_html(&b.impl_name),
            b.n,
        ));
    }

    svg.push_str("</svg>");
    svg
}
