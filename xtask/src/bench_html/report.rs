//! Results: `results.md` (tables for the README), `samples.tsv` (every timed run) and
//! `inputs.tsv` (bytes, SHA-256 and source of every input).

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::engines::{self, Engine, Mode};
use super::{DocResult, Measured};

pub fn write(out: &Path, engines: &[Engine], results: &[DocResult], env: &str) -> Result<(), String> {
    let mut md = String::new();
    md.push_str("## Environment\n\n```text\n");
    md.push_str(env);
    md.push_str("```\n\n");
    md.push_str(&inputs_table(results));
    md.push_str(&timing_table(engines, results, Mode::CommonMark));
    md.push_str(&identity_table(engines, results));
    md.push_str(&wins_table(engines, results));
    md.push_str(&timing_table(engines, results, Mode::Extensions));
    save(&out.join("results.md"), &md)?;
    save(&out.join("samples.tsv"), &samples_tsv(engines, results))?;
    save(&out.join("inputs.tsv"), &inputs_tsv(results))?;
    println!("==> {}", out.join("results.md").display());
    Ok(())
}

fn save(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Median (the middle sample; the mean of the two middle ones for an even count).
pub fn median(samples: &[Duration]) -> Duration {
    let sorted = sorted(samples);
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2
    }
}

/// 90th percentile, nearest rank.
pub fn p90(samples: &[Duration]) -> Duration {
    let sorted = sorted(samples);
    let rank = (sorted.len() * 9).div_ceil(10);
    sorted[rank.max(1) - 1]
}

fn sorted(samples: &[Duration]) -> Vec<Duration> {
    let mut sorted = samples.to_vec();
    sorted.sort();
    sorted
}

fn ms(d: Duration) -> String {
    format!("{:.3}", d.as_secs_f64() * 1000.0)
}

fn bytes(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn of_mode(engines: &[Engine], mode: Mode) -> Vec<usize> {
    (0..engines.len()).filter(|&i| engines[i].mode == mode).collect()
}

fn inputs_table(results: &[DocResult]) -> String {
    let mut md = String::from("## Inputs\n\n| Document | Bytes | SHA-256 | Source |\n| --- | ---: | --- | --- |\n");
    for r in results {
        let d = &r.doc;
        let _ = writeln!(
            md,
            "| {} | {} | `{}…` | {} |",
            d.label,
            bytes(d.bytes),
            &d.sha256[..16],
            d.origin
        );
    }
    md.push('\n');
    md
}

fn timing_table(engines: &[Engine], results: &[DocResult], mode: Mode) -> String {
    let columns = of_mode(engines, mode);
    let mut md = match mode {
        Mode::CommonMark => String::from("## CommonMark settings: median / p90 ms per process\n\n"),
        Mode::Extensions => String::from("## Extensions on: median / p90 ms per process (not compared)\n\n"),
    };
    md.push_str(&header(engines, &columns, &["Load"]));
    for r in results {
        let fastest = fastest_exact(&r.per_engine, &columns);
        let _ = write!(md, "| {} | {} |", r.doc.label, bytes(r.doc.bytes));
        for &i in &columns {
            let _ = write!(md, " {} |", timing_cell(&r.per_engine[i], mode, Some(i) == fastest));
        }
        let _ = writeln!(md, " {:.1}→{:.1} |", r.load_before, r.load_after);
    }
    md.push('\n');
    md
}

fn header(engines: &[Engine], columns: &[usize], extra: &[&str]) -> String {
    let mut head = String::from("| Document | Bytes |");
    let mut rule = String::from("| --- | ---: |");
    for &i in columns {
        let _ = write!(head, " {} |", engines[i].label);
        rule.push_str(" ---: |");
    }
    for name in extra {
        let _ = write!(head, " {name} |");
        rule.push_str(" ---: |");
    }
    format!("{head}\n{rule}\n")
}

/// The engine with the lowest median among those that wrote cmark's exact bytes.
fn fastest_exact(per_engine: &[Measured], columns: &[usize]) -> Option<usize> {
    let exact = columns.iter().copied().filter(|&i| per_engine[i].check.exact);
    exact.min_by_key(|&i| median(&per_engine[i].samples))
}

fn timing_cell(m: &Measured, mode: Mode, fastest: bool) -> String {
    let median = ms(median(&m.samples));
    let p90 = ms(p90(&m.samples));
    match (mode, fastest, m.check.exact) {
        (Mode::CommonMark, true, _) => format!("**{median}** / {p90}"),
        (Mode::CommonMark, false, false) => format!("{median}† / {p90}"),
        _ => format!("{median} / {p90}"),
    }
}

fn identity_table(engines: &[Engine], results: &[DocResult]) -> String {
    let columns = of_mode(engines, Mode::CommonMark);
    let mut md = String::from("## Byte identity with `cmark --unsafe`\n\n");
    md.push_str("Identical, or the offset of the first differing byte and the HTML size.\n\n");
    md.push_str(&header(engines, &columns, &[]));
    for r in results {
        let _ = write!(md, "| {} | {} |", r.doc.label, bytes(r.doc.bytes));
        for &i in &columns {
            let check = &r.per_engine[i].check;
            let cell = match check.first_difference {
                None => "identical".to_string(),
                Some(at) => format!("byte {} of {}", bytes(at as u64), bytes(check.html_bytes as u64)),
            };
            let _ = write!(md, " {cell} |");
        }
        md.push('\n');
    }
    md.push_str("| **Identical** | |");
    for &i in &columns {
        let identical = results.iter().filter(|r| r.per_engine[i].check.exact).count();
        let _ = write!(md, " {identical}/{} |", results.len());
    }
    md.push_str("\n\n");
    md
}

/// Markise against each other program, on documents where both wrote cmark's exact bytes.
fn wins_table(engines: &[Engine], results: &[DocResult]) -> String {
    let Some(markise) = engines.iter().position(|e| e.id == "markise") else {
        return String::new();
    };
    let mut md = String::from("## Markise wins (lower median, both byte-identical to cmark)\n\n");
    md.push_str("| Compared with | Markise faster | Comparable documents |\n| --- | ---: | ---: |\n");
    for other in of_mode(engines, Mode::CommonMark).into_iter().filter(|&i| i != markise) {
        let both = results
            .iter()
            .filter(|r| r.per_engine[markise].check.exact && r.per_engine[other].check.exact);
        let faster = |r: &&DocResult| median(&r.per_engine[markise].samples) < median(&r.per_engine[other].samples);
        let (wins, total) = both.fold((0, 0), |(w, t), r| (w + usize::from(faster(&r)), t + 1));
        let _ = writeln!(md, "| {} | {wins} | {total} |", engines[other].label);
    }
    md.push('\n');
    md
}

fn samples_tsv(engines: &[Engine], results: &[DocResult]) -> String {
    let mut tsv = String::from("document\tengine\texact\tseconds...\n");
    for r in results {
        for (engine, m) in engines.iter().zip(&r.per_engine) {
            let _ = write!(tsv, "{}\t{}\t{}", r.doc.name, engine.id, m.check.exact);
            for s in &m.samples {
                let _ = write!(tsv, "\t{:.6}", s.as_secs_f64());
            }
            tsv.push('\n');
        }
    }
    tsv
}

fn inputs_tsv(results: &[DocResult]) -> String {
    let mut tsv = String::from("document\tbytes\tsha256\tsource\n");
    for r in results {
        let d = &r.doc;
        let _ = writeln!(tsv, "{}\t{}\t{}\t{}", d.name, d.bytes, d.sha256, d.origin);
    }
    tsv
}

/// Machine, OS, toolchain, commit and program versions, one fact per line.
pub fn environment(root: &Path, engines: &[Engine], missing: &[&str], runs: usize) -> String {
    let mut env = String::new();
    let _ = writeln!(env, "machine:   {}", machine());
    let _ = writeln!(env, "os:        {}", first_line(Command::new("uname").args(["-srm"])));
    let _ = writeln!(
        env,
        "rustc:     {}",
        first_line(Command::new("rustc").arg("-V").current_dir(root))
    );
    let _ = writeln!(
        env,
        "commit:    {}",
        first_line(Command::new("git").args(["rev-parse", "HEAD"]).current_dir(root))
    );
    let _ = writeln!(env, "runs:      {runs} timed processes per program and document");
    let mut programs: Vec<_> = engines.iter().map(|e| &e.program).collect();
    programs.sort();
    programs.dedup();
    for program in programs {
        let _ = writeln!(env, "program:   {}", engines::version(program));
    }
    for engine in engines {
        let _ = writeln!(env, "command:   {:<22} {}", engine.label, engine.command_line());
    }
    for name in missing {
        let _ = writeln!(env, "skipped:   {name} (not on PATH)");
    }
    env
}

fn machine() -> String {
    let cpu = first_line(Command::new("sysctl").args(["-n", "machdep.cpu.brand_string"]));
    let cores = first_line(Command::new("sysctl").args(["-n", "hw.ncpu"]));
    let memory = first_line(Command::new("sysctl").args(["-n", "hw.memsize"]));
    let gib = memory
        .parse::<u64>()
        .map(|b| format!("{} GiB", b >> 30))
        .unwrap_or(memory);
    format!("{cpu}, {cores} cores, {gib}")
}

fn first_line(command: &mut Command) -> String {
    let out = command.output().map(|o| String::from_utf8_lossy(&o.stdout).to_string());
    out.ok()
        .and_then(|t| t.lines().next().map(str::to_string))
        .unwrap_or_else(|| "unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn millis(values: &[u64]) -> Vec<Duration> {
        values.iter().map(|&v| Duration::from_millis(v)).collect()
    }

    #[test]
    fn median_and_p90_of_21_samples() {
        let samples = millis(&(1..=21).rev().collect::<Vec<_>>());
        assert_eq!(median(&samples), Duration::from_millis(11));
        // nearest rank: ceil(0.9 × 21) = 19th smallest
        assert_eq!(p90(&samples), Duration::from_millis(19));
    }

    #[test]
    fn median_of_an_even_count_is_the_mean_of_the_middle_pair() {
        assert_eq!(median(&millis(&[4, 1, 3, 2])), Duration::from_micros(2500));
    }

    #[test]
    fn bytes_are_grouped_by_thousands() {
        assert_eq!(bytes(0), "0");
        assert_eq!(bytes(3_304), "3,304");
        assert_eq!(bytes(10_485_800), "10,485,800");
    }
}
