//! The benchmark corpus: public documents pinned to a commit and a SHA-256, downloaded at run
//! time (never committed), plus deterministic documents from `markise-corpus`.

use std::path::{Path, PathBuf};
use std::process::Command;

use markise_corpus::{Profile, generate_profile};
use markise_package::Sha256Hex;

/// A public document fetched from `raw.githubusercontent.com` at a fixed commit.
pub struct Source {
    pub name: &'static str,
    pub label: &'static str,
    pub repo: &'static str,
    pub commit: &'static str,
    pub path: &'static str,
    pub license: &'static str,
    pub sha256: &'static str,
}

impl Source {
    pub fn url(&self) -> String {
        format!(
            "https://raw.githubusercontent.com/{}/{}/{}",
            self.repo, self.commit, self.path
        )
    }
}

pub const SOURCES: [Source; 8] = [
    Source {
        name: "commonmark-spec",
        label: "CommonMark spec 0.31.2",
        repo: "commonmark/commonmark-spec",
        commit: "8a5f7646e9f67c3004f023d262b3e6b596afc2ed",
        path: "spec.txt",
        license: "CC-BY-SA-4.0",
        sha256: "695b4b2137292a32ab2bf1f009fc0ff2097687c7a8ce0b1b2ffebbd87caaccad",
    },
    Source {
        name: "rust-readme",
        label: "Rust README",
        repo: "rust-lang/rust",
        commit: "f0f849d96ff7c1ea57eca1de63a966e8f832baf5",
        path: "README.md",
        license: "MIT OR Apache-2.0",
        sha256: "b3f6ef2fef88b98cb9ec013a5c86213095e53e40eb228679574e4d06517f33c8",
    },
    Source {
        name: "rust-releases",
        label: "Rust RELEASES",
        repo: "rust-lang/rust",
        commit: "ad95e5731410dd1e34768f67ef584d79d4c01010",
        path: "RELEASES.md",
        license: "MIT OR Apache-2.0",
        sha256: "3745a94815a599cb0542c4e56eca2bf8e918d2f06f9c17cb85f22b1abe57c4ed",
    },
    Source {
        name: "rust-book-strings",
        label: "Rust book, ch. 8.2",
        repo: "rust-lang/book",
        commit: "2581c23b669eff30c26e036a13475ec5cf70c1b8",
        path: "src/ch08-02-strings.md",
        license: "MIT OR Apache-2.0",
        sha256: "c69284d04088681b53c2fd05bc87219f122414aa639d9ea68f8e2d35c7b4b2c4",
    },
    Source {
        name: "node-readme",
        label: "Node.js README",
        repo: "nodejs/node",
        commit: "6be178e8d960bfc556d6737b005f1ce6ed0448ee",
        path: "README.md",
        license: "MIT",
        sha256: "94c79c8de817413eeee002d32f54742452869addf073373390966f57f2a1e751",
    },
    Source {
        name: "pandas-readme",
        label: "pandas README",
        repo: "pandas-dev/pandas",
        commit: "e90795ff0e9a648ffd1eb23385cea9749b0ea19d",
        path: "README.md",
        license: "BSD-3-Clause",
        sha256: "81548eb878d2f30fd44f4670a9253149a5939163d61a51b8118ec20dde7af0f0",
    },
    Source {
        name: "react-changelog",
        label: "React CHANGELOG",
        repo: "facebook/react",
        commit: "e8738f0c628b4c321c5ce8077390ba48a8208341",
        path: "CHANGELOG.md",
        license: "MIT",
        sha256: "c621d72d57d51d053053089c5e3ed4d6f3ed9a5773506110cefb9da0eda685ea",
    },
    Source {
        name: "awesome-readme",
        label: "Awesome list README",
        repo: "sindresorhus/awesome",
        commit: "bc98e517ddca672f55f9857d714fc3ea3c3540b2",
        path: "readme.md",
        license: "CC0-1.0",
        sha256: "465cd781335e44587d238f666800104b63d4fc8ba2395d6422974dcba421c616",
    },
];

/// Generated with `markise_corpus::generate_profile(bytes, 42, Profile::Mixed, false)`.
pub const SYNTHETIC: [(&str, &str, usize); 3] = [
    ("corpus-128k", "markise-corpus 128 KiB", 128 << 10),
    ("corpus-1m", "markise-corpus 1 MiB", 1 << 20),
    ("corpus-10m", "markise-corpus 10 MiB", 10 << 20),
];

const SEED: u64 = 42;

/// One input file of the benchmark.
pub struct Doc {
    pub name: String,
    pub label: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    /// Where it comes from and under which licence (for the report).
    pub origin: String,
}

/// Downloads (or reuses) every pinned document and writes the generated ones into `dir`.
pub fn prepare(dir: &Path, only: &dyn Fn(&str) -> bool) -> Result<Vec<Doc>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut docs = Vec::new();
    for source in SOURCES.iter().filter(|s| only(s.name)) {
        docs.push(fetch(dir, source)?);
    }
    for (name, label, bytes) in SYNTHETIC.iter().filter(|s| only(s.0)) {
        docs.push(generate(dir, name, label, *bytes)?);
    }
    Ok(docs)
}

fn fetch(dir: &Path, source: &Source) -> Result<Doc, String> {
    let path = dir.join(format!("{}.md", source.name));
    if digest_of(&path).as_deref() != Some(source.sha256) {
        download(&source.url(), &path)?;
    }
    let found = digest_of(&path).unwrap_or_default();
    if found != source.sha256 {
        return Err(format!(
            "{}: SHA-256 {found}, expected {} (from {})",
            path.display(),
            source.sha256,
            source.url()
        ));
    }
    let origin = format!("`{}` at `{}` ({})", source.repo, &source.commit[..12], source.license);
    doc(source.name, source.label, path, found, origin)
}

fn download(url: &str, path: &Path) -> Result<(), String> {
    println!("    fetching {url}");
    let status = Command::new("curl")
        .args(["-fsSL", "--max-time", "120", "-o"])
        .arg(path)
        .arg(url)
        .status()
        .map_err(|e| format!("curl: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("curl {url} failed ({status})"))
    }
}

fn generate(dir: &Path, name: &str, label: &str, bytes: usize) -> Result<Doc, String> {
    let path = dir.join(format!("{name}.md"));
    let text = generate_profile(bytes, SEED, Profile::Mixed, false);
    std::fs::write(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
    let digest = Sha256Hex::of(text.as_bytes()).to_string();
    let origin = format!("`markise-corpus`, Mixed profile, seed {SEED}");
    doc(name, label, path, digest, origin)
}

fn doc(name: &str, label: &str, path: PathBuf, sha256: String, origin: String) -> Result<Doc, String> {
    let bytes = std::fs::metadata(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len();
    Ok(Doc {
        name: name.to_string(),
        label: label.to_string(),
        path,
        bytes,
        sha256,
        origin,
    })
}

fn digest_of(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(Sha256Hex::of(&bytes).to_string())
}
