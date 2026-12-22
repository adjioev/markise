//! End-to-end tests of the `markise-cli` binary.
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_markise-cli"))
}

fn corpus(name: &str) -> String {
    format!(
        "{}/../../crates/markise-md/tests/corpus/{name}",
        env!("CARGO_MANIFEST_DIR")
    )
}

#[test]
fn roundtrip_ok_for_corpus() {
    for f in ["crlf.md", "mixed-eol.md", "edge.md", "no-newline.md", "frontmatter.md"] {
        let out = bin().args(["roundtrip", &corpus(f)]).output().unwrap();
        assert!(out.status.success(), "{f}: {}", String::from_utf8_lossy(&out.stdout));
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("OK "));
    }
}

#[test]
fn html_export_has_contract_skeleton() {
    let out = bin().args(["html", &corpus("tables.md")]).output().unwrap();
    assert!(out.status.success());
    let html = String::from_utf8(out.stdout).unwrap();
    assert!(html.contains("<body class='typora-export'>"));
    assert!(html.contains("<div id='write'"));
    assert!(html.contains("<figure class='table-figure'>"));
    assert!(html.contains("<title>tables</title>"));
}

#[test]
fn usage_errors_exit_2() {
    let out = bin().arg("bogus").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = bin().args(["roundtrip", "/nonexistent/file.md"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn theme_import_prints_summary_and_json_report() {
    let dir = std::env::temp_dir().join(format!("markise-cli-theme-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let css = dir.join("night-owl.css");
    std::fs::write(
        &css,
        "body { background: #101418; color: #d0d4d8 }\n#write h1 { color: #ffcc66 }\np { frobnicate: 1 }\n",
    )
    .unwrap();
    let out = bin().args(["theme-import", css.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("theme: \"Night Owl\" (dark)"), "{text}");
    assert!(text.contains("page #101418"), "{text}");
    assert!(text.contains("frobnicate  [night-owl.css:3]"), "{text}");

    let out = bin()
        .args(["theme-import", css.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["theme"]["dark"], true);
    assert_eq!(v["theme"]["headings"][0]["color"], "#ffcc66");
    assert_eq!(v["report"]["unsupported_properties"][0]["name"], "frobnicate");
    let _ = std::fs::remove_dir_all(&dir);

    let out = bin().args(["theme-import", "/nonexistent/x.css"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

/// Issue #29: an HTML export estimated above 200 MB prints a warning and is still written;
/// with `--max-size` below the estimate it is refused and nothing is written.
#[test]
#[ignore = "heavy: writes a 220 MB HTML export; cargo xtask heavy"]
fn heavy_suite_html_size_warning_and_max_size() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // 1500 headings (~110 KB of TOC each) and 2000 [TOC] blocks: ~220 MB
    let mut md = String::new();
    for i in 0..2000 {
        md.push_str("[TOC]\n\n");
        if i < 1500 {
            md.push_str(&format!("## A rather long heading number {i} for the size test\n\n"));
        }
    }
    let src = dir.join("tocs.md");
    std::fs::write(&src, &md).unwrap();
    let src = src.to_str().unwrap();

    // refused: exit 1, message on stderr, no file
    let out_path = dir.join("refused.html");
    let out = bin()
        .args(["html", src, "-o", out_path.to_str().unwrap(), "--max-size", "1M"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("refusing") && err.contains("2000 tables of contents"),
        "{err}"
    );
    assert!(!out_path.exists());

    // warning only: written in full
    let out_path = dir.join("big.html");
    let out = bin()
        .args(["html", src, "-o", out_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("warning") && err.contains("2000 tables of contents"),
        "{err}"
    );
    assert!(std::fs::metadata(&out_path).unwrap().len() > 200_000_000);

    // a bad size is a usage error; a normal document prints nothing
    let out = bin().args(["html", src, "--max-size", "lots"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let small = dir.join("small.md");
    std::fs::write(&small, "[TOC]\n\n# A\n").unwrap();
    let out = bin()
        .args(["html", small.to_str().unwrap(), "--max-size", "500M"])
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty());
}

/// Codex round 2 on #93: the size check is exact, so content that grows a lot in HTML is
/// refused too (a source-length estimate let these through with `--max-size 20K`).
#[test]
fn max_size_counts_expanding_content() {
    let tmp = tempfile::tempdir().unwrap();
    let cases = [
        ("amps.md", "&".repeat(10_000) + "\n"),
        (
            "code.md",
            format!("```rust\n{}```\n", "let a = b + c * d;\n".repeat(200)),
        ),
        (
            "mermaid.md",
            format!(
                "```mermaid\nflowchart TD\n{}```\n",
                (0..40).map(|i| format!("  N{i} --> N{}\n", i + 1)).collect::<String>()
            ),
        ),
    ];
    for (name, md) in cases {
        let src = tmp.path().join(name);
        std::fs::write(&src, &md).unwrap();
        let out_path = tmp.path().join(format!("{name}.html"));
        let out = bin()
            .args([
                "html",
                src.to_str().unwrap(),
                "-o",
                out_path.to_str().unwrap(),
                "--max-size",
                "20K",
            ])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(1),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out_path.exists(), "{name}");
        // and without the limit it is written, larger than 20 KB
        let out = bin()
            .args(["html", src.to_str().unwrap(), "-o", out_path.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(std::fs::metadata(&out_path).unwrap().len() > 20_000, "{name}");
    }
}

/// Fast CLI size-limit regression: expansion, refusal, usage errors and ordinary success.
/// The warning threshold itself is exercised by the retained 220 MB heavy test.
#[test]
fn html_max_size_and_usage_on_small_input() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("small.md");
    let dst = tmp.path().join("refused.html");
    std::fs::write(&src, "[TOC]\n\n# A\n").unwrap();
    let out = bin()
        .args([
            "html",
            src.to_str().unwrap(),
            "-o",
            dst.to_str().unwrap(),
            "--max-size",
            "1",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("refusing"));
    assert!(!dst.exists());
    let out = bin()
        .args(["html", src.to_str().unwrap(), "--max-size", "lots"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = bin()
        .args(["html", src.to_str().unwrap(), "--max-size", "500M"])
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty());
}

/// `html` with `md` in a temporary file and the given flags: (exit code, stdout, stderr).
fn html_of(md: &str, flags: &[&str]) -> (Option<i32>, String, String) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("doc.md");
    std::fs::write(&src, md).unwrap();
    let out = bin().arg("html").args(flags).arg(&src).output().unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (out.status.code(), text(out.stdout), text(out.stderr))
}

const DIALECT_SAMPLE: &str =
    "# Title\n\n| a |\n|---|\n\n~~s~~ $m$ <b>raw</b> [x](javascript:y)\n\n```rust\nfn f() {}\n```\n";

/// `--commonmark`: a fragment as the CommonMark reference renderer writes it, every extension
/// off, raw HTML and dangerous URLs removed unless `--trusted`.
#[test]
fn html_commonmark_fragment() {
    let (code, safe, _) = html_of(DIALECT_SAMPLE, &["--commonmark"]);
    assert_eq!(code, Some(0));
    let code_block = "<pre><code class=\"language-rust\">fn f() {}\n</code></pre>\n";
    let want = format!(
        "<h1>Title</h1>\n<p>| a |\n|---|</p>\n<p>~~s~~ $m$ <!-- raw HTML omitted -->raw\
         <!-- raw HTML omitted --> <a href=\"\">x</a></p>\n{code_block}"
    );
    assert_eq!(safe, want);
    let (_, trusted, _) = html_of(DIALECT_SAMPLE, &["--trusted", "--commonmark"]);
    assert!(
        trusted.contains("<b>raw</b> <a href=\"javascript:y\">x</a>"),
        "{trusted}"
    );
}

#[test]
fn html_gfm_fragment() {
    let (code, out, _) = html_of(DIALECT_SAMPLE, &["--gfm"]);
    assert_eq!(code, Some(0));
    assert!(
        out.starts_with("<h1>Title</h1>\n<table>\n<thead>\n<tr>\n<th>a</th>\n"),
        "{out}"
    );
    assert!(out.contains("<p><del>s</del> $m$ "), "{out}");
}

/// `--fragment`: the page's content in Markise's dialect, without the page around it.
#[test]
fn html_fragment_has_no_page() {
    let (code, out, _) = html_of(DIALECT_SAMPLE, &["--fragment", "--no-highlight"]);
    assert_eq!(code, Some(0));
    assert!(
        out.starts_with("<h1 id='title'>Title</h1>\n<figure class='table-figure'>"),
        "{out}"
    );
    assert!(!out.contains("<html") && !out.contains("<style"), "{out}");
}

#[test]
fn html_mode_flag_conflicts_exit_2() {
    for flags in [
        &["--commonmark", "--gfm"][..],
        &["--fragment", "--commonmark"],
        &["--commonmark", "--no-highlight"],
        &["--gfm", "--no-diagrams"],
    ] {
        let (code, stdout, stderr) = html_of("x\n", flags);
        assert_eq!(code, Some(2), "{flags:?}");
        assert!(
            stdout.is_empty() && stderr.starts_with("markise-cli: "),
            "{flags:?}: {stderr}"
        );
    }
}

/// `--max-size` and its refusal apply in every mode (exit 1, nothing written).
#[test]
fn html_max_size_in_every_mode() {
    for mode in ["--fragment", "--commonmark", "--gfm"] {
        let (code, stdout, stderr) = html_of(DIALECT_SAMPLE, &[mode, "--max-size", "10"]);
        assert_eq!(code, Some(1), "{mode}: {stderr}");
        assert!(stdout.is_empty() && stderr.contains("refusing"), "{mode}: {stderr}");
        let (code, stdout, stderr) = html_of(DIALECT_SAMPLE, &[mode, "--max-size", "1M"]);
        assert_eq!(code, Some(0), "{mode}: {stderr}");
        assert!(!stdout.is_empty() && stderr.is_empty(), "{mode}: {stderr}");
    }
}

mod blocks;
