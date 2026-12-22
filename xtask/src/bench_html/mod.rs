//! `cargo xtask bench-html`: Markise's HTML export against other CommonMark programs.
//!
//! Method (see `benchmarks/html/README.md`): every conversion is a fresh process (startup
//! included). Per document, each program first converts once untimed; its HTML is compared
//! byte for byte with `cmark --unsafe`. Then `--runs` timed passes run every program once per
//! pass, rotating the order each pass. The report gives the median and p90 per document and
//! counts a speed comparison only where both programs wrote cmark's exact bytes.

mod corpus;
mod engines;
mod report;

use std::path::{Path, PathBuf};
use std::time::Duration;

use engines::{Engine, Mode};

pub const USAGE: &str = "\
usage: cargo xtask bench-html [--runs <n>] [--out <dir>] [--only <doc,...>] [--markise <path>]
                              [--max-load <load>] [--fetch-only]

  --runs <n>         timed processes per program and document (default 21)
  --out <dir>        corpus, outputs and results (default target/bench-html)
  --only <doc,...>   only these documents (names as in the report)
  --markise <path>   the markise-cli to test (default: build target/release/markise-cli)
  --max-load <load>  wait while the 1-minute load average is above this (default 8)
  --fetch-only       prepare the corpus and stop

Needs curl and, on PATH, any of: cmark, cmark-gfm, md2html (MD4C), pulldown-cmark.
Programs that are not found are skipped and named in the report.";

/// A conversion that takes longer than this is killed and fails the run.
const PROCESS_LIMIT: Duration = Duration::from_secs(60);
/// How long to wait for the load to drop before measuring anyway (and saying so).
const LOAD_WAIT: Duration = Duration::from_secs(30);
const LOAD_WAIT_ROUNDS: u32 = 20;

struct Args {
    runs: usize,
    out: PathBuf,
    only: Vec<String>,
    markise: Option<PathBuf>,
    max_load: f64,
    fetch_only: bool,
}

/// Output check of one engine on one document.
pub struct Check {
    pub exact: bool,
    pub html_bytes: usize,
    /// Byte offset of the first difference from the reference.
    pub first_difference: Option<usize>,
}

/// One engine's measurements on one document.
pub struct Measured {
    pub check: Check,
    pub samples: Vec<Duration>,
}

/// All measurements of one document, in engine order.
pub struct DocResult {
    pub doc: corpus::Doc,
    pub per_engine: Vec<Measured>,
    pub load_before: f64,
    pub load_after: f64,
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let args = parse_args(root, args)?;
    let only = |name: &str| args.only.is_empty() || args.only.iter().any(|o| o == name);
    println!("==> corpus in {}", args.out.join("corpus").display());
    let docs = corpus::prepare(&args.out.join("corpus"), &only)?;
    if args.fetch_only {
        return Ok(());
    }
    let markise = match &args.markise {
        Some(path) => path.clone(),
        None => build_markise(root)?,
    };
    let (engines, missing) = engines::discover(&markise);
    if engines.first().map(|e| e.id) != Some("cmark") {
        return Err("cmark (the reference) is not on PATH".into());
    }
    let outputs = args.out.join("outputs");
    std::fs::create_dir_all(&outputs).map_err(|e| format!("{}: {e}", outputs.display()))?;
    let mut results = Vec::new();
    for doc in docs {
        results.push(measure_doc(doc, &engines, &outputs, &args)?);
    }
    let env = report::environment(root, &engines, &missing, args.runs);
    report::write(&args.out, &engines, &results, &env)
}

fn parse_args(root: &Path, args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        runs: 21,
        out: root.join("target/bench-html"),
        only: Vec::new(),
        markise: None,
        max_load: 8.0,
        fetch_only: false,
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{arg} needs a value\n\n{USAGE}"))
        };
        match arg.as_str() {
            "--runs" => parsed.runs = value()?.parse().map_err(|_| "--runs: a whole number")?,
            "--out" => parsed.out = PathBuf::from(value()?),
            "--only" => parsed.only = value()?.split(',').map(str::to_string).collect(),
            "--markise" => parsed.markise = Some(PathBuf::from(value()?)),
            "--max-load" => parsed.max_load = value()?.parse().map_err(|_| "--max-load: a number")?,
            "--fetch-only" => parsed.fetch_only = true,
            "-h" | "--help" => return Err(USAGE.to_string()),
            other => return Err(format!("unknown argument `{other}`\n\n{USAGE}")),
        }
    }
    if parsed.runs == 0 {
        return Err("--runs must be at least 1".into());
    }
    Ok(parsed)
}

fn build_markise(root: &Path) -> Result<PathBuf, String> {
    let args = ["build", "--release", "--locked", "-p", "markise-cli"];
    println!("==> cargo {}", args.join(" "));
    let status = crate::cargo()
        .args(args)
        .status()
        .map_err(|e| format!("cargo build: {e}"))?;
    if !status.success() {
        return Err(format!("cargo build failed ({status})"));
    }
    Ok(root.join("target/release/markise-cli"))
}

fn measure_doc(doc: corpus::Doc, engines: &[Engine], outputs: &Path, args: &Args) -> Result<DocResult, String> {
    let load_before = wait_for_low_load(args.max_load);
    println!("==> {} ({} bytes, load {load_before:.2})", doc.name, doc.bytes);
    let checks = check_outputs(&doc, engines, outputs)?;
    let samples = timed_passes(&doc, engines, args.runs)?;
    let per_engine = checks
        .into_iter()
        .zip(samples)
        .map(|(check, samples)| Measured { check, samples })
        .collect();
    let load_after = load_average().unwrap_or(f64::NAN);
    Ok(DocResult {
        doc,
        per_engine,
        load_before,
        load_after,
    })
}

/// Converts once with every engine and compares with the reference (the first engine).
fn check_outputs(doc: &corpus::Doc, engines: &[Engine], outputs: &Path) -> Result<Vec<Check>, String> {
    let mut reference: Option<Vec<u8>> = None;
    let mut checks = Vec::new();
    for engine in engines {
        let output = outputs.join(format!("{}.{}.html", doc.name, engine.id));
        let html = engines::convert(engine, &doc.path, &output, PROCESS_LIMIT)?;
        let reference = reference.get_or_insert_with(|| html.clone());
        checks.push(compare(engine, &html, reference));
    }
    Ok(checks)
}

fn compare(engine: &Engine, html: &[u8], reference: &[u8]) -> Check {
    let common_prefix = || html.iter().zip(reference).take_while(|(a, b)| a == b).count();
    let first_difference = (html != reference).then(common_prefix);
    Check {
        exact: engine.mode == Mode::CommonMark && first_difference.is_none(),
        html_bytes: html.len(),
        first_difference,
    }
}

/// `runs` passes; pass `p` starts with engine `p mod n`, so no program always runs first.
fn timed_passes(doc: &corpus::Doc, engines: &[Engine], runs: usize) -> Result<Vec<Vec<Duration>>, String> {
    let mut samples = vec![Vec::with_capacity(runs); engines.len()];
    for pass in 0..runs {
        for step in 0..engines.len() {
            let index = (pass + step) % engines.len();
            let elapsed = engines::time_once(&engines[index], &doc.path, PROCESS_LIMIT)?;
            samples[index].push(elapsed);
        }
    }
    Ok(samples)
}

/// Waits (bounded) until the 1-minute load average is at most `max`; returns the last reading.
fn wait_for_low_load(max: f64) -> f64 {
    for _ in 0..LOAD_WAIT_ROUNDS {
        let load = load_average().unwrap_or(0.0);
        if load <= max {
            return load;
        }
        println!("    load {load:.2} > {max}: waiting {}s", LOAD_WAIT.as_secs());
        std::thread::sleep(LOAD_WAIT);
    }
    let load = load_average().unwrap_or(f64::NAN);
    println!("    load still {load:.2}: measuring anyway (recorded in the report)");
    load
}

/// The 1-minute load average (`/proc/loadavg` on Linux, `sysctl vm.loadavg` on macOS).
pub fn load_average() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/loadavg").ok().or_else(|| {
        let out = std::process::Command::new("sysctl")
            .args(["-n", "vm.loadavg"])
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).to_string())
    })?;
    text.split_whitespace().find_map(|word| word.parse().ok())
}
