//! The spell thread and its caches (ADR 0028 §3).
//!
//! The UI thread looks results up by a key of its own (a hash of a block's text and language,
//! [`Speller::lookup`]) and posts a job on a miss ([`Speller::request`]); it never waits. Jobs
//! wait in a queue of at most [`MAX_JOBS`]: posting another drops the oldest (a fast scroll
//! does not queue the whole document; a dropped block is asked for again if still visible).
//! The thread takes jobs newest first, picks each word's dictionary by its script (the
//! document's language for its own script, else the user's preferred languages, else a default
//! per script; resolved, and so loaded, only when a word of that script comes), asks the backend
//! once per word and dictionary, publishes each block's misspelled words and wakes the UI.
//!
//! Words the user added to the dictionary ([`Speller::add_to_dictionary`], kept in a text
//! file, one word per line) or ignored for the session ([`Speller::ignore`]) are taken out of
//! every published result at once and of every later one.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::backend::{Backend, BackendFactory};
use icu_properties::props::Script;

use crate::lang::{candidates, normalize, script_of, word_script};
use crate::words::words;

/// Called (from the spell thread) when results were published.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Results kept before the cache starts over.
const MAX_RESULTS: usize = 4096;
/// Jobs waiting at most; posting one more drops the oldest (asked again if still visible).
const MAX_JOBS: usize = 64;
/// (Document language, script) pairs whose dictionary is remembered before that cache starts
/// over (a language is whatever a front matter says).
const MAX_DICTS: usize = 256;
/// Words remembered per language before that cache starts over.
const MAX_WORDS: usize = 100_000;
/// Suggestion lists kept before that cache starts over.
const MAX_SUGGESTION_SETS: usize = 256;
/// Longest time between wakes while a batch is being checked.
const WAKE_EVERY: Duration = Duration::from_millis(30);
/// Longest document language tag taken (bytes). BCP 47 tags in use are far shorter; a longer
/// front matter `lang` is no language tag and is ignored (issue #301).
const MAX_LANG_BYTES: usize = 64;

/// `tag` as a document language: empty (none set) when it is too long to be one.
fn document_lang(tag: &str) -> &str {
    if tag.len() > MAX_LANG_BYTES { "" } else { tag }
}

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
    /// Jobs are waiting in [`Shared::queue`].
    Jobs,
    Suggest(String, String),
    Add(String),
}

#[derive(Default)]
struct Shared {
    results: HashMap<u64, Misses>,
    /// Keys queued or being checked.
    pending: HashSet<u64>,
    /// Jobs waiting, oldest first (at most [`MAX_JOBS`]).
    queue: VecDeque<Job>,
    /// A [`Msg::Jobs`] is on its way to the thread.
    signalled: bool,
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

    /// Queues `job`, dropping the oldest waiting one when full; `true` when the thread needs a
    /// signal.
    fn enqueue(&mut self, job: Job) -> bool {
        if self.queue.len() >= MAX_JOBS
            && let Some(old) = self.queue.pop_front()
        {
            self.pending.remove(&old.key);
        }
        self.pending.insert(job.key);
        self.queue.push_back(job);
        !std::mem::replace(&mut self.signalled, true)
    }

    /// The newest waiting job.
    fn next_job(&mut self) -> Option<Job> {
        self.queue.pop_back()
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

    /// Asks for the misspelled words of `text` within `prose` of a document in language `lang`
    /// (a tag, used for the words of its script; empty: none set), published under `key`. Words
    /// of other scripts are checked in a language of theirs (ADR 0028 §2). Nothing happens when
    /// `key` is known.
    pub fn request(&self, key: u64, lang: &str, text: String, prose: Vec<Range<usize>>) {
        if self.tx.is_none() {
            return;
        }
        let job = Job {
            key,
            lang: document_lang(lang).to_string(),
            text,
            prose,
        };
        let signal = {
            let mut s = self.shared();
            if s.results.contains_key(&key) || s.pending.contains(&key) {
                return;
            }
            s.enqueue(job)
        };
        if signal && !self.send(Msg::Jobs) {
            let mut s = self.shared();
            s.queue.clear();
            s.pending.clear();
        }
    }

    /// Keys queued or being checked (tests).
    #[cfg(test)]
    fn outstanding(&self) -> usize {
        self.shared().pending.len()
    }

    /// Corrections for `word` of a document in language `lang`, from the dictionary its script
    /// picks, once the spell thread has them (asked on first call).
    pub fn suggestions(&self, lang: &str, word: &str) -> Option<Vec<String>> {
        let k = (document_lang(lang).to_string(), word.to_string());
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
    /// The user's preferred languages, read on first need.
    preferred: Option<Vec<String>>,
    /// Dictionary per normalised document language and word script, resolved on first need: a
    /// script never on screen loads no dictionary. At most [`MAX_DICTS`] pairs.
    dicts: HashMap<(String, Script), Option<String>>,
    /// Per dictionary: word → correct.
    known: HashMap<String, HashMap<String, bool>>,
    /// Dictionary lookups by document language and script so far (tests: once per script and
    /// job, not per word).
    resolved: usize,
}

impl Worker {
    fn new(backend: Box<dyn Backend>) -> Self {
        Worker {
            backend,
            preferred: None,
            dicts: HashMap::new(),
            known: HashMap::new(),
            resolved: 0,
        }
    }

    /// The dictionary for words in `script` of a document in language `tag` (empty: none set).
    fn dictionary(&mut self, tag: &str, script: Script) -> Option<String> {
        self.resolved += 1;
        let key = (normalize(tag), script);
        if let Some(d) = self.dicts.get(&key) {
            return d.clone();
        }
        let d = self.find_dictionary(&key.0, script);
        if self.dicts.len() >= MAX_DICTS {
            self.dicts.clear();
        }
        self.dicts.insert(key, d.clone());
        d
    }

    /// The first candidate language ([`candidates`]) the backend has a dictionary for, written
    /// in `script`.
    fn find_dictionary(&mut self, tag: &str, script: Script) -> Option<String> {
        let backend = &mut self.backend;
        let preferred = self.preferred.get_or_insert_with(|| backend.preferred_languages());
        let tried = candidates(script, tag, preferred);
        tried
            .iter()
            .filter_map(|t| self.backend.resolve(t))
            .find(|d| script_of(d) == Some(script))
    }

    fn correct(&mut self, lang: &str, word: &str) -> bool {
        if let Some(&ok) = self.known.get(lang).and_then(|k| k.get(word)) {
            return ok;
        }
        let ok = self.backend.check(lang, word);
        let known = self.known.entry(lang.to_string()).or_default();
        if known.len() >= MAX_WORDS {
            known.clear();
        }
        known.insert(word.to_string(), ok);
        ok
    }

    /// The dictionary for `word` of a document in language `tag`.
    fn dictionary_of_word(&mut self, tag: &str, word: &str) -> Option<String> {
        let script = word_script(word)?;
        self.dictionary(tag, script)
    }

    /// The misspelled words of `job`; the document language is resolved once per script of
    /// the job, not per word (issue #301).
    fn check(&mut self, job: &Job) -> Vec<Miss> {
        let mut out = Vec::new();
        let mut per_script: HashMap<Script, Option<String>> = HashMap::new();
        for range in words(&job.text, &job.prose) {
            let word = &job.text[range.clone()];
            let Some(script) = word_script(word) else { continue };
            let dict = per_script
                .entry(script)
                .or_insert_with(|| self.dictionary(&job.lang, script))
                .clone();
            let Some(dict) = dict else {
                continue;
            };
            if !self.correct(&dict, word) {
                out.push(Miss {
                    range,
                    word: word.to_string(),
                });
            }
        }
        out
    }

    fn suggest(&mut self, tag: &str, word: &str) -> Vec<String> {
        match self.dictionary_of_word(tag, word) {
            Some(dict) => self.backend.suggest(&dict, word),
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
    let mut w = Worker::new(factory());
    while let Ok(m) = rx.recv() {
        match m {
            Msg::Jobs => check_queue(&mut w, shared, wake),
            Msg::Add(word) => add_user_word(user, &word),
            Msg::Suggest(tag, word) => {
                let v = w.suggest(&tag, &word);
                store_suggestions(shared, tag, word, v);
                wake();
            }
        }
    }
}

/// Checks the waiting jobs, newest first, until the queue is empty.
fn check_queue(w: &mut Worker, shared: &Mutex<Shared>, wake: &Wake) {
    lock(shared).signalled = false;
    let mut woke = Instant::now();
    let mut any = false;
    loop {
        let Some(j) = lock(shared).next_job() else { break };
        let misses = w.check(&j);
        lock(shared).publish(j.key, misses);
        any = true;
        if woke.elapsed() >= WAKE_EVERY {
            wake();
            woke = Instant::now();
        }
    }
    if any {
        wake();
    }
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
    // a hand-edited file may end without a line break: never glue the word to its last line
    let sep = std::fs::read(p).is_ok_and(|b| !b.is_empty() && !b.ends_with(b"\n"));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{}{word}", if sep { "\n" } else { "" });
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

    fn bilingual() -> WordList {
        WordList::new("en-US", &["hello", "world"])
            .and("ru", &["привет", "мир"])
            .and("uk", &["привіт", "світ"])
    }

    /// A worker of `list` for a user whose only preferred language is `en-US`.
    fn worker(list: WordList) -> Worker {
        Worker::new(Box::new(list.preferring(&["en-US"])))
    }

    fn misses(w: &mut Worker, lang: &str, text: &str) -> Vec<String> {
        let job = Job {
            key: 0,
            lang: lang.to_string(),
            text: text.to_string(),
            prose: vec![0..text.len()],
        };
        w.check(&job).into_iter().map(|m| m.word).collect()
    }

    #[test]
    fn a_mixed_paragraph_is_checked_in_each_script_s_language() {
        let s = Speller::spawn(bilingual().factory(), Arc::new(|| {}), None);
        let text = "Hello wrld, привет миир, world и мир";
        s.request(1, "", text.to_string(), vec![0..text.len()]);
        let got: Vec<String> = ready(&s, 1).iter().map(|m| m.word.clone()).collect();
        assert_eq!(got, ["wrld", "миир"], "no `lang`: English and Russian");
    }

    #[test]
    fn the_document_language_stays_primary_for_its_script() {
        let mut w = worker(bilingual());
        assert_eq!(misses(&mut w, "uk", "привіт привет wrld"), ["привет", "wrld"]);
        assert_eq!(misses(&mut w, "", "привіт привет wrld"), ["привіт", "wrld"]);
        assert_eq!(misses(&mut w, "ru", "привет миир wrld"), ["миир", "wrld"]);
        assert_eq!(
            misses(&mut w, "de", "wrld миир"),
            ["миир"],
            "a `lang` with no dictionary leaves its script unchecked, not the others"
        );
    }

    /// Issue #301: the document language is resolved once per script of a job, not for every
    /// word, and a `lang` too long to be a language tag is ignored.
    #[test]
    fn the_language_is_resolved_once_per_script_and_job() {
        let mut w = worker(bilingual());
        let text = "hello world привет мир ".repeat(500);
        assert!(misses(&mut w, "en", &text).is_empty());
        assert_eq!(w.resolved, 2, "Latin and Cyrillic");
        assert_eq!(document_lang(&"x".repeat(1 << 20)), "");
        assert_eq!(document_lang("en-US"), "en-US");
    }

    #[test]
    fn a_script_without_a_dictionary_is_not_flagged() {
        let mut w = worker(bilingual());
        assert_eq!(misses(&mut w, "", "γεια σου wrld שלום 你好"), ["wrld"]);
        assert_eq!(misses(&mut w, "el", "γεια σου wrld"), ["wrld"]);
    }

    #[test]
    fn suggestions_come_from_the_word_s_language() {
        let mut w = worker(bilingual());
        assert_eq!(w.suggest("", "мирр"), Vec::<String>::new(), "no 4-letter Russian word");
        assert_eq!(w.suggest("", "мор"), ["мир"]);
        assert_eq!(w.suggest("uk", "свiт"), ["світ"]);
        assert_eq!(w.suggest("", "wrld"), Vec::<String>::new());
        assert_eq!(w.suggest("", "hullo"), ["hello", "world"]);
    }

    /// A word list that records the dictionaries it was asked to load.
    struct Recording {
        list: WordList,
        loaded: Arc<Mutex<Vec<String>>>,
    }

    impl Backend for Recording {
        fn resolve(&mut self, tag: &str) -> Option<String> {
            let d = self.list.resolve(tag)?;
            self.loaded.lock().unwrap().push(d.clone());
            Some(d)
        }
        fn check(&mut self, lang: &str, word: &str) -> bool {
            self.list.check(lang, word)
        }
        fn suggest(&mut self, lang: &str, word: &str) -> Vec<String> {
            self.list.suggest(lang, word)
        }
        fn preferred_languages(&mut self) -> Vec<String> {
            self.list.preferred_languages()
        }
    }

    #[test]
    fn a_ukrainian_user_checks_cyrillic_in_ukrainian() {
        let mut w = Worker::new(Box::new(bilingual().preferring(&["uk-UA", "en-US"])));
        assert_eq!(misses(&mut w, "", "привіт привет wrld"), ["привет", "wrld"]);
        assert_eq!(misses(&mut w, "ru", "привіт привет"), ["привіт"], "`lang` still wins");
    }

    #[test]
    fn a_script_subtag_picks_a_dictionary_in_that_script() {
        let list = WordList::new("sr_RS", &["здраво"]).and("sr_Latn", &["zdravo"]);
        let mut w = worker(list);
        assert_eq!(misses(&mut w, "sr-Latn-RS", "zdravo zdrvo здраво"), ["zdrvo"]);
        assert_eq!(misses(&mut w, "sr", "здраво здрво zdravo"), ["здрво"]);
    }

    #[test]
    fn the_dictionary_cache_is_normalised_and_bounded() {
        let mut w = worker(bilingual());
        misses(&mut w, "ru_RU.UTF-8", "мир");
        misses(&mut w, "RU-ru", "мир");
        assert_eq!(w.dicts.len(), 1, "one entry for spellings of one tag");
        for i in 0..2 * MAX_DICTS {
            misses(&mut w, &format!("x{i}"), "wrld");
        }
        assert!(w.dicts.len() <= MAX_DICTS);
    }

    #[test]
    fn dictionaries_load_only_for_scripts_on_screen() {
        let loaded = Arc::new(Mutex::new(Vec::new()));
        let rec = Recording {
            list: bilingual().preferring(&["en-US"]),
            loaded: loaded.clone(),
        };
        let mut w = Worker::new(Box::new(rec));
        assert!(loaded.lock().unwrap().is_empty(), "nothing before a word comes");
        misses(&mut w, "", "Hello wrld world");
        assert_eq!(*loaded.lock().unwrap(), ["en-US"], "Latin words only: English only");
        misses(&mut w, "", "Hello again");
        assert_eq!(loaded.lock().unwrap().len(), 1, "resolved once");
        misses(&mut w, "", "привет");
        assert_eq!(*loaded.lock().unwrap(), ["en-US", "ru"]);
    }

    /// A backend that takes a while per word (a busy spell thread).
    struct Slow;

    impl Backend for Slow {
        fn resolve(&mut self, _tag: &str) -> Option<String> {
            Some("en".into())
        }
        fn check(&mut self, _lang: &str, _word: &str) -> bool {
            std::thread::sleep(Duration::from_millis(2));
            false
        }
        fn suggest(&mut self, _lang: &str, _word: &str) -> Vec<String> {
            Vec::new()
        }
    }

    #[test]
    fn outstanding_jobs_are_bounded_when_posted() {
        let s = Speller::spawn(Arc::new(|| Box::new(Slow)), Arc::new(|| {}), None);
        for k in 0..300u64 {
            s.request(k, "en", "wrld".into(), vec![0..4]);
            assert!(
                s.outstanding() <= MAX_JOBS + 1,
                "{} outstanding after {k}",
                s.outstanding()
            );
        }
        assert_eq!(ready(&s, 299).len(), 1, "the newest is checked");
        assert!(
            matches!(s.lookup(0), Lookup::Unknown),
            "the oldest was dropped and can be asked again"
        );
    }

    #[test]
    fn a_word_is_added_on_its_own_line_after_a_hand_edited_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dictionary.txt");
        std::fs::write(&file, "alpha").unwrap();
        add_user_word(Some(&file), "beta");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "alpha\nbeta\n");
        add_user_word(Some(&file), "beta");
        assert_eq!(read_user_dictionary(&file), ["alpha", "beta"], "no duplicate");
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
