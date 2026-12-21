# ADR 0028: Spellcheck

Status: accepted for implementation (issue #287); dictionary by script for mixed-language notes
added in issue #301.

## Context

Markise has no spell checker. The owner asked for misspelled words to be underlined in the
rendered view and in Source Code Mode, with suggestions, Add to Dictionary and Ignore on a right
click; for the operating system's checker where there is one, with no dictionaries in the
repository; for the document's language from front matter `lang`, else the system language; for
code, math, web addresses, wikilinks, tags, HTML and front matter to be skipped; and for checking
to stay off the UI thread and out of the 10 MB keystroke budget (NFR-4).

## Decision

### 1. Backends, one per operating system

A new crate `markise-spell` (L0: it knows nothing of Markdown or of the editor) holds a `Backend`
trait — `language(tag) → resolved language`, `check(language, word)`, `suggest(language, word)` —
and one implementation per platform:

| OS | Backend | Dictionaries |
|---|---|---|
| macOS | `NSSpellChecker` through `objc2-app-kit` (already in the tree through the web helper) | the system's, every language the system has |
| Windows | `ISpellChecker` (Windows 8 and later) through the `windows` crate (already in the tree through accesskit and fontique) | the system's language packs |
| Linux and other Unix | Hunspell dictionaries read by `spellbook` (pure Rust, MPL-2.0, from the Helix editor project) | the system's `*.aff`/`*.dic` files in `$DICPATH`, `~/.local/share/hunspell`, `/usr/share/hunspell`, `/usr/share/myspell(/dicts)` and the other usual folders |

**Why `spellbook` and not Hunspell or Enchant through `dlopen`.** The C libraries have several
sonames across distributions (`libhunspell-1.7.so.0`, `-1.6`, Enchant 1 and 2 with different
APIs), need `unsafe` bindings we would maintain, and take strings in the dictionary's own
encoding. `spellbook` reads the same dictionary files, has no C, no `unsafe` in our code, no
system library to be missing, and is small. It takes UTF-8: a dictionary's files are decoded from
the encoding its `SET` line declares (`UTF-8`, `ISO8859-1`, `ISO8859-15`, `KOI8-R`, `KOI8-U`,
`ISO8859-5`, `microsoft-cp1251`, `TIS620-2533`… — every encoding `encoding_rs` knows, which is
already in the tree through `lopdf`); a dictionary in an encoding it does not know (`ISCII`) or
with bytes invalid in it is skipped as missing. One-byte affix flags of a legacy dictionary
(Cyrillic letters in many Russian packages) would become several bytes in UTF-8, which
`spellbook` reads bytewise, so distinct flags would collapse: such an affix file is given
`FLAG UTF-8` (a single-byte encoding maps distinct bytes to distinct characters). A legacy
dictionary with two-byte (`FLAG long`) flags cannot be kept that way and is skipped, with a line
on standard error. Each dictionary is read when a word first needs it, not at start. The same backend is the
fallback where the platform checker is unavailable (a Windows without the spell checking API),
and it is the backend the shared logic is tested with on every OS, with a tiny hand-written test
dictionary.

No dictionary is bundled. Words whose language has no dictionary on the system are not checked.

**Threads.** Every backend call happens on one spell thread (`markise-spell`), created lazily.
The UI thread never waits for it.

- *macOS.* AppKit's headers mark the spelling and substitutions panels and their accessory views
  as main-thread only (in the Rust bindings those accessors take a `MainThreadMarker`) and leave
  the calls we use unmarked: `sharedSpellChecker`, `uniqueSpellDocumentTag`,
  `availableLanguages`, `checkSpellingOfString:startingAt:language:wrap:inSpellDocumentWithTag:wordCount:`
  and `guessesForWordRange:inString:language:inSpellDocumentWithTag:`. We read that as: callable
  off the main thread, not concurrently. They run on the spell thread only, one at a time, and
  never touch a panel; the smoke test calls them from a background thread. The spell thread has
  no run loop, so every call runs in its own autorelease pool. Should this ever prove wrong, the
  backend can move to the main thread behind the same queue (results are asynchronous already).
- *Windows.* The spell thread joins the multithreaded COM apartment for the backend's lifetime
  (an apartment guard, dropped after the interfaces, pairs `CoInitializeEx` with
  `CoUninitialize`); a thread already in a single-threaded apartment (`RPC_E_CHANGED_MODE`) stays
  there, as the checker is free-threaded and in-process; any other failure falls back to the
  Hunspell dictionaries.

### 2. What is checked

**Prose only.** `FormatDoc::prose_ranges(range)` (new, `markise-doc`; default: none, so a format
without it is never checked) returns the byte ranges a spell checker reads. Markdown implements it
with the Source Mode token painter (`markise-md/src/source_tokens.rs`) in a spelling mode: prose is
plain, heading, quote, emphasis, strong, strikethrough, highlight and link text, image alt text and
the inserted text of a suggestion; not prose are code spans and blocks, math, raw HTML (the
tags; text between an element's tags is prose), web addresses and link destinations, link titles,
`[toc]`, all of the front matter (keys and values: values are mostly names, dates and codes),
directive names and arguments, tags, wikilinks (target and display text), footnote references and
labels, reference labels, entities, emoji shortcodes, review comments and every syntax marker
including the CriticMarkup delimiters. Both views check the source; the rendered view maps the
ranges to its text through the source maps of the shaped fragments (§4).

**Words.** UAX #29 word segments of the prose ranges (`unicode-segmentation`), then skipped:

- words with a digit or `_`, words containing `.` or `:` (`example.com`, `a:b`), words right
  after or before `@` (mail addresses), single letters;
- words in capitals only (acronyms) and words with a capital after a small letter (`iPhone`,
  `camelCase`);
- words with no letter of a script (the ICU Script property of every character is `Common`,
  `Inherited` or `Unknown`).

**Language: one dictionary per script (issue #301).** Notes mix languages — Russian and
English in one paragraph — and the system language names only one of them. So each word is
checked in a language written in its script (the ICU Script property of its first letter):

1. Words in the script of the front matter `lang` (`FormatDoc::language`, already read for block
   packages) are checked in that language. A `lang` with no dictionary leaves the words of its
   script unchecked (in another language of the same script every word would be flagged); the
   other scripts are still checked.
2. Any other word (and every word of a document without `lang`): the first of the user's
   preferred languages written in the word's script that has a dictionary — macOS's preferred
   languages, Windows' user languages, `LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG` elsewhere
   (`sys-locale`'s `get_locales`; MIT OR Apache-2.0) — else the script's default: Latin `en`,
   Cyrillic `ru`, Greek `el`, Arabic `ar`, Hebrew `he`, Georgian `ka`, Armenian `hy`,
   Devanagari `hi`, Hangul `ko`, Bengali `bn`, Tamil `ta`, Telugu `te`, Kannada `kn`,
   Malayalam `ml`, Gujarati `gu`, Gurmukhi `pa`, Sinhala `si`, Ethiopic `am`. A Ukrainian,
   Bulgarian or Serbian system checks Cyrillic in its own language; an English one in Russian.
3. A script with no dictionary is not checked. Scripts written without spaces between words
   (Han, Kana, Thai, Lao, Khmer, Burmese, Tibetan) are never checked: their UAX #29 segments
   are not words.

A language's script comes from its tag (a table: Cyrillic for `ru`, `uk`, `bg`…, Greek for `el`,
an explicit script subtag such as `sr-Latn` first, Latin otherwise). A tag is matched only
against dictionaries written in its script (`sr-Latn-RS` finds `sr_Latn`, never the Cyrillic
`sr_RS`), and a dictionary is used for a script only if its own tag is written in it. Tags are
matched loosely: `en`, `en-US`, `en_US`
all find an English dictionary; a region the system lacks falls back to the language's first
dictionary.

The spell thread resolves the dictionary of a (normalised document language, script) pair once,
when the first word of that script arrives in a job, and keeps it (at most 256 pairs, then the
cache starts over): jobs are only the visible items, so a
script never on screen loads no dictionary (Hunspell reads no file, Windows creates no
`ISpellChecker`; macOS has one checker for all languages and checks each word with its
language). Suggestions come from the dictionary of the word's script; Add to Dictionary and
Ignore stay one list for all languages.

**User words.** "Add to Dictionary" stores the word in the app's own user dictionary:
`<config>/markise/dictionary.txt`, one word per line, written by the spell thread (tests and tools
with no config folder keep it in memory). It is not written into the system's dictionary, so it
travels with Markise's settings and is never shared with other programs. "Ignore" lasts for the
session. A word in the user dictionary in small letters also accepts its capitalised form.

### 3. When and how much is checked

Only the items of the current frame's layout — the viewport plus half a screen above and below
— are checked, never the whole document. An item is what the view shows: a segment of a huge
paragraph, code block or table is its own lines or rows (`DocModel::item_shown_span`), so a
keystroke in a 10 MB paragraph costs a segment, not the paragraph. Once per document revision
the UI thread asks the document for each visible item's prose ranges (one inline parse of that
item) and hashes the language, the item's text and its prose ranges into a key — the same text
turned into code by a fence above (or back) is another key — and looks the key up in a result
cache; on a miss it copies the item's text and posts a job. Frames without an edit parse and hash
nothing. The spell thread segments the words, consults a word cache (a word is asked of the
backend once per language), and publishes the item's misspelled ranges; it wakes the UI at most
every 30 ms while busy. At most 64 jobs wait: posting one more drops the oldest (a fast scroll
does not queue the whole document; a dropped item is asked for again while visible), and the
thread takes the newest first. Until an edited item's new result arrives, its
previous result is shown, filtered to the words still in place, so squiggles do not blink while
typing. The word that ends at the caret is not flagged while it is being typed.

The worker never holds the document: the session's copy-on-write document would otherwise be
copied by the next edit (the `DocLease` rule of the word count). Results are bounded (4,096 items,
then cleared); the word cache is cleared at 100,000 words.

### 4. Drawing and the menu

A squiggle is a run decoration of the parley text geometry: `markise_layout::caret::ink_spans`
(rendered view) and `SourceView::ink_spans` (Source Mode) map an item-relative source range to
the shaped fragments' `TextBlock::ink_spans` (ADR 0005: the same per-row cluster walk that measures
underlines), and the UI draws a wave along each span below the baseline, in the theme's error
red. Nothing is added to cached layouts, so turning spelling on or off and new results never
re-shape text.

Right click on a flagged word: up to six suggestions (fetched from the spell thread on demand;
"No suggestions" when there are none), **Add to Dictionary**, **Ignore**, then the usual menu.
Choosing a suggestion replaces the word as one undo step of its own (typing after it starts a new
one; rendered view: the editor's text insertion over the word; Source Mode: the source pane's
insertion), and only if the word is still at its place: the menu aims at the words of the last
painted frame, and a right click in a frame that already edited the document aims at nothing.
In Source Mode, which had no context menu, the menu exists only over a flagged word.

**Setting.** Preferences → Editor → **Check spelling** (settings `editing.spellcheck`, default on).
Off: nothing is requested, drawn or kept beyond the spell thread's caches.

**Tests and tools.** `AppOptions::spelling` selects the backend: `None` (default: tests,
benchmarks that do not opt in, tools) checks nothing; the desktop app passes the system backend;
tests pass a word-list backend, so no test depends on the machine's dictionaries. The preferred
languages come from the backend (`Backend::preferred_languages`: the system's by default, a
fixed list for word lists and test wrappers), so no test depends on the machine's language
settings either. Platform
backends have smoke tests in `markise-spell` that run on their OS in CI and skip, with the
reason printed, when the system has no English dictionary (or, for the mixed Russian and
English smoke, no Russian one).

## Consequences

- One more L0 crate (`markise-spell`) and dependencies: `spellbook` (MPL-2.0, file-level copyleft,
  unmodified, like `cssparser`), `sys-locale` (MIT OR Apache-2.0); on macOS `objc2-app-kit` /
  `objc2-foundation` features, on Windows `windows` features (both MIT OR Apache-2.0, already in the
  tree). `foldhash` and `hashbrown` come with `spellbook` (Zlib, MIT OR Apache-2.0).
- The keystroke path gains a hash of the visible items' text and one inline parse of the edited
  item per keystroke; the benchmark numbers are in the PR.
- `encoding_rs` ((Apache-2.0 OR MIT) AND BSD-3-Clause, already in the tree through `lopdf`)
  decodes legacy Hunspell dictionaries. Its BSD-3-Clause text (the WHATWG index data) is in
  `THIRD_PARTY/encoding_rs/`, shipped in every package; `cargo xtask assets` fails when a
  `THIRD_PARTY/` text named in NOTICE is missing.
- Limitations: no grammar checking; one language per script (no language detection: a German
  word in an English sentence is flagged, as is a Ukrainian word in a Russian one unless `lang`
  says `uk`); a word split by inline markup (`**sp**elling`) is checked as two words; front
  matter is never checked; scripts without spaces between words are not checked; Hunspell
  dictionaries in encodings `encoding_rs` does not know, or legacy ones with two-byte flags,
  are not read; the user dictionary has
  no editor yet (it is a plain text file).
