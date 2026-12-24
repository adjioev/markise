# Markise user guide

Markise is a Markdown editor for macOS, Windows and Linux. You write in the rendered page, in the
plain Markdown source, or in both side by side; the file on disk is always plain Markdown that
any other tool can read.

This guide describes the second public beta, **0.1.0-beta.2**, and what has been added since:
tags and backlinks, the command palette, spell checking, folding, focus mode and session
restore, subscript and superscript, a new text engine (theme fonts, complex scripts,
right-to-left text, colour emoji, input methods, screen readers) and more. Those additions come
with the next beta; the list is in the
[notes for the next release](https://github.com/adjioev/markise/blob/main/docs/release/next.md).
New to Markise? Start with
[Getting started](getting-started.md), then open **Help → Tutorial** in the app: a hands-on tour
in a scratch document that never touches your own files.

## Find your way

| I want to… | Read |
|---|---|
| Download, install and launch Markise | [Getting started](getting-started.md) |
| Write and format text, tables, lists and images; find and replace | [Editing](editing.md) |
| Fold sections, write in focus mode, check spelling | [Editing](editing.md#folding) |
| Write in any script or direction, use an input method or a screen reader | [Editing](editing.md#languages-scripts-and-input) |
| Open a folder or an Obsidian vault, follow and create linked notes | [Folders and vaults](folders-and-vaults.md) |
| Tag notes, see which notes link here | [Folders and vaults](folders-and-vaults.md#tags) |
| Run any command from the keyboard; look up a key or change one | [Keyboard shortcuts](shortcuts.md) |
| Change the look, use a theme's fonts, import a CSS theme | [Themes](themes.md) |
| Write formulas and diagrams | [Math and diagrams](math-and-diagrams.md) |
| Review a text with comments and suggested changes | [Comments and suggestions](comments-and-suggestions.md) |
| Write in a site's blocks with a block package | [Blocks](blocks.md) |
| Make a block package for a site | [Making block packages](block-packages.md) |
| Save as HTML, PDF, PNG, Word and more | [Export](export.md) |
| Work with very large files | [Large files](large-files.md) |
| Understand autosave, draft backups and recovery | [Saving and recovery](saving-and-recovery.md) |
| Look up a preference | [Settings](settings.md) |
| Know what goes over the network | [Updates and privacy](updates-and-privacy.md) |
| Solve a problem, report a bug | [FAQ and troubleshooting](faq.md) |

## This is a beta

The beta is meant for real use, but expect rough edges and keep backups of important files. The
most important limits, all described in the [FAQ](faq.md#known-limitations):

- The builds are not code-signed, so the first launch needs an extra step
  ([Getting started](getting-started.md)).
- One document per window, no tabs, and no search across a whole folder yet.
- PDF and PNG export show math and diagrams as source text; HTML export draws them.
- Of the Mermaid diagram types, only flowcharts and sequence diagrams are drawn.

Shortcuts in this guide are written for macOS first; on Windows and Linux most of them use
<kbd>Ctrl</kbd> where macOS uses <kbd>Cmd</kbd>. **Help → Keyboard Shortcuts** shows the exact keys
on your system.
