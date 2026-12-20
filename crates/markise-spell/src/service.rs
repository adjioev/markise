//! The spell thread and its caches (ADR 0028 §3).
//!
//! The UI thread looks results up by a key of its own (a hash of a block's text and language,
//! [`Speller::lookup`]) and posts a job on a miss ([`Speller::request`]); it never waits. The
//! thread takes jobs newest first, drops all but the newest [`MAX_JOBS`] of a batch (a fast
//! scroll does not queue the whole document), asks the backend once per word and language,
//! publishes each block's misspelled words and wakes the UI.
//!
//! Words the user added to the dictionary ([`Speller::add_to_dictionary`], kept in a text
//! file, one word per line) or ignored for the session ([`Speller::ignore`]) are taken out of
//! every published result at once and of every later one.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::backend::{Backend, BackendFactory};
use crate::lang::{script_of, system_language};
use crate::words::words;

/// Called (from the spell thread) when results were published.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Results kept before the cache starts over.
const MAX_RESULTS: usize = 4096;
/// Jobs of one batch checked; older ones are dropped (and asked again if still visible).
const MAX_JOBS: usize = 64;
/// Words remembered per language before that cache starts over.
const MAX_WORDS: usize = 100_000;
/// Suggestion lists kept before that cache starts over.
const MAX_SUGGESTION_SETS: usize = 256;
/// Longest time between wakes while a batch is being checked.
const WAKE_EVERY: Duration = Duration::from_millis(30);

/// A misspelled word: its byte range in the block's text and the word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Miss {
    pub range: Range<usize>,
    pub word: String,
}

/// The misspelled words of one block, in text order.
pub type Misses = Arc<[Miss]>;

/// What the spell thread has for a key.
#[derive(Clone, Debug)]
pub enum Lookup {
    Ready(Misses),
    /// Asked for, not answered yet.
    Pending,
    /// Never asked for (or forgotten).
    Unknown,
}

/// A block to check: the text and its prose ranges (sorted byte ranges of `text`).
struct Job {
    key: u64,
    lang: String,
    text: String,
    prose: Vec<Range<usize>>,
}

enum Msg {
    Check(Job),
    Suggest(String, String),
    Add(String),
}

#[derive(Default)]
struct Shared {
    results: HashMap<u64, Misses>,
    pending: HashSet<u64>,
    suggestions: HashMap<(String, String), Vec<String>>,
    asked: HashSet<(String, String)>,
    /// User dictionary and ignored words.
    accepted: HashSet<String>,
}

impl Shared {
    fn accepts(&self, word: &str) -> bool {
        self.accepted.contains(word) || self.accepted.contains(&word.to_lowercase())
    }

    fn publish(&mut self, key: u64, misses: Vec<Miss>) {
        let kept: Vec<Miss> = misses.into_iter().filter(|m| !self.accepts(&m.word)).collect();
        if self.results.len() >= MAX_RESULTS {
            self.results.clear();
        }
        self.results.insert(key, kept.into());
        self.pending.remove(&key);
    }

    /// Takes `word` out of every published result.
    fn accept(&mut self, word: &str) {
        self.accepted.insert(word.to_string());
        let hit = |m: &Miss| m.word == word || m.word.to_lowercase() == word;
        for v in self.results.values_mut() {
            if v.iter().any(hit) {
                *v = v.iter().filter(|m| !hit(m)).cloned().collect();
            }
        }
    }
}

/// A handle on the spell thread (cheap to clone). Dropping the last handle stops the thread.
#[derive(Clone)]
pub struct Speller {
    tx: Option<Sender<Msg>>,
    shared: Arc<Mutex<Shared>>,
}

impl Speller {
    /// Starts the spell thread with the backend `factory` makes (on that thread). `user_dict`:
    /// the user dictionary file (read at start, appended to), `None` keeps it in memory. When
    /// the thread cannot start, nothing is ever flagged.
    pub fn spawn(factory: BackendFactory, wake: Wake, user_dict: Option<PathBuf>) -> Self {
        let (tx, rx) = channel();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let s = shared.clone();
        let started = std::thread::Builder::new()
            .name("markise-spell".into())
            .spawn(move || run(&rx, &s, &factory, &wake, user_dict.as_deref()));
        Speller {
            tx: started.ok().map(|_| tx),
            shared,
        }
    }

    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send(&self, m: Msg) -> bool {
        self.tx.as_ref().is_some_and(|tx| tx.send(m).is_ok())
    }

    /// The result for `key`.
    pub fn lookup(&self, key: u64) -> Lookup {
        let s = self.shared();
        match s.results.get(&key) {
            Some(m) => Lookup::Ready(m.clone()),
            None if s.pending.contains(&key) => Lookup::Pending,
            None => Lookup::Unknown,
        }
    }

    /// Asks for the misspelled words of `text` within `prose` in language `lang` (a tag; empty:
    /// the system language), published under `key`. Nothing happens when `key` is known.
    pub fn request(&self, key: u64, lang: &str, text: String, prose: Vec<Range<usize>>) {
        {
            let mut s = self.shared();
            if s.results.contains_key(&key) || !s.pending.insert(key) {
                return;
            }
        }
        let job = Job {
            key,
            lang: lang.to_string(),
            text,
            prose,
        };
        if !self.send(Msg::Check(job)) {
            self.shared().pending.remove(&key);
        }
    }

    /// Corrections for `word` in `lang`, once the spell thread has them (asked on first call).
    pub fn suggestions(&self, lang: &str, word: &str) -> Option<Vec<String>> {
        let k = (lang.to_string(), word.to_string());
        {
            let mut s = self.shared();
            if let Some(v) = s.suggestions.get(&k) {
                return Some(v.clone());
            }
            if !s.asked.insert(k.clone()) {
                return None;
            }
        }
        if !self.send(Msg::Suggest(k.0, k.1)) {
            return Some(Vec::new());
        }
        None
    }

    /// Accepts `word` from now on and stores it in the user dictionary.
    pub fn add_to_dictionary(&self, word: &str) {
        self.shared().accept(word);
        self.send(Msg::Add(word.to_string()));
    }

    /// Accepts `word` for the rest of the session.
    pub fn ignore(&self, word: &str) {
        self.shared().accept(word);
    }
}

/// The spell thread's state.
struct Worker {
    backend: Box<dyn Backend>,
    /// Resolved dictionary per requested tag.
    langs: HashMap<String, Option<String>>,
    /// Per dictionary: word → correct.
    known: HashMap<String, HashMap<String, bool>>,
}

impl Worker {
    fn resolve(&mut self, tag: &str) -> Option<String> {
        if let Some(r) = self.langs.get(tag) {
            return r.clone();
        }
        // a document's own language without a dictionary is not checked (in another
        // language every word would be flagged); no language: the system's, else English
        let r = if tag.is_empty() {
            system_language()
                .and_then(|s| self.backend.resolve(&s))
                .or_else(|| self.backend.resolve("en"))
        } else {
            self.backend.resolve(tag)
        };
        self.langs.insert(tag.to_string(), r.clone());
        r
    }

    fn correct(&mut self, lang: &str, word: &str) -> bool {
        let known = self.known.entry(lang.to_string()).or_default();
        if let Some(&ok) = known.get(word) {
            return ok;
        }
        if known.len() >= MAX_WORDS {
            known.clear();
        }
        let ok = self.backend.check(lang, word);
        self.known
            .entry(lang.to_string())
            .or_default()
            .insert(word.to_string(), ok);
        ok
    }

    fn check(&mut self, job: &Job) -> Vec<Miss> {
        let Some(lang) = self.resolve(&job.lang) else {
            return Vec::new();
        };
        let Some(script) = script_of(&lang) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for range in words(&job.text, &job.prose, script) {
            let word = &job.text[range.clone()];
            if !self.correct(&lang, word) {
                out.push(Miss {
                    range,
                    word: word.to_string(),
                });
            }
        }
        out
    }

    fn suggest(&mut self, tag: &str, word: &str) -> Vec<String> {
        match self.resolve(tag) {
            Some(lang) => self.backend.suggest(&lang, word),
            None => Vec::new(),
        }
    }
}

fn lock(m: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn run(rx: &Receiver<Msg>, shared: &Mutex<Shared>, factory: &BackendFactory, wake: &Wake, user: Option<&Path>) {
    if let Some(p) = user {
        let words = read_user_dictionary(p);
        lock(shared).accepted.extend(words);
    }
    let mut w = Worker {
        backend: factory(),
        langs: HashMap::new(),
        known: HashMap::new(),
    };
    while let Ok(first) = rx.recv() {
        let mut checks = Vec::new();
        for m in std::iter::once(first).chain(rx.try_iter()) {
            match m {
                Msg::Check(j) => checks.push(j),
                Msg::Add(word) => add_user_word(user, &word),
                Msg::Suggest(tag, word) => {
                    let v = w.suggest(&tag, &word);
                    store_suggestions(shared, tag, word, v);
                    wake();
                }
            }
        }
        check_batch(&mut w, checks, shared, wake);
    }
}

/// Checks the newest [`MAX_JOBS`] jobs, newest first; forgets the rest.
fn check_batch(w: &mut Worker, mut jobs: Vec<Job>, shared: &Mutex<Shared>, wake: &Wake) {
    if jobs.is_empty() {
        return;
    }
    jobs.reverse();
    if jobs.len() > MAX_JOBS {
        let mut s = lock(shared);
        for j in jobs.drain(MAX_JOBS..) {
            s.pending.remove(&j.key);
        }
    }
    let mut woke = Instant::now();
    for j in &jobs {
        let misses = w.check(j);
        lock(shared).publish(j.key, misses);
        if woke.elapsed() >= WAKE_EVERY {
            wake();
            woke = Instant::now();
        }
    }
    wake();
}

fn store_suggestions(shared: &Mutex<Shared>, tag: String, word: String, v: Vec<String>) {
    let mut s = lock(shared);
    if s.suggestions.len() >= MAX_SUGGESTION_SETS {
        s.suggestions.clear();
        s.asked.clear();
    }
    s.asked.insert((tag.clone(), word.clone()));
    s.suggestions.insert((tag, word), v);
}

/// The words of a user dictionary file (missing file: none).
fn read_user_dictionary(p: &Path) -> Vec<String> {
    std::fs::read_to_string(p)
        .map(|t| {
            t.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Appends `word` to the user dictionary file (errors are dropped: the word stays accepted
/// for the session).
fn add_user_word(p: Option<&Path>, word: &str) {
    let Some(p) = p else { return };
    if read_user_dictionary(p).iter().any(|w| w == word) {
        return;
    }
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{word}");
    }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // one prose range is the common case
mod tests {
    use super::*;
    use crate::backend::WordList;

    /// Hard limit for every wait on the spell thread.
    const LIMIT: Duration = Duration::from_secs(10);

    fn speller(user: Option<PathBuf>) -> Speller {
        let list = WordList::new("en-US", &["hello", "world", "fine", "word", "words"]);
        Speller::spawn(list.factory(), Arc::new(|| {}), user)
    }

    fn ready(s: &Speller, key: u64) -> Misses {
        let t = Instant::now();
        loop {
            if let Lookup::Ready(m) = s.lookup(key) {
                return m;
            }
            assert!(t.elapsed() < LIMIT, "no result for {key}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn check(s: &Speller, key: u64, text: &str) -> Vec<String> {
        s.request(key, "en", text.to_string(), vec![0..text.len()]);
        ready(s, key).iter().map(|m| m.word.clone()).collect()
    }

    #[test]
    fn misspelled_words_are_published() {
        let s = speller(None);
        assert!(matches!(s.lookup(1), Lookup::Unknown));
        assert_eq!(check(&s, 1, "Hello wrld, fine wordz привет"), ["wrld", "wordz"]);
        let m = ready(&s, 1);
        assert_eq!(m[0].range, 6..10);
    }

    #[test]
    fn ignored_and_added_words_leave_every_result() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub/dictionary.txt");
        let s = speller(Some(file.clone()));
        assert_eq!(check(&s, 1, "wrld wordz"), ["wrld", "wordz"]);
        s.ignore("wrld");
        assert_eq!(ready(&s, 1).len(), 1);
        s.add_to_dictionary("wordz");
        assert!(ready(&s, 1).is_empty());
        assert_eq!(check(&s, 2, "Wordz wrld"), Vec::<String>::new());
        drop(s);
        // the added word is in the file and accepted by the next session; the ignored one not
        let t = Instant::now();
        while read_user_dictionary(&file).is_empty() {
            assert!(t.elapsed() < LIMIT, "the user dictionary was not written");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(read_user_dictionary(&file), ["wordz"]);
        let s = speller(Some(file));
        assert_eq!(check(&s, 3, "wordz wrld"), ["wrld"]);
    }

    #[test]
    fn suggestions_arrive_later() {
        let s = speller(None);
        let t = Instant::now();
        let v = loop {
            if let Some(v) = s.suggestions("en", "wrld") {
                break v;
            }
            assert!(t.elapsed() < LIMIT);
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(v, ["fine", "word"]);
    }

    #[test]
    fn a_language_without_dictionary_is_not_checked() {
        let s = speller(None);
        s.request(7, "de", "wrld".into(), vec![0..4]);
        assert!(ready(&s, 7).is_empty());
        s.request(8, "", "wrld".into(), vec![0..4]);
        assert_eq!(
            ready(&s, 8).len(),
            1,
            "no language: the system's, else English (the list)"
        );
    }

    #[test]
    fn many_jobs_keep_the_newest() {
        let s = speller(None);
        for k in 0..500u64 {
            s.request(k, "en", "wrld".into(), vec![0..4]);
        }
        assert_eq!(ready(&s, 499).len(), 1);
        let t = Instant::now();
        while (0..500).any(|k| matches!(s.lookup(k), Lookup::Pending)) {
            assert!(t.elapsed() < LIMIT, "jobs stay pending");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
