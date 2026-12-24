# Editing

## Three views

| View | How | What you see |
|---|---|---|
| Rendered | **View → Rendered** | The formatted page. Click anywhere and type; the Markdown markers around the caret are revealed while you edit. |
| Source Code Mode | **View → Source Code Mode**, <kbd>Cmd+/</kbd> (<kbd>Ctrl+/</kbd>) | The plain Markdown text with syntax colouring. |
| Side by Side | **View → Side by Side**, <kbd>Ctrl+Cmd+/</kbd> (<kbd>Ctrl+Alt+/</kbd>) | The source on the left, the rendered page on the right; both scroll together. You type in the source; the rendered side is read-only. |

The shortcut toggles a view on and off; choosing it from the menu always switches to it. Undo
and redo work across views: an edit made in the source is one undo step in the rendered view.

Source Code Mode has its own preferences (line numbers, soft wrap, current-line highlight,
visible whitespace, font size): see [Settings](settings.md#source-mode).

## Focus mode

**View → Focus Mode** (<kbd>Shift+Cmd+J</kbd>, <kbd>Ctrl+Shift+J</kbd>) hides the sidebar, the
formatting toolbar and the status bar and keeps the text in a centred column of a comfortable
width (at most 720 points; a narrower theme column stays as it is). It works in every view and
in full screen. <kbd>Esc</kbd> or the same command leaves it; while a dialog, the find bar or a
popup is open, Esc closes that first.

Two separate toggles in the **View** menu change how focus mode looks; they are remembered and
apply only while focus mode is on:

- **Typewriter Scrolling:** while you type or move the caret with the keyboard, its line stays
  in the middle of the window. Scrolling with the mouse or the trackpad is not pulled back.
- **Dim Other Paragraphs:** every paragraph but the caret's is drawn faded. Screen readers read
  the whole document as before.

## The last session

When Markise quits it remembers the open folder and document with the caret, the scroll
position and the view (Rendered, Source Code Mode or Side by Side), and reopens them at the next
start. Files given to open at start (command line, double-click) win, a moved or deleted file
is skipped with a notice, and unsaved drafts are not reopened this way: they come back through
[recovery](saving-and-recovery.md). Turn this off in **Preferences → General → Reopen the last
folder and document at start**.

## Formatting

Select text and use the **Format** menu or a shortcut, or type the Markdown yourself — writing
`**word**` turns bold as soon as you close it.

| Format | macOS | Windows and Linux | Markdown |
|---|---|---|---|
| Strong (bold) | <kbd>Cmd+B</kbd> | <kbd>Ctrl+B</kbd> | `**text**` |
| Emphasis (italic) | <kbd>Cmd+I</kbd> | <kbd>Ctrl+I</kbd> | `*text*` |
| Underline | <kbd>Cmd+U</kbd> | <kbd>Ctrl+U</kbd> | `<u>text</u>` |
| Code | <kbd>Ctrl+&#96;</kbd> | <kbd>Ctrl+Shift+&#96;</kbd> | `` `code` `` |
| Strike | <kbd>Ctrl+Shift+&#96;</kbd> | <kbd>Alt+Shift+5</kbd> | `~~text~~` |
| Highlight | <kbd>Shift+Cmd+H</kbd> | <kbd>Ctrl+Shift+H</kbd> | `==text==` |
| Hyperlink | <kbd>Cmd+K</kbd> | <kbd>Ctrl+K</kbd> | `[text](url)` |
| Image | <kbd>Ctrl+Cmd+I</kbd> | <kbd>Ctrl+Shift+I</kbd> | `![alt](path)` |
| Clear Format | <kbd>Cmd+\\</kbd> | <kbd>Ctrl+\\</kbd> | |

The formatting toolbar above the page offers the same commands; **View → Toolbar** hides it.

Subscript and superscript are typed as Markdown: `H~2~O` lowers the 2 and `x^2^` raises it,
both in a smaller size. The text between the marks may not contain spaces of any kind (write `\ ` for one).
They yield to everything else: code, math, links, web addresses, HTML, comments and suggestions,
`~~strikethrough~~` and emphasis read exactly as without them. Two marks in one word do pair up,
so `x^2+y^2` raises `2+y`; write `\^` or `\~` for the character itself. Preferences → Markdown
turns each of them off.

## Headings, lists and quotes

- **Paragraph → Heading 1–6**: <kbd>Cmd+1</kbd> … <kbd>Cmd+6</kbd>; **Paragraph**:
  <kbd>Cmd+0</kbd>. Or start a line with `#`, `##`, … and a space.
- Start a line with `- ` for a bullet list, `1. ` for a numbered list, `- [ ] ` for a task, `> `
  for a quote. The **Paragraph** menu has the same commands.
- <kbd>Tab</kbd> indents a list item, <kbd>Shift+Tab</kbd> outdents it, and <kbd>Enter</kbd> on an
  empty item ends the list. Click a task box to tick it.
- Numbered items take task boxes too: `1. [ ] ` starts a numbered task, and **Paragraph → Task
  List** adds boxes to a numbered list and keeps its numbers.
- The text after a task box is plain text, whatever it starts with: `- [ ] # Plan` is a task
  named "# Plan", not a heading. Lines after the first take block syntax as usual.
- <kbd>Alt+↑</kbd> / <kbd>Alt+↓</kbd> move the current block or list item up or down.

## Callouts

A quote whose first line starts with `[!name]` is a callout: a coloured block with an icon and a
title.

```markdown
> [!warning] Mind the step
> The body, any Markdown.

> [!success]- Starts closed
> Hidden until opened.

> [!info]+ Starts open
> Can be closed.
```

- **Type**: the name decides the colour and the icon, in any letter case. Known names are note,
  info, tip, hint, important, success, check, done, question, help, faq, warning, caution,
  attention, failure, fail, missing, danger, error, bug, example, quote, cite, abstract, summary,
  tldr and todo. Any other name of letters, digits, `-` and `_` shows in the note style.
- **Title**: the text after the tag, with inline Markdown. Without one, the title is the name with a
  capital first letter.
- **Folding**: `-` after the tag starts the callout closed, `+` starts it open, and without either it
  cannot be folded. Click the header to open or close it. A caret or a search hit going inside opens
  it, and closing it moves the caret past it. This is only how you see it for now: the file does not change, nothing is marked as unsaved,
  there is nothing to undo, and the callout starts as written when you open the file again.

Typing `[!name]` as the first line of a quote makes the callout and puts the caret in its body. Edit
the title by moving up from the body with the arrow keys. To add a title or a fold mark to a callout
that has none, use Source Code Mode, which always shows the text as written. <kbd>Backspace</kbd> at
the start of the title, or of the body of a callout without a title, removes the tag and leaves a
plain quote.

Callouts can be nested and can sit in lists. Exports show them too: see [Export](export.md#callouts).

## Folding

Fold a section to see the outline of a long document, or a long code block to see what is around
it. Folding only changes what you see: the file stays as it is, the document is not marked as
changed, and there is nothing to undo.

- **A section** is a heading and everything after it up to the next heading of the same or a
  higher level. Point at a heading and a chevron shows in the margin to its left; click it to fold
  the section. A folded heading keeps its chevron, pointing right; click it again to unfold.
  Headings inside a quote, a list or a block have no chevron and fold with their section.
- **A code block** of more than one line folds to its first line, with a note saying how many lines
  are hidden. Its chevron is beside the first line.
- **View → Folding** has **Fold** and **Unfold** for the section or code block around the caret,
  **Fold All Sections** and **Unfold All**. Their shortcuts are in
  [Keyboard shortcuts](shortcuts.md#view-and-go).
- **Folded content opens when you need it**: moving the caret into it, a search hit inside it, a
  click in the outline or a link to a heading inside it unfolds what hides it. Folding a section
  that holds the caret moves the caret to the end of the heading, so you never type out of sight.
- **In Source Code Mode** the same folds hide the same lines, and the same chevrons show in the
  narrow space left of the text while the pointer is over the editor.
- Folds are kept for each document while Markise runs: open another file and come back, and they
  are as you left them. When Markise reopens your last session, the document in front gets its folds
  back too. Edits move them with the text; a heading you rewrite as text loses its fold.

## Tables

**Paragraph → Table → Insert Table…** (<kbd>Opt+Cmd+T</kbd>, <kbd>Ctrl+Shift+T</kbd> on Windows
and Linux) asks for the size: point at the grid to pick up to 6 columns and 9 rows, or type the
numbers for a larger table, then press <kbd>Enter</kbd> or click **Insert** (<kbd>Esc</kbd>
cancels). The size counts the rows below the header; a header row is always added. The new table
goes after the block the caret is in (inside a list item or quote, it stays there), and the caret
waits in the first header cell. The same command is in the toolbar's **More** menu and in the
document's context menu. Undo removes the whole table in one step.

Click into a cell and type; <kbd>Tab</kbd> moves to the next cell, empty cells included.
**Paragraph → Table** also adds and deletes rows and columns, moves them, and aligns a column.
A new row or column starts empty, with the caret in it, ready for typing. **Add Row Below** is
<kbd>Cmd+Enter</kbd> (<kbd>Ctrl+Enter</kbd>).

## Between blocks

To write a paragraph between two blocks that sit next to each other without one — two tables,
a table and a code block, a formula, a diagram, an image, a horizontal line, an HTML block, or
the end of a quote or list — click in the space between them, or press <kbd>↓</kbd> on the last
line of the first block or <kbd>↑</kbd> on the first line of the second (<kbd>←</kbd> and
<kbd>→</kbd> stop there too). The caret waits on an empty line; nothing is written to the file
until you type, and moving away leaves the file unchanged. <kbd>Enter</kbd> at the end of a
table's last row also goes there. What you type becomes a paragraph of its own, with blank
lines around it so neither neighbour takes it in.

## Code blocks

Fenced code blocks (three backticks and a language name) are syntax-highlighted. Click the
language label to change the language, or the copy button to copy the code. **View → Highlight
Code** turns highlighting off for the session.

**Paragraph → Code Block** (<kbd>Opt+Cmd+C</kbd>, <kbd>Ctrl+Shift+K</kbd> on Windows and Linux)
turns the paragraph at the caret into a code block, or the selected lines (whole lines, across
blocks) into one. On an empty paragraph it makes an empty block and opens its language field:
type the language, then <kbd>Enter</kbd> to write the code. In a list item or a quote the block
stays inside it. Text with backtick fence lines gets a fence of tildes, so it stays inside. The
same command in a code block turns it back into paragraphs. **Paragraph → Math Block** does the
same with a `$$` formula block (when math blocks are on in Preferences → Markdown); a line of
just `$$` cannot go inside one. Both are in the toolbar's More menu and the Command Palette,
work in Source Code Mode too, and undo in one step. They are not available in a heading, a
table, an HTML block, the front matter, after a task box, or to turn indented code (four
spaces) back into text. A block is not turned back into text when one of its lines would then
start another block (a fence, `$$`, an HTML tag), since that block could take in the rest of the
document.

## Links

Links open with <kbd>Cmd</kbd>-click (<kbd>Ctrl</kbd>-click on Windows and Linux), so a plain
click can place the caret inside the link text. Links between notes in a folder are covered in
[Folders and vaults](folders-and-vaults.md).

## Images

In the rendered view an image shows at its own size at most, within the column and 400 points high, scaled with the window's zoom. The file, the Markdown and exports stay as they are, and a double click or the expand button shows the image whole.

An image can also be written by file name alone, as an embed: `![[photo.png]]`. Markise looks for
that name in the opened folder the way it finds a wikilink's target (any subfolder; with several
files of that name, the one nearest the note), and otherwise next to the note. Text after a `|`
sets the size in pixels, shown as points: `![[photo.png|300]]` is 300 wide, `![[photo.png|300x200]]`
fits within 300 by 200, its proportions kept. An embed may be larger than the picture's own size,
but never wider than the column or higher than 400 points. Any other text after the `|` is the
image's description. Images with the extensions bmp, gif, jpeg, jpg, png and webp are
embedded this way; an embed of a note (`![[note]]`) or of any other file is shown as a link to it.
The text of an embed is never rewritten.

Paste an image (for example a screenshot) or drag image files into a document. Markise copies
the image into a folder next to the note — `assets` by default — and inserts a Markdown image
with a relative path. Pasted image data is saved as `Pasted image <date and time>.png`.

- Dropping other files inserts a link to them; whether they are copied too is a preference.
- Pasting an image URL inserts it as an image.
- Undo removes the inserted Markdown but never deletes the copied file.
- In a document that has never been saved, images go to Markise's own app-data folder
  (`user-images`, next to the settings file) and are linked with absolute paths.
- Limits: 50 MiB per file; clipboard images up to 100 megapixels.

To look at an image closely, open it in a full-window view: double-click it, or hover it and
press the expand button in its corner. It opens fitted to the window, at its full resolution
even if the document shows a reduced copy. The mouse wheel or a pinch zooms around the pointer,
dragging pans, and <kbd>+</kbd>, <kbd>-</kbd> and <kbd>0</kbd> zoom in, zoom out and fit it again.
<kbd>Esc</kbd> or a click outside the image closes the view. A single click still places the
caret, and <kbd>Cmd</kbd>/<kbd>Ctrl</kbd>+click on an image inside a link still follows the link.

To change an image, hover it. **Replace…** opens the image picker and changes only the path: the
description and the title stay, and an image from anywhere, a web address included, can be
replaced. **Edit…** opens a small window with the
description and the path as written. Each is one undo step, and undo never deletes a copied file.
A reference image (`![text][label]`) has its path in the definition, so it has neither button, nor
does an embed (`![[photo.png]]`), whose name is edited as text; a
picture in a block's native view belongs to the block's form; and comments shown as No Markup or
Original leave the document read-only.

The image picker shows thumbnails of the images in the document's folder and its subfolders, the
nearest first, up to 2000 images and six levels down; a note says when there are more. Type to
search by name, use the arrow keys and <kbd>Return</kbd> or double-click to choose, <kbd>Esc</kbd>
to close. The current image is selected, and a dot marks images the document already uses. An image
in the folder is linked where it is. **Browse…** opens the system's file dialog, and a file dropped
on the window is added to the list; both go by the same rules as a drop. A document that has never
been saved has no folder, so it goes straight to the file dialog. A block's form uses the same
picker for **Choose file**.

Where images go is set in **Preferences → Files & Images**; see
[Settings](settings.md#files-and-images). In an Obsidian vault, the vault's attachment folder is
used when it is set.

## Find and replace

| Command | macOS | Windows and Linux |
|---|---|---|
| Find… | <kbd>Cmd+F</kbd> | <kbd>Ctrl+F</kbd> |
| Find Next / Find Previous | <kbd>Cmd+G</kbd> / <kbd>Shift+Cmd+G</kbd> | <kbd>F3</kbd> / <kbd>Shift+F3</kbd> |
| Find and Replace… | <kbd>Alt+Cmd+F</kbd> | <kbd>Ctrl+H</kbd> |
| Replace Next | <kbd>Alt+Cmd+E</kbd> | <kbd>Ctrl+Alt+E</kbd> |

The find bar has toggles for **Match case** (Aa), **Whole word** and **regular expressions**
(.*). With regular expressions, the replacement can use captured groups as `$1` or `${name}`;
write `$$` for a literal dollar sign. **Replace All** is one undo step, and the bar offers
**Undo Replace All** right after it.

Find searches the Markdown source of the current document in every view, link addresses
included; a match hidden by formatting can be shown with **Show in Source**. Other files are not
searched: search across a folder is not available in the beta.

## Copy and paste

Copy and cut put the Markdown source of the selection on the clipboard. Paste inserts text as
plain text; rich text copied from other applications is not converted to Markdown yet.

## Typing helpers

**Preferences → Editor** controls auto-pairing of brackets and quotes (on by default),
auto-pairing of Markdown markers, and smart punctuation (curly quotes, dashes), which is off by
default. See [Settings](settings.md#editor).

## Languages, scripts and input

The document's text is shaped and drawn with the fonts of the theme, in every view:

- **Bold and italic** use the font's own bold and italic faces, matched by weight and style.
  A font that has no such face is drawn heavier or slanted instead.
- **Ligatures and kerning** of the font are applied, so a programming font's ligatures show in
  code blocks too.
- **Any script.** Arabic, Hebrew, Devanagari, Thai, Korean, Georgian and other scripts are
  shaped as the script needs. A character the theme's font lacks is taken from an installed
  font that has it; **Preferences → Appearance → Font & size** chooses the fonts for Cyrillic,
  Greek and CJK text (see [Themes](themes.md#fonts-and-size)).
- **Right-to-left text.** A paragraph in Arabic or Hebrew runs from right to left, and a line
  that mixes directions shows each part in its own direction; the caret and the selection
  follow. The arrow keys move through the text in the order it is written (logical order), not
  across the screen.
- **Emoji** are drawn in colour from the system's colour emoji font (COLRv1 fonts included).
  To draw them in the text colour instead, add `"monocolorEmoji": true` to the
  [settings file](settings.md#the-settings-file).
- **Whole characters.** The caret steps over a character as you see it: a letter with combining
  accents, a flag or an emoji sequence (a family, a skin tone) is one step.

**Input methods.** With an input method (Japanese, Chinese, Korean and others) the text being
composed is shown in place in the document, underlined, and the candidate window opens at the
caret. Committing it is one undo step; switching the view or leaving the window cancels it. In
Source Code Mode the composition is not shown inline yet.

**Screen readers.** In the rendered view (and the rendered side of Side by Side), VoiceOver on
macOS, and screen readers on Windows and Linux through the same accessibility interface, can
read the document's text with its headings, paragraphs, list
items, quotes, code, tables and links; they follow the caret and the selection as you edit, and
can move the caret or select text themselves. Tags are read as their text, and task boxes as
checkboxes with their state, which can be toggled. Limits: a reader moving on its own past what
is on screen (as "read all" does) stops at the end of the visible part until the caret moves or
the page scrolls; list numbers and bullets, callout titles and images' descriptions are not
read; bold, italic or code formatting is not announced; and Source Code Mode's editor does not
offer screen readers this view of the document yet.

The sidebar, menus and dialogs draw their text more simply: right-to-left names and complex
scripts may not be shaped correctly there yet.

## Spelling

Misspelled words get a red wavy underline, in the rendered view and in Source Code Mode. The word
you are typing is checked once you leave it. Right-click an underlined word for:

- up to six **suggestions** — choosing one replaces the word (one step to undo);
- **Add to Dictionary** — the word is never flagged again, in any document. Markise keeps these
  words in its own list, `dictionary.txt` next to `settings.json`, one word per line; you can edit
  that file by hand;
- **Ignore** — the word is not flagged again until you quit Markise.

Only prose is checked: code, math, web addresses, links' targets, wikilinks, tags, HTML tags,
front matter and Markdown markers are not. Numbers, words with digits or `_`, words in capitals
only (acronyms) and words like `iPhone` are skipped.

**Dictionaries.** Markise uses your system's spell checker and its dictionaries: on macOS the
system's languages, on Windows the installed language packs, on Linux the Hunspell dictionaries in
`/usr/share/hunspell` and the other usual folders (for example the `hunspell-en-us` package) or in
`$DICPATH` (in UTF-8 or an older encoding such as KOI8-R). Markise ships no dictionaries; a
language with no dictionary on your system is not checked. A dictionary is loaded only when a
word in its alphabet is on screen.

**Languages.** Each word is checked in a language written in its alphabet, so notes that mix
languages — Russian and English in one paragraph — need no setup:

- Latin letters: your system's language if it is written in Latin letters (one of your preferred
  languages in the system settings), else English;
- Cyrillic: your system's Cyrillic language (Ukrainian, Bulgarian, Serbian…) if you have one
  among your preferred languages, else Russian;
- Greek, Arabic, Hebrew, Georgian, Armenian, Devanagari, Korean and other alphabets: the first of
  your preferred languages written in it, else its main language (Greek, Arabic, Hebrew…).

The front matter `lang` (`lang: de`, `lang: en-GB`, `lang: uk`) sets the language of the words in
its alphabet; words in other alphabets are still checked as above. If that language has no
dictionary on your system, the words in its alphabet are not checked. An alphabet with no
dictionary on your system is not checked, and Chinese, Japanese and Thai are never checked.
Suggestions come from the word's own language. Words of another language in the same alphabet —
a German word in an English sentence — are flagged.

Turn spelling off in **Preferences → Editor → Check spelling as you type**.
