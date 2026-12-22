# 4. Using the TUI

[Manual index](../MANUAL.md) · previous: [3. The defaults](03-defaults.md) · next: [5. Vim mode](05-vim.md)

![The default screen](../screen-chat.png)

## The screen

With the default layout the screen has four parts, top to bottom:

| part | pane id | what it shows |
|---|---|---|
| status line | `header` | segments from `h.api.ui.status` (the defaults: "clanker", the model, tools on/off, the conversation) |
| conversations | `chats` | one or more conversation panes side by side (`/split`); each has a border with the conversation's name and status glyph |
| input | `input` | the draft, attachment chips above it, and a placeholder when empty |
| footer | `footer` | the mode badge, key hints, notifications and the spinner |

Messages are rendered as Markdown (headings, lists, emphasis, quotes, tables,
fenced code in a box with its language). Tool calls show as `↳ name args`
with the first `ui.tool_preview_lines` lines of the result (default 6).
Hosted tools that the provider ran on its own servers (`web_search`,
`x_search`, xAI `x_keyword_search`, ...) show as `◆ server · name (query) ·
status` in the `server_tool` colour, separate from local tool calls; see
[Seeing and customising server-side tool calls](02-providers.md#seeing-and-customising-server-side-tool-calls).
Notes from the config (`run:note`) appear as dimmed lines.

Layouts can rearrange, hide or add to all of this
([10. Layouts and panes](10-layouts-and-panes.md)).

## The standard editor (the default)

These keys are built into the editor. Everything else (F-keys, Ctrl+P,
Ctrl+O, ...) is a mapping from the defaults and can be changed
([7. Keymaps](07-keymaps.md)).

| key | action |
|---|---|
| Enter | send the draft (or run the `/command`) |
| Alt+Enter, Shift+Enter, Ctrl+J | new line |
| Left/Right, Home/End | move in the draft |
| Ctrl+A / Ctrl+E | start / end of the line |
| Ctrl+D | delete the character under the cursor; on an empty draft, quit |
| Ctrl+U / Ctrl+W | delete to the start of the line / the word before the cursor |
| Backspace | delete; on an empty draft, remove the newest attachment chip |
| Up / Down | move between lines; on the first/last line, walk the input history |
| PgUp / PgDn | scroll the conversation |
| mouse wheel | scroll the conversation (`--no-mouse` turns mouse capture off so the terminal can select text) |
| Esc | interrupt the reply (a default mapping: action `interrupt`) |
| Ctrl+C | close an open popup, else clear the draft, else interrupt a running reply; pressed twice within 1.5 s, quit |
| Tab / Shift+Tab | in the command menu, move between suggestions |
| `//text` | send a message that starts with `/` (`/text`) |

The draft grows up to `ui.input_max_rows` rows (default 8) and then
scrolls.

## Commands, completion and the palette

Typing `/` opens a menu of commands that narrows as you type; Tab completes
the command and then its arguments (`/theme ` + Tab lists themes). Enter runs
the command. An unknown command is reported ("unknown command /x (Ctrl+P
lists commands)"). Commands are defined in Lua with `h.api.ui.command`
([3. The defaults](03-defaults.md#commands) lists the default ones).

**Ctrl+P** (action `palette`) opens the command palette: every command
(except those defined with `palette = false`) with its description, filtered
as you type.

## Pickers, the viewer and help

Pickers (model, conversations, themes, layouts, attachments, schedules, and
any you open with `h.api.ui.pick`) share these keys:

| key | in a picker |
|---|---|
| Up / Down, Tab | move (wrapping) |
| typing / Backspace | filter / edit the filter |
| PgUp / PgDn | move a page |
| Enter | choose |
| Del | delete the item (only when the picker has `on_delete`, e.g. conversations, schedules, attachments) |
| Esc | cancel (the theme picker restores the theme it previewed) |

The **viewer** (`h.api.ui.view`, attachment previews) is read-only: `j`/`k`
or the arrows scroll, `b`/`f`/Space page, `g`/`G` top/bottom, `y` yanks the
text and closes, `q`, Esc or Enter close.

**F1** (`/help`) shows every key of the current editor, the mappings with a
description, and every command; the arrows and PgUp/PgDn scroll it, any
other key closes it. `<leader>?` in vim mode (action `keymaps`) shows only
the mappings of the current mode.

## Notifications and the status line

`h.api.ui.notify(text, level)` flashes a message in the footer (`info`,
`warn` or `error`, coloured with the theme's `success`/`warning`/`error`
roles). The status line is whatever the config last set with
`h.api.ui.status(segments)`.

## Conversations (sessions)

Every conversation is a **run**, saved as you go in
`<data>/runs/<id>/conversation.jsonl`. With the defaults:

- the first message starts a new conversation, named after that message
  (`/rename` changes it);
- `/new` (Ctrl+N) or `/clear` starts a fresh one in the same pane; the old
  one stays saved;
- `/sessions` or F3 (Ctrl+R) opens the list: Enter resumes, Del deletes;
  `/resume name-or-id` opens one directly (a prefix of the id or a part of
  the name works), `/delete` deletes one;
- `clanker --resume <id>` (or `-r`) opens one at startup;
  `clanker --list-runs` lists them; `clanker replay <id>` prints one.

When you quit, the TUI prints `Conversation: <name> (resume with: clanker
--resume <id>)`.

## Split panes and parallel conversations

`/split` opens a second conversation next to the first. Each pane is its own
run with its own chat loop, so both can stream at once.

![Two conversations streaming at once](../screen-parallel.png)

- Alt+Left / Alt+Right (actions `prev_pane`/`next_pane`, also `gt`/`gT` in
  vim normal mode) move between conversation panes; what you type goes to the
  focused one.
- `/close` closes the focused conversation pane (the conversation stays
  saved).
- F6 / Shift+F6 (`focus_next`/`focus_prev`) cycle the keyboard through the
  input, the transcript and focusable custom panes.

## Background runs

A conversation keeps running when it is not on screen: if you switch away
(`/resume`, `/new`) while a reply streams, or a schedule wakes a
conversation that is not shown, it finishes in the background. When a
conversation that is not in front finishes a reply, the defaults show
"“name” finished — /resume to view" (turn this off with
`setup{ background_notice = false }`, or replace `M.on_run_finished`).
`/sessions` marks running conversations with `⟳ running` and live ones with
`●`.

## Attachments

Large pastes and files become **attachment chips** above the input instead of
flooding the draft:

- a bracketed paste longer than `attach.paste_threshold` characters (2000)
  or with more than `attach.paste_lines` lines (40) becomes a chip named
  "Pasted text";
- `/attachments` (Alt+A, `<leader>a` in vim) lists the pending chips:
  Enter previews, Del removes; `/attachments clear` removes all;
- Alt+V previews the newest chip, Alt+X (`<leader>x`) removes it, Backspace
  on an empty draft removes it too;
- Enter sends the draft with every chip (an empty draft with chips is
  fine); in the transcript, `go` opens the attachment of the message under
  the cursor.

What the model receives and how to attach files from your config is in
[15. Attachments and context](15-attachments-and-context.md).

## Interrupting

Esc (standard editor), Esc in vim normal mode, or Ctrl+C interrupts the
focused conversation (the same as `run:cancel()`): the stream stops and the
partial reply is kept and marked interrupted; a tool call in flight is told
to stop and gets `cancel.grace_ms` (2 s) to finish and report what it did,
then it is recorded as interrupted with the outcome it reported (`unknown`
if it reported nothing). The next turn sees what happened, and the
conversation is ready for the next message. Details:
[11. Runs, loops and models](11-runs-and-models.md#stopping-and-cancelling).

## Terminal notes

- Colours: Clanker uses 24-bit colour when the terminal supports it.
  `NO_COLOR=1` turns colours off (a monochrome theme).
- `glyphs = "ascii"` replaces box drawing, spinners and markers with ASCII
  ([8. Options](08-options.md)).
- Copying: yanks go to the system clipboard with OSC 52 (works over SSH and
  in tmux with `set -g set-clipboard on`); `--no-mouse` lets the terminal
  select text with the mouse.
- On exit (or a crash) the terminal is restored.
