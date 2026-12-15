# Next release (unreleased)

Changes on `main` since 0.1.0-beta.2, collected for the next release notes. When cutting the
release, copy this into `docs/release/<version>.md` (keep the structure of
`docs/release/0.1.0-beta.2.md`) and empty this file.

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
    underlined, with the candidate window at the caret;
  - VoiceOver (and other screen readers) can read the document's text, follow the caret and
    the selection, and set the selection.

## Markdown

- Subscript `H~2~O` and superscript `x^2^` are on by default: the text is drawn lowered or
  raised and smaller, as a browser draws `<sub>` and `<sup>`. Preferences → Markdown →
  **Subscript ~text~** and **Superscript ^text^** (settings `markdown.subscript`,
  `markdown.superscript`) turn each off; switching re-parses the open document and never
  changes the file. Exports (HTML `<sub>`/`<sup>`, PDF, PNG, Pandoc) follow the settings.
- `~~text~~` stays strikethrough, also with a `~` inside (`~~old~>new~~`). Code spans, math,
  links and wikilinks keep their own `~` and `^`. In Source Code Mode the marks are dimmed.
- PDF and PNG exports draw subscripts, superscripts and footnote numbers at the browser's
  size and height.
