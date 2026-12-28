# FAQ and troubleshooting

## Known limitations

The beta covers everyday writing, but some things are not there yet:

- **Signing:** the macOS and Windows builds are not code-signed; macOS builds are not notarized
  ([Getting started](getting-started.md#install)).
- **Documents and files:** one document per window, no tabs; no full-text search across a folder
  (search by tag works); links are not updated when a file is renamed.
- **Two windows:** with two Markise windows open, one can overwrite preferences changed in the
  other.
- **Network drives:** an unavailable network drive in the recent files can delay crash recovery
  at start.
- **Editing:** paste inserts plain text (rich text is not converted to Markdown); in Source Code
  Mode the text being composed with an input method (IME) is not shown inline until it is
  committed, and real input methods were not fully checked by hand; a code fence typed in a
  compact `>- ` item may leave the item; typing in a single line of several megabytes is slow; the
  arrow keys move through right-to-left text in logical order; the spell
  checker has no grammar checking and checks one language per alphabet (a German word in an
  English sentence is flagged; [Editing → Spelling](editing.md#spelling)).
- **Wikilinks:** note embeds (`![[note]]`, shown as a link) and block references (`#^id`) are
  not supported; image embeds (`![[photo.png]]`) are.
- **Diagrams:** of the Mermaid diagram types, only flowcharts and sequence diagrams are drawn.
- **Export:** no export settings; PDF and PNG show math and diagrams as source text and use
  local images only; the Pandoc path cannot be set by hand ([Export](export.md#limitations-in-the-beta)).
- **Screen readers:** reading on past the visible part without moving the caret stops at its
  end; list numbers, callout titles, image descriptions and text formatting are not read;
  screen readers on Windows and Linux have not been checked by hand
  ([Editing](editing.md#languages-scripts-and-input)).
- **Folders:** backlinks list linked mentions only, not a note's name in plain text; tags and
  backlinks are read from saved files, not while you type
  ([Folders and vaults](folders-and-vaults.md#backlinks)).
- **Themes:** a subset of CSS; fonts at web addresses are not downloaded (a theme's own font
  files are loaded) ([Themes](themes.md#what-compatible-means)).
- **Shortcuts:** changed in `settings.json` only; window commands such as Quick Open, the
  Command Palette, Close, Focus Mode, folding, zoom and the block commands cannot be rebound
  yet (New, Open, Save, Source Code Mode and Toggle Sidebar can)
  ([Keyboard shortcuts](shortcuts.md#change-a-shortcut)).
- **Updates:** Markise tells you about a new version but never installs it.
- **Linux:** no Flatpak and no apt repository. The AppImage and the `.deb` package are
  published since 0.1.0-beta.2 (0.1.0-beta.1 was a tarball only).

## Is Markise free? Where is the source?

Markise is free and open source, dual-licensed under MIT or Apache-2.0. The source, issues and
releases are on [GitHub](https://github.com/adjioev/markise).

## Does Markise change my files?

Only when you edit and save. Opening a file and saving it without edits writes it back byte for
byte. Markise stores nothing inside your notes folder except what you create there (notes, pasted
images), and never writes into an Obsidian vault's `.obsidian/` folder.

## Can I use Markise and Obsidian on the same vault?

Yes. Markise reads the vault's link and attachment settings and leaves everything else alone;
see [Folders and vaults](folders-and-vaults.md#obsidian-vaults). Obsidian plugins, canvases and
embeds are not supported in Markise.

## Installation troubleshooting

### macOS says Markise is damaged or cannot be opened

First follow the **Open Anyway** steps in [Getting started](getting-started.md#macos). If macOS
still refuses — for example it reports that the app "is damaged" and offers no **Open Anyway**
button — the download's quarantine flag can be removed in Terminal. Do this only for a copy you
downloaded from the [official releases page](https://github.com/adjioev/markise/releases)
(ideally after checking it against `SHA256SUMS`):

```sh
xattr -dr com.apple.quarantine /Applications/Markise.app
```

### Windows: SmartScreen blocks the app

Click **More info**, then **Run anyway**. If there is no **Run anyway** button, your
organisation's policy may block unsigned programs; ask your administrator.

### Windows or Linux: the window does not open or stays blank

Markise needs a graphics driver with OpenGL 3 (or OpenGL ES 3 on Linux). Update the graphics
driver, then start Markise from a terminal (`markise.exe FILE.md` or `./markise FILE.md`) to see
its messages, and check the log file (below).

### Linux: missing libraries

Install the OpenGL/EGL, libxkbcommon and Wayland or X11 client libraries from your
distribution (the `.deb` package brings them in when installed with `apt install`). The build
needs glibc 2.35 or later.

### Linux: the AppImage does not start (FUSE)

Install `fuse3` (`sudo apt install fuse3` on Debian and Ubuntu), or run
`./markise-x86_64.AppImage --appimage-extract-and-run`.

## Something went wrong

### Where is the log file?

`markise.log` holds start lines, crash locations and fatal errors — never document contents:

| System | Log folder |
|---|---|
| macOS | `~/Library/Logs/Markise/` |
| Windows | `%LOCALAPPDATA%\Markise\logs\` |
| Linux | `~/.local/state/markise/logs/` (or `$XDG_STATE_HOME/markise/logs/`) |

### I lost unsaved changes after a crash

Start Markise again: the **Recover unsaved drafts** window lists the drafts it kept, also
available from **File → Recover Unsaved Drafts…**. See
[Saving and recovery](saving-and-recovery.md).

### How do I reset all settings?

Use **Reset to Defaults** in each Preferences section, or quit Markise and delete
`settings.json` ([Settings](settings.md#the-settings-file)).

## Reporting a bug

Open an issue at [github.com/adjioev/markise/issues](https://github.com/adjioev/markise/issues)
with:

1. the Markise version (**About Markise**) and your operating system and version;
2. what you did, what you expected, and what happened;
3. if possible, a small Markdown file that shows the problem — remove anything private first;
4. for a crash, the log file `markise.log`.

Ideas and feature requests are welcome there too.
