# 7. Keymaps and actions

[Manual index](../MANUAL.md) · previous: [6. The transcript cursor](06-transcript.md) · next: [8. Options and UI text](08-options.md)

Every key the TUI reacts to beyond typing and the built-in editor keys is a
**mapping** declared in Lua with a Neovim-style API. The defaults declare
theirs the same way, so you can change or remove any of them.

```lua
-- tested
local map = h.api.keymap.set
map("*", "<F5>", function(info) h.api.ui.notify("F5 in mode " .. info.mode .. " (" .. info.lhs .. ")") end, { desc = "hello" })
map("e", "<C-l>", "clear_input")                   -- an action, standard editor only
map("n", "<leader>p", "palette", { desc = "commands" })
map({ "n", "v" }, "<C-d>", "scroll_down_half")     -- several modes
map("i", "jk", "<Esc>")                            -- keys, not remapped
map("n", "Q", "ggdG", { remap = true })            -- keys, remapped
map("n", "<leader>w", "submit", { unique = true }) -- raises if it already exists
h.api.keymap.del("n", "Q")                         -- raises if it does not exist
map("n", "<F5>", nil)                              -- rhs nil also removes
local seen = false
for _, m in h.api.keymap.list("e") do
  -- {mode, lhs, desc, remap, action? | keys? | callback?}
  if m.lhs == "<C-l>" then seen = m.action == "clear_input" end
end
assert(seen)
```

## `h.api.keymap.set(modes, lhs, rhs, opts)`

**Modes**

| mode | long name | where it applies |
|---|---|---|
| `e` | `standard` | the standard editor (the default editor). `""` also means `e` |
| `n` | `normal` | vim normal mode |
| `i` | `insert` | vim insert mode |
| `v` (also `x`) | `visual` | vim visual, visual-line and visual-block |
| `c` | `cmdline` | the vim `:` command line |
| `t` | `transcript` | the transcript cursor ([6](06-transcript.md)), in both editors |
| `T` | `transcript_visual` | visual mode in the transcript |
| `p` | `pane` | every focused custom pane ([10](10-layouts-and-panes.md#keys-in-panes)) |
| `"pane:<mode>"` | | one custom pane mode (a pane's `mode`, default its id) |
| `*` | | every mode above except `pane:<mode>` |

Combine letters (`"nv"`, `"ntp"`) or pass a list (`{ "n", "v" }`). An
unknown mode raises at the calling line.

**Keys** use Vim notation:

- modifiers `C-` (Ctrl), `S-` (Shift), `A-` or `M-` (Alt): `<C-x>`,
  `<A-Right>`, `<S-Tab>`, `<C-S-x>`. `<C-D>` is the same as `<C-d>`, and
  `<S-a>` is `A`;
- named keys (case-insensitive): `<CR>` (`<Enter>`, `<Return>`), `<Esc>`,
  `<Tab>`, `<BS>`, `<Del>`, `<Ins>`, `<Space>`, `<Up>`, `<Down>`, `<Left>`,
  `<Right>`, `<Home>`, `<End>`, `<PageUp>`, `<PageDown>`, `<F1>`–`<F24>`,
  and for characters that are awkward to write: `<lt>` (`<`), `<gt>` (`>`),
  `<Bar>` (`|`), `<Bslash>` (`\`), `<Minus>` (`-`);
- `<leader>`: the `leader` option at the time the mapping is defined;
- plain characters, and sequences of all of these: `gt`, `<leader>ff`,
  `<C-w>w`.

**Right-hand side**

| rhs | effect |
|---|---|
| an action name (string) | runs the built-in action (table below) |
| a function | called as `fn({mode, lhs})` in a task (it may call any async API) |
| any other string | a key sequence replayed to the editor (`"<Esc>"`, `"ggdG"`) |
| `nil` | removes the mapping |

**Options**: `desc` (shown in help, which-key and the footer hints),
`remap` (replayed keys go through your mappings again; default false),
`unique` (raise if the lhs is already mapped in that mode), `action`
(`false` forces a key sequence when the string is also an action name,
`true` forces an action).

**Sequences** resolve as in Vim: while the keys typed so far are the start
of a longer mapping, the editor waits up to `timeoutlen` ms (default 1000,
0–10000), then fires the longest complete mapping or types the keys as if
unmapped. The which-key popup lists the possible continuations while it
waits (`which_key = false` turns it off). Keys that finish a vim command in
progress (a count, `d`, `"a`, `f`) are never mapped, so `f<Space>` finds a
space even with `<Space>` as the leader.

**Errors** (an unknown key, mode or action, or `unique` on an existing
mapping) raise at the calling line, so `--check-config` catches them.
Mappings belong to the config generation: a reload rebuilds them from
scratch.

## The other keymap functions

| function | returns |
|---|---|
| `h.api.keymap.del(modes, lhs)` | removes a mapping; raises if it does not exist |
| `h.api.keymap.list(modes?)` | every mapping as `{mode, lhs, desc, remap, action? \| keys? \| callback?}` (all modes by default) |
| `h.api.keymap.leader()` | the current leader in Vim notation (`"<Space>"`) |
| `h.api.keymap.actions()` | the built-in actions, `{name, description}` (same as `h.api.ui.actions()`) |
| `h.api.keymap.modes()` | a table from mode letter to its name (`{ e = "standard editor", ... }`) |
| `h.api.ui.action(name)` | run an action from Lua (e.g. in a command) |
| `h.api.ui.keymap(key, target, {desc})` | the legacy form (`"ctrl+t"`, `"f5"`): maps one key in every editor mode; prefer `keymap.set` |

```lua
-- tested
local modes = h.api.keymap.modes()   -- { e = "standard editor", n = "vim normal", ... }
assert(modes.e and modes.n and modes.T and modes.p)
local names = {}
for _, a in h.api.keymap.actions() do names[a.name] = a.description end
assert(names.submit and names.open_attachment)
h.api.ui.keymap("ctrl+t", "palette", { desc = "commands" })   -- legacy
assert(h.api.keymap.leader() == "<Space>")
```

## Built-in actions

| action | what it does |
|---|---|
| `help` | show keys and commands |
| `palette` | the command palette |
| `quit` | quit |
| `interrupt` | interrupt the focused run |
| `reload` | reload the config |
| `submit` | send the input |
| `newline` | insert a newline |
| `clear_input` | clear the input |
| `scroll_up` / `scroll_down` | scroll a line |
| `scroll_up_half` / `scroll_down_half` | scroll half a page |
| `page_up` / `page_down` | scroll a page |
| `top` / `bottom` | scroll to the top / bottom |
| `next_pane` / `prev_pane` | focus the next / previous conversation pane |
| `history_prev` / `history_next` | previous / next input from the history |
| `keymaps` | show the mappings of the current mode |
| `normal_mode` / `insert_mode` | vim: switch to normal / insert mode |
| `cmdline` | vim: open the `:` command line |
| `noop` | do nothing (disables a key) |
| `paste` | insert the last yank into the input |
| `focus_transcript` | give the transcript the keyboard (Vim-style cursor) |
| `focus_input` | give the input box the keyboard |
| `focus_next` / `focus_prev` | cycle the keyboard through the input, the transcript, custom panes and floats |
| `toggle_focus` | switch the keyboard between the input and the transcript |
| `close_float` | close the focused (else the topmost) float |
| `next_message` / `prev_message` | transcript: next / previous message |
| `next_code_block` / `prev_code_block` | transcript: next / previous code block |
| `search_forward` / `search_backward` | transcript: search forward (`/`) / backward (`?`) |
| `yank_message` | yank the message at the transcript cursor (else the last one) |
| `yank_code_block` | yank the code block at the transcript cursor (else the last one) |
| `preview_attachment` | show the newest pending attachment in the viewer |
| `remove_attachment` | remove the newest pending attachment |
| `clear_attachments` | remove every pending attachment |
| `open_attachment` | transcript: view the attachment of the message at the cursor (else the newest) |

## The default mappings

All of these come from `M.keymaps()` in `clanker.defaults`.

**Everywhere** (`*`)

| key | action |
|---|---|
| `<F1>` | `help` |
| `<C-p>` | `palette` |
| `<F2>` | model picker |
| `<F3>` | conversations picker |
| `<F4>` | theme picker |
| `<A-Right>` / `<A-Left>` | `next_pane` / `prev_pane` |
| `<F6>` / `<S-F6>` | `focus_next` / `focus_prev` |

**Standard editor** (`e`)

| key | action |
|---|---|
| `<C-o>` | model picker |
| `<C-r>` | conversations picker |
| `<C-t>` | tools on/off |
| `<C-n>` | new conversation |
| `<Esc>` | `interrupt` |
| `<C-Home>` / `<C-End>` | `top` / `bottom` |
| `<C-l>` | `bottom` (latest) |
| `<S-Up>` / `<S-Down>` | `scroll_up` / `scroll_down` |
| `<C-y>` | `paste` |
| `<A-a>` | attachments picker |
| `<A-v>` | `preview_attachment` |
| `<A-x>` | `remove_attachment` |

**Standard editor and vim normal/insert** (`eni`)

| key | action |
|---|---|
| `<C-k>` | `focus_transcript` |
| `<A-y>` | `yank_message` |
| `<A-c>` | `yank_code_block` |

**Vim normal** (`n`)

| key | action |
|---|---|
| `<CR>` | `submit` |
| `<C-d>` / `<C-u>` | `scroll_down_half` / `scroll_up_half` |
| `<C-e>` / `<C-y>` | `scroll_down` / `scroll_up` |
| `<C-f>` / `<C-b>` | `page_down` / `page_up` |
| `[[` / `]]` | `top` / `bottom` |
| `gt` / `gT` | `next_pane` / `prev_pane` |
| `<leader>m` | model picker |
| `<leader>r` | conversations picker |
| `<leader>t` | theme picker |
| `<leader>n` | new conversation |
| `<leader>T` | tools on/off |
| `<leader>a` | attachments picker |
| `<leader>x` | `remove_attachment` |
| `<leader>?` | `keymaps` |
| `<leader>q` | `quit` |

**Transcript** (`t`; `tT` = also in transcript visual)

| key | action |
|---|---|
| `i`, `a`, `q`, `<CR>` | `focus_input` |
| `<C-j>`, `<C-k>` (`tT`) | `focus_input` |
| `]m` / `[m` (`tT`) | `next_message` / `prev_message` |
| `]c` / `[c` (`tT`) | `next_code_block` / `prev_code_block` |
| `<leader>y` | `yank_message` |
| `<leader>c` | `yank_code_block` |
| `<leader>?` | `keymaps` |
| `gt` / `gT` | `next_pane` / `prev_pane` |
| `go` | `open_attachment` |

**Panes** (`ntp` = vim normal, transcript and custom panes; `p` = custom panes)

| key | action |
|---|---|
| `<C-w>w` / `<C-w>W` (`ntp`) | `focus_next` / `focus_prev` |
| `<C-w>q` (`p`) | `close_float` |
