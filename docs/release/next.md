# Next release (unreleased)

Changes on `main` since 0.1.0-beta.2, collected for the next release notes. When cutting the
release, copy this into `docs/release/<version>.md` (keep the structure of
`docs/release/0.1.0-beta.2.md`) and empty this file.

## Commands

- **View → Command Palette…** (Shift+Cmd+P, Ctrl+Shift+P) lists every menu command with its menu
  and shortcut and runs the one you pick, from the keyboard. Commands that cannot run now are
  greyed out; the commands you ran last (since Markise started) come first. Typing `>` in Quick
  Open switches to it.
- The palette and Quick Open find names typed in Cyrillic or with the Russian keyboard layout on
  (`zametki` finds `заметки.md`, `ыекщтп` finds Strong).
- **Undo**, **Redo** and **Select All** chosen in the palette opened from the Find or Replace
  field act on that field (issue #295; they did nothing).

## Session and focus

- Markise reopens the last folder and document at start, with the caret, scroll position and
  view mode. Files given to open win; a moved or deleted file is skipped with a notice; unsaved
  drafts stay with crash recovery. Preferences → General → **Reopen the last folder and document
  at start** (setting `files.restoreSession`, on by default) turns it off.
- Fixes from review (issue #299): in Source Code Mode the restored top line is exact also when short
  and long wrapped lines are mixed; a preference changed in one Markise window is saved on its
  own and no longer writes back the window's older copy of the other preferences of its group
  (another window's newer **Reopen the last folder and document**, autosave or editing choices
  stay); the last session's files and the recent files are looked up only off crash recovery,
  and a folder that does not answer within 3 seconds (an unavailable network drive) skips the
  restore with a notice instead of holding up crash recovery.
- **View → Focus Mode** (Shift+Cmd+J, Ctrl+Shift+J) hides the sidebar, toolbar and status bar
  and centres the text column; Esc or the same command leaves it, also in full screen.
  **Typewriter Scrolling** and **Dim Other Paragraphs** are separate View menu toggles
  (setting `focus`).

## Text

- Document text is now shaped and drawn by a new text engine (parley), for every document and
  every theme:
  - real bold and italic faces of a theme's fonts, matched by weight and style, and the
    theme's own `@font-face` font files (including WOFF/WOFF2 and `unicode-range` splits);
  - ligatures and kerning where the font has them;
  - complex scripts (for example Arabic, Devanagari, Thai) and right-to-left text, with
    correct mixed-direction lines, caret movement and selection;
  - colour emoji (including COLRv1 fonts), or monochrome emoji with the `monocolorEmoji`
    setting;
  - the caret steps over whole characters (combining marks, emoji sequences);
  - full input method support in the document: the text being composed is shown in place,
    underlined, with the candidate window at the caret (not yet inline in Source Code Mode);
  - VoiceOver (and other screen readers) can read the document's text, follow the caret and
    the selection, and set the selection.
- Typing in a very large paragraph (megabytes of text without a blank line) is now fast
  (issue #302); Enter that splits such a paragraph, and typing in a single multi-megabyte
  line, are still slower.

## Spelling

- Misspelled words are underlined, in the rendered view and in Source Code Mode, with the
  system's spell checker and dictionaries (macOS, Windows; Hunspell dictionaries on Linux).
  Right-click a word for suggestions, **Add to Dictionary** or **Ignore**.
- Only prose is checked — not code, math, web addresses, wikilinks, tags, HTML or front matter.
- Each word is checked in a language of its alphabet, so mixed Russian and English notes are
  both checked with no setup (issue #301): Latin letters in the system's language (else
  English), Cyrillic in Russian (or the system's Cyrillic language, such as Ukrainian), other
  alphabets in a preferred language written in them or their main language. The front matter
  `lang` sets the language of its own alphabet. Dictionaries load only when their alphabet is on
  screen; an alphabet with no dictionary is not checked.
- On Linux, Hunspell dictionaries in older encodings (KOI8-R and others) are read.
- A front matter `lang` longer than 64 characters is not a language tag and is ignored; the
  language is now looked up once per alphabet of a paragraph, not for every word (issue #301).
- **Preferences → Editor → Check spelling as you type** (setting `editing.spellcheck`, on by
  default) turns it off.

See [Editing → Spelling](https://github.com/adjioev/markise/blob/main/docs/user/editing.md#spelling).

## Folding

- Sections fold under their headings and code blocks fold to their first line (issue #291): a
  chevron in the margin beside a heading or a code block, also in Source Code Mode, and **View →
  Folding** with **Fold**, **Unfold**, **Fold All Sections** and **Unfold All** (Alt+Cmd+[ and
  Alt+Cmd+] on macOS, Ctrl+Shift+F and Ctrl+Shift+G on Windows and Linux). Folding never changes the
  file; the caret, a search hit, the outline or a link going into a fold opens it. Folds are kept
  per document while Markise runs and come back with the restored session.

## Markdown

- Subscript `H~2~O` and superscript `x^2^` are on by default: the text is drawn lowered or
  raised and smaller, as a browser draws `<sub>` and `<sup>`. Preferences → Markdown →
  **Subscript ~text~** and **Superscript ^text^** (settings `markdown.subscript`,
  `markdown.superscript`) turn each off; switching re-parses the open document and never
  changes the file. Exports (HTML `<sub>`/`<sup>`, PDF, PNG, Pandoc) follow the settings.
- Subscript and superscript yield to everything else: code, math, links, web addresses,
  HTML elements, comments and suggestions, strikethrough and emphasis read exactly as without them. Two marks
  in one word do pair up (`x^2+y^2` raises `2+y`); `\^` and `\~` show the character itself.
  In Source Code Mode the marks are dimmed.
- A tag, inline code box, link underline or strikethrough inside a subscript or superscript is
  drawn raised or lowered and sized with its text (issue #286; a tag's pill sat on the line).
- Footnote references have the same size as superscripts (five sixths of the text, as in a
  browser), in the editor and in PDF and PNG exports.

## Code and math blocks

- **Paragraph → Code Block** (Opt+Cmd+C, Ctrl+Shift+K) and **Paragraph → Math Block** work (issue
  #308; they did nothing before): the caret's paragraph or the selected lines become a fenced code
  block or a `$$` math block, inside the list item or quote they are in; an empty paragraph gets
  an empty block, and Code Block opens its language field. Run again in such a block, they turn it
  back into paragraphs. One undo step; also in the toolbar's More menu, the Command Palette and
  Source Code Mode.
- Typing ```` ``` ```` and <kbd>Enter</kbd> in a list item or a quote keeps the new code line in
  the item or quote (issue #310): before, its indentation was dropped and typed text left the
  item.

## Task lists

- Numbered task items: `1. [ ] step` is a task item, as on GitHub. The box is drawn and clicked
  like a bullet task's (one undo step); <kbd>Enter</kbd> continues with `2. [ ] `; typing
  `[ ] ` at the start of a numbered item makes it a task; **Paragraph → Task List** adds boxes
  to a numbered list and keeps its numbers (**Ordered List** removes them again). HTML, PDF,
  PNG and Pandoc exports show the boxes; screen readers get each task box as a checkbox with
  its state, which they can toggle.
- **Changed:** a numbered item that starts with `[ ]`, `[x]` or `[X]` and a space (`1. [x] done`)
  used to show that text literally; it is now a task item with a box. The file is unchanged
  until you edit it.
- **Changed:** the text after a task box is plain paragraph text, as on GitHub: `- [x] # hello`
  is a task item whose text is `# hello`, not a heading inside the item (also `> quote`,
  `- item`, ```` ``` ```` and the other block markers on that line). Typing such text after a
  box keeps it text, and <kbd>Enter</kbd> continues the list. Lines after the first still take
  block syntax. The file is unchanged until you edit it.

## Command line

- `markise-cli html --commonmark FILE.md` writes plain CommonMark as an HTML fragment in the
  CommonMark reference renderer's conventions: every Markise and GFM extension off, no page,
  stylesheet, classes, heading ids or highlighting. 622 of the 652 CommonMark 0.31.2
  specification examples are byte-identical to `cmark --unsafe` (with `--trusted`); without
  `--trusted` raw HTML and unsafe links are left out as `cmark` does by default.
- `markise-cli html --gfm FILE.md` adds GFM tables, task lists, strikethrough and bare-URL
  autolinks, written as the GFM reference renderer writes them.
  Like cmark-gfm, it reads task boxes in ordered lists and `~one~` as strikethrough, and a `|`
  inside a code span ends a table cell (only `\|` keeps it); the text after a task box is
  plain paragraph text (`- [x] # a` is not a heading).
- `--max-size` works with `--fragment`, `--commonmark` and `--gfm` too.
- `markise-cli html --fragment FILE.md` writes only the content of the usual page.
- **Changed:** with inline math turned off, a `|` between `$` signs
  in a table row ends the cell, as any other `|` does; edited cells escape it.
- **Fixed:** an HTML block indented by one to three spaces keeps that indentation in exports
  (CommonMark examples 150, 183 and 184).

See [Export → Command line](https://github.com/adjioev/markise/blob/main/docs/user/export.md#command-line).

## Tags

- `#tags` in the text and `tags:` (or `tag:`) in the front matter — lists, one item per line, or
  names separated by commas — are found in every note of the opened folder, in the background.
  Nested tags (`#area/health`) count for their parents; letter case does not matter.
- A tag is shown as a pill in the rendered view; the file keeps exactly what you typed.
  Cmd/Ctrl-click a tag to list the notes with it. Screen readers read a tag as its text.
- Subscript and superscript never cut a tag: `^(#tag)^` raises the whole tag, and `#tag` keeps
  its `~` and `^` neighbours outside it.
- A new **Tags** view in the sidebar lists every tag with its number of notes. Click a tag for
  its notes; type `tag:name` or `#name` in its Find field to search by tag.
- Exports keep tags as text (HTML marks them for styling).
- **Changed:** a line starting with `#` directly followed by a word (`#idea`) is now a paragraph
  with a tag, not a heading. **Preferences → Markdown → Tags #tag** turns tags off and restores
  the old reading.

See [Folders and vaults → Tags](https://github.com/adjioev/markise/blob/main/docs/user/folders-and-vaults.md#tags).

## Backlinks

- A new **Backlinks** view in the sidebar lists the notes that link to the open note —
  wikilinks, embeds and Markdown links — with the line of each link. Click a line to open the
  linking note with the cursor at the link.
- It works in any opened folder and follows the files on disk: saving a note or changing it in
  another program updates the list. The links are read in the background, in the same pass as
  tags.
- Fixes from review (issue #297): a link in a table cell written with `\|` (`[x][a\|b]`) is
  found as the editor reads it; a click on a backlink whose reference now points to another note
  opens the note at its top instead of jumping to that link; a note with many references to one
  long definition is indexed within one bound for the whole note.
- Not yet: unlinked mentions (a note's name in plain text).

See [Folders and vaults → Backlinks](https://github.com/adjioev/markise/blob/main/docs/user/folders-and-vaults.md#backlinks).
