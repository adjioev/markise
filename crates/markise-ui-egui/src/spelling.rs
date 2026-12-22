//! Spelling in the document views (ADR 0028 §3–4): the flagged words of the visible items, their
//! squiggles, and the spelling part of the right-click menu.
//!
//! Each view (rendered, Source Mode) keeps a [`Spelling`]. Per frame it looks up each visible
//! item's result by a key (hash of the language and the item's source text); on a miss it asks
//! the document for the item's prose ranges and posts a job to the spell thread. Until an edited
//! item's new result arrives, its last result stands in for it, keeping only the words still at
//! their place. The word that ends at the caret is not flagged while it is being typed (the
//! caret sits where the last edit left it); a caret put there by a click or an arrow key does
//! not hide it.

use std::collections::HashMap;
use std::ops::Range;

use egui::{Color32, Shape, Stroke, pos2};
use markise_doc::FormatDoc;
use markise_layout::text::InkSpan;
pub use markise_spell::{BackendFactory, WordList, system_backend};
use markise_spell::{Lookup, Misses, Speller};

/// Colour of the squiggle.
pub const SQUIGGLE: Color32 = Color32::from_rgb(222, 52, 52);
/// Suggestions shown in the menu.
const MENU_SUGGESTIONS: usize = 6;
/// Last results kept for items being checked again.
const MAX_LAST: usize = 512;

/// A flagged word: its absolute byte range in the document and the word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flagged {
    pub range: Range<usize>,
    pub word: String,
}

/// What the menu asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Replace(String),
    Add,
    Ignore,
}

/// An item's cache key and its prose ranges (relative), kept until they are posted.
type ItemKey = (u64, Option<Vec<Range<usize>>>);

/// UI-thread time spent on spelling ([`Spelling::cost`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Cost {
    pub frames: u32,
    pub total: std::time::Duration,
    pub max: std::time::Duration,
    pub lookups_max: std::time::Duration,
}

/// The spelling state of one view.
#[derive(Default)]
pub struct Spelling {
    speller: Option<Speller>,
    /// Last ready result per item index.
    last: HashMap<usize, Misses>,
    /// Words flagged in the last frame.
    shown: Vec<Flagged>,
    /// Those of `shown` from a result of the item's current text: only they can be acted on
    /// (an older result stands in while the item is checked again; it is painted, not offered).
    actionable: Vec<Flagged>,
    /// Per item span at revision `rev`: its key (language, text and prose ranges) and the
    /// prose ranges until they are posted, so frames without an edit parse and hash nothing.
    keys: HashMap<(usize, usize), ItemKey>,
    /// The document revision of the current frame (and of `shown`).
    rev: u64,
    /// The caret where typing left it (an edit came with it and it has not moved since).
    typing: Option<usize>,
    /// Screen boxes of the squiggles painted in the last frame (tests, accessibility).
    painted: Vec<egui::Rect>,
    /// UI-thread time spent on spelling (all frames; the slowest frame), and in the per-item
    /// lookups alone (benchmarks).
    cost: Cost,
    /// The flagged word of the open right-click menu and the document revision it is of.
    target: Option<(u64, Flagged)>,
}

impl Spelling {
    /// Turns checking on with `speller`, or off (`None`).
    pub fn set_speller(&mut self, speller: Option<Speller>) {
        if speller.is_none() {
            self.last.clear();
            self.shown.clear();
            self.actionable.clear();
            self.target = None;
        }
        self.speller = speller;
    }

    pub fn is_on(&self) -> bool {
        self.speller.is_some()
    }

    /// Records a frame's spelling time.
    pub fn add_cost(&mut self, d: std::time::Duration) {
        self.cost.frames += 1;
        self.cost.total += d;
        self.cost.max = self.cost.max.max(d);
    }

    /// Records a frame's time in the per-item lookups.
    pub fn add_lookup_cost(&mut self, d: std::time::Duration) {
        self.cost.lookups_max = self.cost.lookups_max.max(d);
    }

    /// UI-thread time spent on spelling so far.
    pub fn cost(&self) -> Cost {
        self.cost
    }

    /// Words flagged in the last frame (absolute ranges).
    pub fn shown(&self) -> &[Flagged] {
        &self.shown
    }

    /// Screen boxes (text extent) of the squiggles painted in the last frame.
    pub fn painted(&self) -> &[egui::Rect] {
        &self.painted
    }

    /// Paints a squiggle under `sp` (screen coordinates) and records its box.
    pub fn paint(&mut self, painter: &egui::Painter, sp: &InkSpan) {
        let r = egui::Rect::from_min_max(
            pos2(sp.x0, sp.baseline - sp.ascent),
            pos2(sp.x1, sp.baseline + sp.descent),
        );
        self.painted.push(r);
        paint_squiggle(painter, sp);
    }

    /// Starts a frame of document revision `rev`: forgets what the last one flagged.
    pub fn begin_frame(&mut self, rev: u64, caret: Option<usize>) {
        self.typing = if rev != self.rev || caret == self.typing {
            caret
        } else {
            None
        };
        self.shown.clear();
        self.actionable.clear();
        self.painted.clear();
        if rev != self.rev || self.keys.len() > MAX_LAST {
            self.keys.clear();
            self.rev = rev;
        }
        if self.last.len() > MAX_LAST {
            self.last.clear();
        }
    }

    /// The flagged words of item `idx` whose source is `span` of `text` (`doc`'s text), of a
    /// document in language `lang` (empty: none set; each word's script picks its dictionary,
    /// ADR 0028 §2); not the word being typed.
    pub fn item(
        &mut self,
        doc: &dyn FormatDoc,
        text: &str,
        idx: usize,
        span: Range<usize>,
        lang: &str,
    ) -> Vec<Flagged> {
        let Some(slice) = text.get(span.clone()) else {
            return Vec::new();
        };
        let Some((misses, current)) = self.misses(doc, slice, idx, &span, lang) else {
            return Vec::new();
        };
        let out: Vec<Flagged> = misses
            .iter()
            .filter(|m| slice.get(m.range.clone()) == Some(m.word.as_str()))
            .map(|m| Flagged {
                range: span.start + m.range.start..span.start + m.range.end,
                word: m.word.clone(),
            })
            .filter(|f| Some(f.range.end) != self.typing)
            .collect();
        self.shown.extend(out.iter().cloned());
        if current {
            self.actionable.extend(out.iter().cloned());
        }
        out
    }

    /// The item's result (`true`: of its current text), or its last one while the new one is
    /// being checked (`false`).
    fn misses(
        &mut self,
        doc: &dyn FormatDoc,
        slice: &str,
        idx: usize,
        span: &Range<usize>,
        lang: &str,
    ) -> Option<(Misses, bool)> {
        let sp = self.speller.as_ref()?;
        let entry = self.keys.entry((span.start, span.len())).or_insert_with(|| {
            let prose = prose_of(doc, span);
            (key_of(lang, slice, &prose), Some(prose))
        });
        let key = entry.0;
        match sp.lookup(key) {
            Lookup::Ready(m) => {
                self.last.insert(idx, m.clone());
                return Some((m, true));
            }
            Lookup::Pending => {}
            Lookup::Unknown => {
                let prose = entry.1.take().unwrap_or_else(|| prose_of(doc, span));
                sp.request(key, lang, slice.to_string(), prose);
            }
        }
        self.last.get(&idx).cloned().map(|m| (m, false))
    }

    /// Takes a word just added to the dictionary or ignored out of the results kept for items
    /// being checked again (the spell thread's own results are already without it).
    pub fn forget_word(&mut self, word: &str) {
        let hit = |m: &markise_spell::Miss| m.word == word || m.word.to_lowercase() == word;
        for v in self.last.values_mut() {
            if v.iter().any(hit) {
                *v = v.iter().filter(|m| !hit(m)).cloned().collect();
            }
        }
        self.shown.retain(|f| f.word != word);
        self.actionable.retain(|f| f.word != word);
    }

    /// Forgets the flags of this frame that `hidden` says are not on screen (folded lines).
    pub fn drop_where(&mut self, hidden: impl Fn(&Flagged) -> bool) {
        self.shown.retain(|f| !hidden(f));
        self.actionable.retain(|f| !hidden(f));
    }

    /// The word flagged in the last frame at `offset` by a current result (one that can be acted
    /// on).
    pub fn at(&self, offset: usize) -> Option<Flagged> {
        self.actionable
            .iter()
            .find(|f| f.range.start <= offset && offset <= f.range.end)
            .cloned()
    }

    /// Remembers the word a right click at `offset` of revision `rev` was on (or none). The
    /// flagged words are those of the last painted frame: when the document changed since (an
    /// edit earlier in this frame), their offsets are stale and nothing is aimed at.
    pub fn aim(&mut self, rev: u64, offset: Option<usize>) {
        self.target = offset
            .filter(|_| rev == self.rev)
            .and_then(|o| self.at(o))
            .map(|f| (rev, f));
    }

    /// The word of the open menu, while the document is still at revision `rev`.
    pub fn target(&self, rev: u64) -> Option<(Speller, Flagged)> {
        let (r, f) = self.target.as_ref()?;
        let sp = self.speller.as_ref()?;
        (*r == rev).then(|| (sp.clone(), f.clone()))
    }
}

/// The cache key of an item's text and prose ranges in a language: the same text becomes
/// another key when its context turns it into code or back (an opening fence above).
fn key_of(lang: &str, slice: &str, prose: &[Range<usize>]) -> u64 {
    ahash::RandomState::with_seeds(0x5e11, 0xc4ec, 0x0028, 0x0287).hash_one((lang, slice, prose))
}

/// Whether the flagged word is still at its place in `text`, as a whole word (`wrld` grown
/// into `wrlds` is not): a correction applies only then.
pub fn still_there(text: &str, f: &Flagged) -> bool {
    let word_char = |c: char| c.is_alphanumeric() || matches!(c, '_' | '\'' | '\u{2019}');
    text.get(f.range.clone()) == Some(f.word.as_str())
        && !text[..f.range.start].chars().next_back().is_some_and(word_char)
        && !text[f.range.end..].chars().next().is_some_and(word_char)
}

/// The prose ranges of `span`, relative to its start.
fn prose_of(doc: &dyn FormatDoc, span: &Range<usize>) -> Vec<Range<usize>> {
    let mut abs = Vec::new();
    doc.prose_ranges(span.clone(), &mut abs);
    abs.into_iter()
        .map(|r| r.start - span.start..r.end - span.start)
        .collect()
}

/// Draws a squiggle under the ink span `sp` (screen coordinates).
pub fn paint_squiggle(painter: &egui::Painter, sp: &InkSpan) {
    if sp.x1 - sp.x0 < 1.0 {
        return;
    }
    let amp = (sp.stroke * 0.9).clamp(0.9, 1.6);
    let y = sp.baseline + (sp.descent * 0.55).max(amp + 0.5);
    let step = 2.0 * amp;
    let mut pts = Vec::new();
    let mut x = sp.x0;
    let mut up = true;
    while x < sp.x1 {
        pts.push(pos2(x, if up { y - amp } else { y + amp }));
        x += step;
        up = !up;
    }
    pts.push(pos2(sp.x1, if up { y - amp } else { y + amp }));
    painter.add(Shape::line(pts, Stroke::new(sp.stroke.clamp(0.9, 1.4), SQUIGGLE)));
}

/// The spelling items of a right-click menu for `word` of a document in `lang`: suggestions
/// (from the dictionary of the word's script), Add to Dictionary, Ignore. Returns what was
/// chosen (the caller closes the menu).
pub fn menu_items(ui: &mut egui::Ui, sp: &Speller, lang: &str, word: &str) -> Option<Choice> {
    let mut chosen = None;
    match sp.suggestions(lang, word) {
        None => {
            ui.add_enabled(false, egui::Button::new("Looking for suggestions…"));
        }
        Some(v) if v.is_empty() => {
            ui.add_enabled(false, egui::Button::new("No suggestions"));
        }
        Some(v) => {
            for s in v.iter().take(MENU_SUGGESTIONS) {
                if ui.button(egui::RichText::new(s).strong()).clicked() {
                    chosen = Some(Choice::Replace(s.clone()));
                }
            }
        }
    }
    ui.separator();
    if ui.button("Add to Dictionary").clicked() {
        chosen = Some(Choice::Add);
    }
    if ui.button("Ignore").clicked() {
        chosen = Some(Choice::Ignore);
    }
    chosen
}

/// Applies Add to Dictionary or Ignore; `true` when the choice was one of them.
pub fn apply_word_choice(sp: &Speller, word: &str, c: &Choice) -> bool {
    match c {
        Choice::Add => sp.add_to_dictionary(word),
        Choice::Ignore => sp.ignore(word),
        Choice::Replace(_) => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flagged(range: Range<usize>, word: &str) -> Flagged {
        Flagged {
            range,
            word: word.to_string(),
        }
    }

    fn spelling() -> Spelling {
        let list = WordList::new("en", &["hello"]);
        let mut s = Spelling::default();
        s.set_speller(Some(Speller::spawn(list.factory(), std::sync::Arc::new(|| {}), None)));
        s
    }

    /// Offsets flagged by the last painted frame are stale once the document changed: a right
    /// click after an edit in the same frame aims at nothing.
    #[test]
    fn a_right_click_after_an_edit_aims_at_nothing() {
        let mut s = spelling();
        s.begin_frame(7, None);
        s.shown.push(flagged(6..10, "wrld"));
        s.actionable.push(flagged(6..10, "wrld"));
        s.aim(8, Some(7));
        assert!(s.target(8).is_none());
        s.aim(7, Some(7));
        assert_eq!(s.target(7).map(|t| t.1), Some(flagged(6..10, "wrld")));
        assert!(s.target(8).is_none(), "an edit since the click drops the menu's word");
    }

    #[test]
    fn a_correction_needs_the_word_still_in_place() {
        let f = flagged(6..10, "wrld");
        assert!(still_there("Hello wrld", &f));
        assert!(!still_there("Hello word", &f));
        assert!(!still_there("Hi", &f));
        assert!(!still_there("Hello wrlds", &f), "grown into another word");
        assert!(!still_there("Hello xwrld", &flagged(7..11, "wrld")), "a word before it");
        assert!(still_there("Hello wrld, here", &f));
    }

    /// While an edited item is checked again, its previous result is painted but not offered:
    /// a right click then aims at nothing (`wrld` grown into `wrlds` keeps the substring).
    #[test]
    fn a_previous_result_is_painted_but_not_actionable() {
        let gate = std::sync::Arc::new(std::sync::Mutex::new(()));
        let g = gate.clone();
        let factory: BackendFactory = std::sync::Arc::new(move || Box::new(Gated(g.clone())));
        let mut s = Spelling::default();
        s.set_speller(Some(Speller::spawn(factory, std::sync::Arc::new(|| {}), None)));
        let doc = markise_md::parse("Hello wrld\n");
        let ready = |s: &mut Spelling, text: &str, rev: u64| {
            let t = std::time::Instant::now();
            loop {
                s.begin_frame(rev, None);
                let f = s.item(&doc, text, 0, 0..text.len(), "en");
                if !f.is_empty() {
                    return;
                }
                assert!(t.elapsed() < std::time::Duration::from_secs(10), "no result");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        ready(&mut s, "Hello wrld\n", 1);
        s.aim(1, Some(7));
        assert!(s.target(1).is_some(), "a current result is actionable");
        // the worker is held: the grown word's result cannot arrive
        let held = gate.lock().unwrap();
        s.begin_frame(2, None);
        let f = s.item(&doc, "Hello wrlds\n", 0, 0..12, "en");
        assert_eq!(f.len(), 1, "the previous result is painted");
        s.aim(2, Some(7));
        assert!(s.target(2).is_none(), "but not offered");
        drop(held);
    }

    /// A word list whose checks wait for a gate (a busy spell thread).
    struct Gated(std::sync::Arc<std::sync::Mutex<()>>);

    impl markise_spell::Backend for Gated {
        fn resolve(&mut self, _tag: &str) -> Option<String> {
            Some("en".into())
        }
        fn check(&mut self, _lang: &str, word: &str) -> bool {
            let _g = self.0.lock().unwrap();
            word == "Hello"
        }
        fn suggest(&mut self, _lang: &str, _word: &str) -> Vec<String> {
            Vec::new()
        }
    }
}
