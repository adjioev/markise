//! The links between the notes of a vault (backlinks, issue #288): which notes link to which.
//!
//! The scanner reads each note once in the background ([`read_note`], the same pass that reads
//! its tags) and keeps its outgoing links as written ([`OutLink`]). A [`BacklinkIndex`] is the
//! reverse map a [`super::VaultIndex`] snapshot carries for the UI: for every note, the links
//! that resolve to it, with the linking note, where the link starts and one line of context.
//! Links resolve exactly as when they are followed ([`super::VaultIndex::resolve_wikilink`],
//! [`super::VaultIndex::resolve_markdown`]), so the index is rebuilt whenever the file list or
//! a note's links change; it is built on the scanner thread, never on the UI thread.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use markise_md::note_links::{LinkDest, document_links};

use super::tags::MAX_NOTE_BYTES;
use super::{VaultIndex, split_markdown_dest};

/// One outgoing link of a note, as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutLink {
    pub dest: LinkDest,
    /// Byte offset of the link in the note's text when it was read.
    pub offset: usize,
    /// The line the link is on (shared with the backlinks built from it).
    pub context: Arc<str>,
    /// The link as written from `offset` (first line, bounded): finds it again in a changed
    /// text.
    pub literal: Arc<str>,
}

/// What the scanner keeps of one note: its tags and its outgoing links.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteFacts {
    pub tags: Arc<[String]>,
    pub links: Arc<[OutLink]>,
}

/// How notes are read for the index: the parts of the Markdown dialect that change which
/// links a note has follow the user's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadOptions {
    /// `[[wikilinks]]` are links (Preferences → Markdown → Wikilinks); off, they are text.
    pub wikilinks: bool,
}

impl Default for ReadOptions {
    fn default() -> Self {
        ReadOptions { wikilinks: true }
    }
}

impl ReadOptions {
    fn parse_options(self) -> markise_md::ParseOptions {
        markise_md::ParseOptions {
            wikilinks: self.wikilinks,
            ..Default::default()
        }
    }
}

/// Reads the tags and links of the note at `path` with one parse (file I/O: worker threads
/// only). Not a regular file, unreadable or larger than [`MAX_NOTE_BYTES`]: nothing.
pub fn read_note(path: &Path, opts: ReadOptions) -> NoteFacts {
    let Ok(m) = std::fs::metadata(path) else {
        return NoteFacts::default();
    };
    if !m.is_file() || m.len() > MAX_NOTE_BYTES {
        return NoteFacts::default();
    }
    let Ok(bytes) = std::fs::read(path) else {
        return NoteFacts::default();
    };
    note_facts(&String::from_utf8_lossy(&bytes), opts)
}

/// The tags and links of a note's text (default Markdown options but for `opts`).
pub fn note_facts(text: &str, opts: ReadOptions) -> NoteFacts {
    let body = text.trim_start_matches('\u{FEFF}');
    // nothing to find: no `#`, no `[` and no front matter
    if !text.contains(['#', '[']) && !body.starts_with("---") {
        return NoteFacts::default();
    }
    let doc = markise_md::Document::parse(text, opts.parse_options());
    NoteFacts {
        tags: markise_md::tags::document_tags(&doc).into(),
        links: local_links(&doc).into(),
    }
}

/// The links of `doc` that may name a vault file (web links and `#fragment` links left out).
fn local_links(doc: &markise_md::Document) -> Vec<OutLink> {
    document_links(doc)
        .into_iter()
        .filter(|l| match &l.dest {
            LinkDest::Wiki(_) => true,
            LinkDest::Path(p) => split_markdown_dest(p).is_some(),
        })
        .map(|l| OutLink {
            dest: l.dest,
            offset: l.offset,
            context: l.context.into(),
            literal: l.literal.into(),
        })
        .collect()
}

/// A link to a note from another note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backlink {
    /// Vault path of the linking note.
    pub source: Arc<str>,
    /// Byte offset of the link in the linking note's text when it was read.
    pub offset: usize,
    /// The line the link is on.
    pub context: Arc<str>,
    /// The link as written from `offset` (first line, bounded).
    pub literal: Arc<str>,
}

/// Every link between the notes of a snapshot, by the note linked to.
#[derive(Clone, Debug, Default)]
pub struct BacklinkIndex {
    /// Vault path of a note → the links to it, by linking note (path order), then offset.
    by_target: HashMap<String, Arc<[Backlink]>>,
    /// Vault path of a linking note → the notes it links to, each once (what an update of
    /// that note revisits).
    by_source: HashMap<String, Arc<[String]>>,
    /// Every note has been read (`false` while the first reading is still running).
    complete: bool,
    links: usize,
}

/// The resolved links of one note: (vault path linked to, the backlink), in text order.
type Resolved<'a> = Vec<(&'a str, Backlink)>;

impl BacklinkIndex {
    /// The reverse map of `notes` (vault path → its outgoing links) resolved against `files`.
    /// A link from a note to itself is no backlink.
    pub fn build(files: &VaultIndex, notes: &BTreeMap<String, Arc<[OutLink]>>, complete: bool) -> BacklinkIndex {
        let mut resolver = Resolver::new(files);
        let mut by_target: HashMap<&str, Vec<Backlink>> = HashMap::new();
        let mut by_source = HashMap::new();
        let mut links = 0;
        for (source, out) in notes {
            let resolved = resolver.note(source, out);
            links += resolved.len();
            by_source.insert(source.clone(), distinct_targets(&resolved));
            for (target, b) in resolved {
                by_target.entry(target).or_default().push(b);
            }
        }
        BacklinkIndex {
            by_target: by_target.into_iter().map(|(t, v)| (t.to_string(), v.into())).collect(),
            by_source,
            complete,
            links,
        }
    }

    /// This index with the links of the notes in `changed` replaced (vault path → its links
    /// now; an empty list for a note that went away), resolved against `files`, which must
    /// list the same files as the index was built for. Costs the changed notes' links and the
    /// lists of the notes they link to (before and after), each list rebuilt once.
    pub fn update(&self, files: &VaultIndex, changed: &BTreeMap<String, Arc<[OutLink]>>, complete: bool) -> Self {
        let mut next = self.clone();
        next.complete = complete;
        let mut resolver = Resolver::new(files);
        // the new links per target, in linking-note order (`changed` is sorted)
        let mut added: BTreeMap<&str, Vec<Backlink>> = BTreeMap::new();
        let mut touched: HashSet<String> = HashSet::new();
        for (source, out) in changed {
            if let Some(old) = next.by_source.remove(source) {
                touched.extend(old.iter().cloned());
            }
            let resolved = resolver.note(source, out);
            if resolved.is_empty() {
                continue;
            }
            next.by_source.insert(source.clone(), distinct_targets(&resolved));
            for (t, b) in resolved {
                added.entry(t).or_default().push(b);
            }
        }
        touched.extend(added.keys().map(|t| t.to_string()));
        for t in touched {
            let new = added.remove(t.as_str()).unwrap_or_default();
            next.replace_links(t, changed, new);
        }
        next
    }

    /// Rebuilds the list of target `t`: its links from the notes in `changed` dropped, `new`
    /// (sorted by linking note) merged in.
    fn replace_links(&mut self, t: String, changed: &BTreeMap<String, Arc<[OutLink]>>, new: Vec<Backlink>) {
        let old = self.by_target.get(&t).map_or(&[][..], |l| &l[..]);
        let kept = old.iter().filter(|b| !changed.contains_key(&*b.source));
        let removed = old.len() - kept.clone().count();
        self.links = self.links + new.len() - removed;
        let merged = merge_by_source(kept.cloned(), new);
        if merged.is_empty() {
            self.by_target.remove(&t);
        } else {
            self.by_target.insert(t, merged.into());
        }
    }

    /// The links to the note at vault path `rel`, by linking note in path order, then by
    /// position in it.
    pub fn of(&self, rel: &str) -> &[Backlink] {
        self.by_target.get(rel).map_or(&[], |l| l)
    }

    /// Every note has been read for links.
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// Number of resolved links between different notes.
    pub fn len(&self) -> usize {
        self.links
    }

    pub fn is_empty(&self) -> bool {
        self.links == 0
    }
}

/// `a` and `b` (each sorted by linking note, no note in both) as one list sorted by linking
/// note; each note's links keep their order.
fn merge_by_source(a: impl Iterator<Item = Backlink>, b: Vec<Backlink>) -> Vec<Backlink> {
    let mut out = Vec::with_capacity(b.len());
    let mut b = b.into_iter().peekable();
    for x in a {
        while let Some(y) = b.next_if(|y| y.source < x.source) {
            out.push(y);
        }
        out.push(x);
    }
    out.extend(b);
    out
}

/// The notes `resolved` links to, each once.
fn distinct_targets(resolved: &Resolved<'_>) -> Arc<[String]> {
    let mut t: Vec<&str> = resolved.iter().map(|(t, _)| *t).collect();
    t.sort_unstable();
    t.dedup();
    t.into_iter().map(str::to_string).collect()
}

/// Resolves links as they are followed, remembering the answer per linking folder and
/// destination: it depends on nothing else, and the notes of a folder often link alike.
/// `'a`: the file list; `'n`: the notes' links.
struct Resolver<'a, 'n> {
    files: &'a VaultIndex,
    memo: HashMap<&'n str, HashMap<&'n LinkDest, Option<&'a str>>>,
}

impl<'a, 'n> Resolver<'a, 'n> {
    fn new(files: &'a VaultIndex) -> Self {
        Resolver {
            files,
            memo: HashMap::new(),
        }
    }

    /// The links of note `source` that name another vault file.
    fn note(&mut self, source: &'n str, out: &'n [OutLink]) -> Resolved<'a> {
        let src: Arc<str> = source.into();
        let mut resolved = Vec::new();
        for l in out {
            let Some(target) = self.target(&l.dest, source) else {
                continue;
            };
            if target != source {
                let b = Backlink {
                    source: src.clone(),
                    offset: l.offset,
                    context: l.context.clone(),
                    literal: l.literal.clone(),
                };
                resolved.push((target, b));
            }
        }
        resolved
    }

    fn target(&mut self, dest: &'n LinkDest, from: &'n str) -> Option<&'a str> {
        let folder = from.rsplit_once('/').map_or("", |(d, _)| d);
        let files = self.files;
        *self
            .memo
            .entry(folder)
            .or_default()
            .entry(dest)
            .or_insert_with(|| resolve(files, dest, from))
    }
}

/// The vault path a link in the note at `from` names, if it names a vault file.
pub fn resolve<'a>(files: &'a VaultIndex, dest: &LinkDest, from: &str) -> Option<&'a str> {
    match dest {
        LinkDest::Wiki(t) => files.resolve_wikilink(t, Some(from)).map(|f| f.rel.as_str()),
        LinkDest::Path(p) => {
            let rel = files.resolve_markdown(p, Some(from))?.rel;
            files.file(&rel).map(|f| f.rel.as_str())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn notes(list: &[(&str, &str)]) -> BTreeMap<String, Arc<[OutLink]>> {
        list.iter()
            .map(|(rel, text)| (rel.to_string(), note_facts(text, ReadOptions::default()).links))
            .collect()
    }

    fn sources(ix: &BacklinkIndex, rel: &str) -> Vec<String> {
        ix.of(rel).iter().map(|b| b.source.to_string()).collect()
    }

    #[test]
    fn links_resolve_into_backlinks() {
        let rels = ["Home.md", "Sub/Plan.md", "Sub/Notes one.md", "Other/Plan.md", "pic.png"];
        let files = VaultIndex::from_rels(PathBuf::from("/v"), rels.iter().map(|s| s.to_string()), 1);
        let n = notes(&[
            (
                "Home.md",
                "See [[Plan]] and [one](Sub/Notes%20one.md).\n\n![[pic.png]] [web](https://x.y/Plan.md)\n",
            ),
            (
                "Sub/Notes one.md",
                "Back [[Home]], self [[Notes one]], [[#Top]].\n\nAnd [[Plan#Goals]].\n",
            ),
            ("Other/Plan.md", "Up: [home](../Home.md) and [[Missing]].\n"),
        ]);
        let ix = BacklinkIndex::build(&files, &n, true);
        assert_eq!(sources(&ix, "Home.md"), ["Other/Plan.md", "Sub/Notes one.md"]);
        assert_eq!(sources(&ix, "Sub/Notes one.md"), ["Home.md"]);
        // the tie-break of the resolver: `[[Plan]]` from the root takes the first by path,
        // from `Sub/` the note in the same folder
        assert_eq!(sources(&ix, "Other/Plan.md"), ["Home.md"]);
        assert_eq!(sources(&ix, "Sub/Plan.md"), ["Sub/Notes one.md"]);
        assert_eq!(sources(&ix, "pic.png"), ["Home.md"]);
        let b = &ix.of("Home.md")[1];
        assert_eq!(&*b.context, "Back [[Home]], self [[Notes one]], [[#Top]].");
        assert_eq!(b.offset, "Back ".len());
        assert_eq!(ix.len(), 6);
        assert!(ix.is_complete());
    }

    /// An update for some notes gives the same index as building it from scratch.
    #[test]
    fn updates_match_a_full_build() {
        let rels = ["A.md", "B.md", "C.md", "D.md"];
        let files = VaultIndex::from_rels(PathBuf::from("/v"), rels.iter().map(|s| s.to_string()), 1);
        let before = notes(&[
            ("A.md", "[[B]] [[C]]\n\nagain [[B]]\n"),
            ("C.md", "[[B]] and [[A]]\n"),
            ("D.md", "[[B]]\n"),
        ]);
        let after = notes(&[("A.md", "[[C]] only\n"), ("B.md", "[[D]] [[A]]\n"), ("D.md", "[[B]]\n")]);
        let changed = notes(&[("A.md", "[[C]] only\n"), ("B.md", "[[D]] [[A]]\n"), ("C.md", "")]);
        let updated = BacklinkIndex::build(&files, &before, false).update(&files, &changed, true);
        let built = BacklinkIndex::build(&files, &after, true);
        for rel in rels {
            assert_eq!(updated.of(rel), built.of(rel), "{rel}");
        }
        assert_eq!(updated.len(), built.len());
        assert!(updated.is_complete());
    }

    /// Review of #292, round 2 (P2): tags and links of one note share the reference budget's
    /// bound: a long definition used by thousands of references is copied a bounded number
    /// of times for both.
    #[test]
    fn hostile_references_are_bounded_for_tags_and_links() {
        let long = "x".repeat(64 << 10);
        let text = format!("{}#t\n\n[a]: {long}\n", "[ #in][a] ".repeat(5000));
        let f = note_facts(&text, ReadOptions::default());
        assert_eq!(&*f.tags, ["in", "t"]);
        assert!(f.links.is_empty(), "destinations that long are no notes");
    }

    #[test]
    fn facts_read_tags_and_links_in_one_pass() {
        let f = note_facts(
            "---\ntags: [a]\n---\n#b see [[X]] and [y](https://y.z)\n",
            ReadOptions::default(),
        );
        assert_eq!(&*f.tags, ["a", "b"]);
        assert_eq!(f.links.len(), 1);
        assert_eq!(f.links[0].dest, LinkDest::Wiki("X".into()));
        assert_eq!(note_facts("plain text", ReadOptions::default()), NoteFacts::default());
    }
}
