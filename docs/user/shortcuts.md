# Keyboard shortcuts

**Help → Keyboard Shortcuts** (<kbd>Shift+Cmd+/</kbd>, that is <kbd>Cmd+?</kbd>; on Windows and
Linux <kbd>Ctrl+Shift+/</kbd>) lists every shortcut that is in effect on your system, including
your own changes. Its search field finds commands by name, key or common alias ("bold" finds
Strong).

**View → Command Palette…** (<kbd>Shift+Cmd+P</kbd>; on Windows and Linux <kbd>Ctrl+Shift+P</kbd>)
runs menu commands from the keyboard (all but the files of **Open Recent**, which Quick Open
finds, and the palette itself). Type a few letters of its name — they need not be next to
each other — then pick it with the arrow keys and press <kbd>Enter</kbd>. Each command shows its
menu and its shortcut; commands that cannot run right now are greyed out. The commands you ran
last (since Markise started) are listed first. Typing <kbd>&gt;</kbd> in Quick Open switches to
the palette, and deleting the <kbd>&gt;</kbd> switches back.

The search also finds a name typed in Cyrillic: `линк` finds Link, and a name typed with the
Russian keyboard layout on (`ыекщтп` for "strong") finds the command too. Quick Open finds file
names the same way.

The tables below list the default keys. A dash means the command has no default key; it is
still in the menu.

## File

| Command | macOS | Windows and Linux |
|---|---|---|
| New | Cmd+N | Ctrl+N |
| Open… | Cmd+O | Ctrl+O |
| Open Folder… | Shift+Cmd+O | Ctrl+Shift+O |
| Quick Open… | Cmd+P | Ctrl+P |
| Save | Cmd+S | Ctrl+S |
| Save As… | Shift+Cmd+S | Ctrl+Shift+S |
| Close | Cmd+W | Ctrl+W |
| Preferences… | Cmd+, | Ctrl+, |

## Edit

| Command | macOS | Windows and Linux |
|---|---|---|
| Undo | Cmd+Z | Ctrl+Z |
| Redo | Shift+Cmd+Z | Ctrl+Shift+Z or Ctrl+Y |
| Cut, Copy, Paste | Cmd+X, Cmd+C, Cmd+V | Ctrl+X, Ctrl+C, Ctrl+V |
| Select All | Cmd+A | Ctrl+A |
| Select Word | Cmd+D | Ctrl+D |
| Select Line / Sentence | Cmd+L | Ctrl+L |
| Select Styled Scope | Cmd+E | Ctrl+E |
| Select Paragraph / Block | Alt+Cmd+P | Ctrl+Alt+P |
| Delete Word | Shift+Cmd+D | Ctrl+Shift+D |
| Delete Line / Sentence | Shift+Alt+Cmd+L | Ctrl+Alt+Shift+L |
| Delete Styled Scope | Shift+Alt+Cmd+E | Ctrl+Alt+Shift+E |
| Delete Paragraph / Block | Shift+Alt+Cmd+P | Ctrl+Alt+Shift+P |
| Move Row Up / Down (the current block) | Alt+↑ / Alt+↓ | Alt+↑ / Alt+↓ |
| Open Line | Ctrl+O | — |
| Add Comment | Alt+Cmd+M | Ctrl+Alt+M |

## Find

| Command | macOS | Windows and Linux |
|---|---|---|
| Find… | Cmd+F | Ctrl+F |
| Find Next | Cmd+G | F3 |
| Find Previous | Shift+Cmd+G | Shift+F3 |
| Find and Replace… | Alt+Cmd+F | Ctrl+H |
| Replace Next | Alt+Cmd+E | Ctrl+Alt+E |

## Paragraph

| Command | macOS | Windows and Linux |
|---|---|---|
| Heading 1 … Heading 6 | Cmd+1 … Cmd+6 | Ctrl+1 … Ctrl+6 |
| Paragraph | Cmd+0 | Ctrl+0 |
| Increase / Decrease Heading Level | Cmd+= / Cmd+- | Ctrl+= / Ctrl+- |
| Quote | Alt+Cmd+Q | Ctrl+Shift+Q |
| Code Block | Alt+Cmd+C | Ctrl+Shift+K |
| Math Block | — | — |
| Ordered List | Alt+Cmd+O | Ctrl+Shift+[ |
| Unordered List | Alt+Cmd+U | Ctrl+Shift+] |
| Task List | Alt+Cmd+X | Ctrl+Alt+X |
| Toggle Task Status | Ctrl+X | — |
| Indent / Outdent | Cmd+] / Cmd+[ | Ctrl+] / Ctrl+[ |
| Horizontal Line | Alt+Cmd+- | Ctrl+Alt+- |

### Table (Paragraph → Table)

| Command | macOS | Windows and Linux |
|---|---|---|
| Add Row Below | Cmd+Enter | Ctrl+Enter |
| Delete Row | Shift+Cmd+Backspace | Ctrl+Shift+Backspace |
| Move Table Row Up / Down | Ctrl+Cmd+↑ / ↓ | Ctrl+Alt+↑ / ↓ |
| Move Table Column Left / Right | Ctrl+Cmd+← / → | Ctrl+Alt+← / → |

Add Row Above, Add Column Before and After, Delete Column and the column alignments have no
default key.

## Blocks

Delete Block works on any block. The other block commands need a block package in use, and the section commands a document with [sections](blocks.md#sections). See [Blocks](blocks.md).

| Command | macOS | Windows and Linux |
|---|---|---|
| Insert Block… (or `/` on an empty line) | Alt+Cmd+B | Ctrl+Alt+B |
| Edit Block… | Shift+Cmd+E | Ctrl+Shift+E |
| Move Block Up / Down | Alt+Cmd+↑ / ↓ | Ctrl+Shift+↑ / ↓ |
| Delete Block | Alt+Cmd+⌫ | Ctrl+Shift+Delete |
| Move Section Up / Down | Shift+Alt+Cmd+↑ / ↓ | Ctrl+Shift+Alt+↑ / ↓ |
| A section's menu, on its row in the outline | Shift+F10 | Shift+F10 |
| Delete Section | Shift+Alt+Cmd+⌫ | Ctrl+Shift+Alt+Backspace |
| Switch This Block's View | Shift+Cmd+M | Ctrl+Shift+M |
| Switch All Blocks' Views | Shift+Alt+Cmd+M | Ctrl+Shift+Alt+M |
| Read Mode | Shift+Alt+Cmd+Y | Ctrl+Shift+Alt+Y |

### Inside a block

In a block's native view.

| Key | Where | What it does |
|---|---|---|
| Tab / Shift+Tab | any field | next / previous field |
| Return | a list item or answer | what follows the caret goes to a new item after it |
| Return | an empty last item | removes it, and the caret stays at the end of the one before |
| Return | a heading | next field |
| Return | text, a quote | new paragraph |
| Shift+Return | text, a quote | line break in the paragraph |
| Backspace, Delete | an empty item | removes it, unless it is the only one |
| Backspace | between two paragraphs of one text field | joins them |
| Esc | while dragging a block | cancels the drag |

### The block library

| Key | What it does |
|---|---|
| ↑ / ↓ | previous / next row |
| Return | inserts the row; with no row matching, closes and types what you typed |
| / | right after the first `/`: closes and types one `/` |
| Esc, or Backspace with nothing typed | closes |

### The block form

While the keyboard is in the form. Other document commands wait until it closes.

| Command | macOS | Windows and Linux |
|---|---|---|
| Save the form | Cmd+Return or Cmd+S | Ctrl+Enter or Ctrl+S |
| Cancel | Esc or Cmd+W | Esc or Ctrl+W |
| Move a row up / down | Alt+↑ / Alt+↓ | Alt+↑ / Alt+↓ |

### The image picker

| Key | What it does |
|---|---|
| Arrow keys | move through the images |
| Return | uses the selected image |
| Esc | closes |

## Format

| Command | macOS | Windows and Linux |
|---|---|---|
| Strong | Cmd+B | Ctrl+B |
| Emphasis | Cmd+I | Ctrl+I |
| Underline | Cmd+U | Ctrl+U |
| Code | Ctrl+&#96; | Ctrl+Shift+&#96; |
| Strike | Ctrl+Shift+&#96; | Alt+Shift+5 |
| Highlight | Shift+Cmd+H | Ctrl+Shift+H |
| Inline Math | Ctrl+M | — |
| Comment | Ctrl+- | — |
| Hyperlink | Cmd+K | Ctrl+K |
| Image | Ctrl+Cmd+I | Ctrl+Shift+I |
| Clear Format | Cmd+\\ | Ctrl+\\ |

## View and Go

| Command | macOS | Windows and Linux |
|---|---|---|
| Command Palette… | Shift+Cmd+P | Ctrl+Shift+P |
| Source Code Mode | Cmd+/ | Ctrl+/ |
| Side by Side | Ctrl+Cmd+/ | Ctrl+Alt+/ |
| Toggle Sidebar | Shift+Cmd+L | Ctrl+Shift+L |
| Focus Mode (Esc also leaves it) | Shift+Cmd+J | Ctrl+Shift+J |
| Zoom In / Zoom Out | Shift+Cmd+= / Shift+Cmd+- | Ctrl+Shift+= / Ctrl+Shift+- |
| Actual Size | Shift+Cmd+0 | Ctrl+Shift+0 |
| Fold (section or code block at the caret) | Alt+Cmd+[ | Ctrl+Shift+F |
| Unfold | Alt+Cmd+] | Ctrl+Shift+G |
| Fold All Sections | Ctrl+Alt+Cmd+[ | Ctrl+Shift+A |
| Unfold All | Ctrl+Alt+Cmd+] | Ctrl+Shift+Y |
| Full Screen | Ctrl+Cmd+F | F11 |
| Back / Forward | Alt+Cmd+← / Alt+Cmd+→ | Alt+← / Alt+→ |
| Keyboard Shortcuts | Shift+Cmd+/ | Ctrl+Shift+/ |

## Moving and selecting

| Action | macOS | Windows and Linux |
|---|---|---|
| Word left / right | Alt+← / Alt+→ | Ctrl+← / Ctrl+→ |
| Line start / end | Cmd+← / Cmd+→, Home / End, Ctrl+A / Ctrl+E | Home / End |
| Document start / end | Cmd+↑ / Cmd+↓ | Ctrl+Home / Ctrl+End |
| Page up / down | Page Up / Page Down | Page Up / Page Down |
| Delete word backward / forward | Alt+Backspace / Alt+Delete | Ctrl+Backspace / Ctrl+Delete |
| Delete forward | Delete, Ctrl+D | Delete |
| Delete to line start | Cmd+Backspace | — |
| Line break inside a paragraph | Shift+Return | Shift+Enter |

Every movement key with <kbd>Shift</kbd> extends the selection, except the macOS
<kbd>Ctrl+A</kbd> and <kbd>Ctrl+E</kbd>.

## Shortcuts by view

In Source Code Mode, and in the source pane of Side by Side, the **Format** and **Paragraph**
commands are not available; typing, undo, selection and movement keys work as usual. Pressing
the Source Code Mode shortcut in Side by Side switches to the full source view.

## Change a shortcut

There is no shortcut editor yet. Add a `"keyBinding"` object to `settings.json` (see
[Settings](settings.md#the-settings-file)) that maps a command's name or id to a key, and
restart Markise:

```json
{
  "keyBinding": {
    "Strong": "Ctrl+Shift+K",
    "Toggle Task Status": ""
  }
}
```

- The command loses its default key; an empty string removes the key altogether.
- If two commands get the same key, the later entry wins. A key given to an editing command
  also takes it away from a window command that has it by default.
- Unknown command names, keys that cannot be read, and system keys are ignored. Reserved on
  macOS: Cmd+H, Alt+Cmd+H, Cmd+M, Cmd+Q, Cmd+,, Cmd+Tab, Cmd+&#96; and Cmd+Space; on Windows and
  Linux: Alt+F4 and Alt+Tab.
- Editing, formatting, paragraph, table and find commands can be changed this way, and New,
  Open…, Save, Save As…, Source Code Mode and Toggle Sidebar. The other window commands keep
  their keys for now: Quick Open, Command Palette, Open Folder, Close, Preferences, Cut, Copy
  and Paste, the block and section commands, Side by Side, Focus Mode, the folding commands,
  zoom, Full Screen, Back and Forward, and Keyboard Shortcuts.

**Preferences → General → Custom key bindings** shows the changes in effect.
