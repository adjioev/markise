//! The programs under test, how to find them and how to run one conversion in a fresh process.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Which results table an engine belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// CommonMark settings: outputs are compared byte for byte with `cmark --unsafe`.
    CommonMark,
    /// Each program's own extensions on: dialects differ, so outputs are not compared.
    Extensions,
}

/// One program with fixed arguments; the input file is appended as the last argument.
pub struct Engine {
    pub id: &'static str,
    pub label: &'static str,
    pub mode: Mode,
    pub program: PathBuf,
    pub args: &'static [&'static str],
}

impl Engine {
    pub fn command_line(&self) -> String {
        let name = self.program.file_name().unwrap_or_default().to_string_lossy();
        let mut line = name.to_string();
        for arg in self.args {
            line.push(' ');
            line.push_str(arg);
        }
        line + " FILE"
    }

    fn command(&self, input: &Path) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(self.args)
            .arg(input)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        command
    }
}

/// `(id, label, mode, program name, arguments)`; the first entry is the reference.
type Spec = (&'static str, &'static str, Mode, &'static str, &'static [&'static str]);

const MARKISE_COMPARABLE: &[&str] = &["html", "--trusted", "--no-highlight", "--no-diagrams"];
const GFM_EXTENSIONS: &[&str] = &[
    "--unsafe",
    "-e",
    "table",
    "-e",
    "strikethrough",
    "-e",
    "autolink",
    "-e",
    "tasklist",
    "-e",
    "footnotes",
];

const SPECS: [Spec; 9] = [
    ("cmark", "cmark", Mode::CommonMark, "cmark", &["--unsafe"]),
    (
        "markise",
        "Markise",
        Mode::CommonMark,
        "markise-cli",
        MARKISE_COMPARABLE,
    ),
    ("cmark-gfm", "cmark-gfm", Mode::CommonMark, "cmark-gfm", &["--unsafe"]),
    ("md4c", "MD4C", Mode::CommonMark, "md2html", &[]),
    ("pulldown", "pulldown-cmark", Mode::CommonMark, "pulldown-cmark", &[]),
    (
        "markise-ext",
        "Markise (defaults)",
        Mode::Extensions,
        "markise-cli",
        &["html"],
    ),
    (
        "cmark-gfm-ext",
        "cmark-gfm (GFM)",
        Mode::Extensions,
        "cmark-gfm",
        GFM_EXTENSIONS,
    ),
    (
        "md4c-ext",
        "MD4C (--github)",
        Mode::Extensions,
        "md2html",
        &["--github"],
    ),
    (
        "pulldown-ext",
        "pulldown-cmark (-TSLF)",
        Mode::Extensions,
        "pulldown-cmark",
        &["-T", "-S", "-L", "-F"],
    ),
];

/// Every engine whose program is found; `markise` is the `markise-cli` binary to test.
/// Missing programs are returned by name so the report can say what was skipped.
pub fn discover(markise: &Path) -> (Vec<Engine>, Vec<&'static str>) {
    let mut found = Vec::new();
    let mut missing = Vec::new();
    for (id, label, mode, name, args) in SPECS {
        let program = if name == "markise-cli" {
            Some(markise.to_path_buf())
        } else {
            on_path(name)
        };
        match program {
            Some(program) => found.push(Engine {
                id,
                label,
                mode,
                program,
                args,
            }),
            None if !missing.contains(&name) => missing.push(name),
            None => {}
        }
    }
    (found, missing)
}

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// First line of `program --version`, else the version `cargo install` recorded for it.
pub fn version(program: &Path) -> String {
    let name = program.file_name().unwrap_or_default().to_string_lossy().to_string();
    if let Some(line) = first_line_of(Command::new(program).arg("--version")) {
        // md2html prints only the number
        return if line.contains(&name) {
            line
        } else {
            format!("{name} {line}")
        };
    }
    let listed = first_line_matching(Command::new("cargo").args(["install", "--list"]), &format!("{name} v"));
    listed
        .map(|l| l.trim_end_matches(':').to_string())
        .unwrap_or_else(|| format!("{name} (version unknown)"))
}

fn first_line_of(command: &mut Command) -> Option<String> {
    let out = command.stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).lines().next().map(str::to_string)
}

fn first_line_matching(command: &mut Command, prefix: &str) -> Option<String> {
    let out = command.stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    text.lines().find(|l| l.starts_with(prefix)).map(str::to_string)
}

/// Converts `input` once and returns the HTML (the untimed output check).
pub fn convert(engine: &Engine, input: &Path, output: &Path, limit: Duration) -> Result<Vec<u8>, String> {
    let file = std::fs::File::create(output).map_err(|e| format!("{}: {e}", output.display()))?;
    run_with_deadline(engine.command(input).stdout(file), limit)?;
    std::fs::read(output).map_err(|e| format!("{}: {e}", output.display()))
}

/// Wall time of one conversion in a fresh process, startup included, output discarded.
pub fn time_once(engine: &Engine, input: &Path, limit: Duration) -> Result<Duration, String> {
    run_with_deadline(engine.command(input).stdout(Stdio::null()), limit)
}

/// Spawns `command`, waits for it and kills it after `limit`. The watchdog thread is started
/// before the clock, so the measured span is spawn + run + exit only.
fn run_with_deadline(command: &mut Command, limit: Duration) -> Result<Duration, String> {
    let (pid_tx, pid_rx) = mpsc::channel::<u32>();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        let Ok(pid) = pid_rx.recv() else { return };
        if done_rx.recv_timeout(limit) == Err(mpsc::RecvTimeoutError::Timeout) {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
    });
    let start = Instant::now();
    let spawned = command.spawn();
    let status = spawned.and_then(|mut child| {
        let _ = pid_tx.send(child.id());
        child.wait()
    });
    let elapsed = start.elapsed();
    let _ = done_tx.send(());
    drop(pid_tx);
    let _ = watchdog.join();
    let status = status.map_err(|e| format!("{command:?}: {e}"))?;
    if status.success() {
        Ok(elapsed)
    } else {
        Err(format!("{command:?} failed ({status}) after {elapsed:?}"))
    }
}
