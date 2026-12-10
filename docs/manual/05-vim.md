# 5. Vim mode

[Manual index](../MANUAL.md) · previous: [4. Using the TUI](04-tui.md) · next: [6. The transcript cursor](06-transcript.md)

![Vim normal mode with a visual selection](../screen-vim-normal.png)

Vim editing of the input box is opt-in:

- `/vim` toggles it at runtime (`/vim on`, `/vim off`); the choice is saved;
- `require("clanker.defaults").setup{ editor = "vim" }`;
- `h.api.ui.set_option("editor.mode", "vim")` from any config.

[examples/vim.lua](../../examples/vim.lua) is a complete Neovim-style setup.

## Modes

| mode | keymap mode | badge (`text.badges` key) | how you get there |
|---|---|---|---|
| normal | `n` | `NORMAL` (`normal`) | start (`vim.start_mode = "normal"`), Esc |
| insert | `i` | `INSERT` (`insert`) | `i a I A o O s S c...` |
| visual | `v` | `VISUAL` / `V-LINE` / `V-BLOCK` (`visual`, `v_line`, `v_block`) | `v`, `V`, `<C-v>` |
| command line | `c` | `COMMAND` (`command`) | `:` |
| search | — | `SEARCH` (`search`) | `/`, `?` |
| recording | — | `recording @a` (`recording`) | `qa` |

Normal mode shows a block cursor, insert mode a bar. The footer badge uses
the theme roles `mode_normal`, `mode_insert`, `mode_visual` and
`mode_command`.

## Cheat sheet

| keys | what they do |
|---|---|
| `h j k l` | left, down, up, right (`j`/`k` keep the column) |
| `w b e` / `W B E` | word motions / WORD (whitespace-separated) motions |
| `0 ^ $` | line start, first non-blank, line end |
| `gg G` | first / last line |
| `f t F T` + char, `; ,` | find in the line, repeat, repeat backwards |
| `+ -` | first non-blank of the next / previous line |
| `{count}` | a count before a motion or command (`3w`, `2dd`, `5x`) |
| `d c y` + motion | delete, change, yank (`dw`, `c$`, `y2j`) |
| `dd cc yy` | the whole line (with counts: `3yy`) |
| `iw aw iW aW` | text objects: word, WORD |
| `i" a" i' a'` and backticks | quoted strings |
| `i( a( i[ a[ i{ a{ i< a<` (`b` = `(`, `B` = `{`) | bracket pairs |
| `x X D C s S Y` | delete char / char before / to end / change to end / substitute char / line / yank line |
| `p P` | put after / before |
| `J ~ r{c}` | join lines, toggle case, replace a character |
| `u`, `<C-r>`, `.` | undo, redo, repeat the last change |
| `i a I A o O` | insert: before, after, line start, line end, new line below / above |
| `"a`–`"z` | use a register (uppercase appends); `"0` is the last yank |
| `qa` … `q`, `@a`, `3@a`, `@@` | record a macro into `a`, play it, play it 3 times, repeat the last |
| `ma`, `` `a ``, `'a` | set a mark, jump to it exactly, jump to its line |
| ``` `` ``` `''` | back to where the last jump started |
| `` `[ `] `` / `` `< `> `` | start/end of the last change / the last visual selection |
| `v V <C-v>` | visual characters / lines / block |
| `/text`, `?text`, `n N` | search the draft (smart-case, wraps); "pattern not found" on a miss |
| `:` | the command line |
| Enter (normal) | send the draft (the default mapping `n <CR>` → `submit`) |
| Enter (insert) | new line |
| Esc (normal) | interrupt a busy reply |
| `k`/`j` on the first/last line | walk the input history |

**Visual block** (`<C-v>`): `d x c s y` act on the rectangle, `D C` to the
end of each line, `$` extends to every line's end, `I`/`A` type once and
apply to every line on Esc (`I` skips short lines, `A` pads them), `r{c}`
replaces, `o`/`O` move to the other corner, `u U ~` change case, `v`/`V`
switch the selection kind. A block yank is a block register: `p`/`P` put it
back as a block.

**Macros** live in the same registers as yanks: `"ap` shows a macro as text
(`A!<Esc>j`), and yanking text into a register then `@a` plays it as keys.
Replay goes through the normal key pipeline, so your mappings apply. A key
that fails (a motion with nowhere to go, a search that misses) ends the
replay, so a macro ending in `@a` is a loop that stops by itself; runaway
recursion stops after 100 000 keys.

**Marks** follow the text as you edit and are cleared when the draft is sent.

## The command line

In vim mode commands start with `:` in normal mode: `:theme nord`, `:model`,
`:new`. Everywhere commands are shown (the menu, help, the palette,
which-key, notices) they read `:name`. Built into the command line:

| command | effect |
|---|---|
| `:q`, `:q!`, `:qa`, `:qa!`, `:quit`, `:qall` | quit |
| `:w`, `:write` | send the draft |
| `:<anything else>` | the command `/<anything else>` |

The `:` menu opens on **Tab** only, as in Neovim: Tab completes the first
match and opens the menu, Tab / Shift+Tab cycle, typing narrows it, the first
Esc closes the menu and the second leaves the line, Enter runs the line.
`h.api.ui.set_option("vim.cmdline_completion", "auto")` shows the menu while
you type.

In insert mode `/` is just a character: a message that starts with `/` is
sent as typed (the `//` escape belongs to the standard editor).

## The leader key and which-key

`<leader>` in a mapping is replaced by the `leader` option (default
`<Space>`) **when the mapping is defined**, so set the leader first. While a
key sequence is incomplete a which-key popup lists the possible
continuations with their `desc` (turn it off with `which_key = false`); after
`timeoutlen` ms (default 1000) the longest complete mapping fires or the keys
are typed as if unmapped.

![which-key after pressing the leader](../screen-vim-whichkey.png)

Default leader and vim mappings (from `clanker.defaults`):

| keys | action |
|---|---|
| `<leader>m` | model picker |
| `<leader>r` | conversations |
| `<leader>t` | theme picker |
| `<leader>n` | new conversation |
| `<leader>T` | tools on/off |
| `<leader>a` / `<leader>x` | attachments picker / drop the newest attachment |
| `<leader>?` | the mappings of this mode |
| `<leader>q` | quit |
| `gt` / `gT` | next / previous conversation pane |
| `<C-d>` / `<C-u>` | scroll half a page down / up |
| `<C-e>` / `<C-y>` | scroll a line down / up |
| `<C-f>` / `<C-b>` | scroll a page down / up |
| `[[` / `]]` | transcript top / bottom |
| `<C-k>` | the transcript cursor ([6](06-transcript.md)) |
| `<A-y>` / `<A-c>` | copy the last reply / code block |

## A Neovim-style setup

```lua
-- tested
local api = h.api
local ui, map = api.ui, api.keymap.set
ui.set_option("leader", ",")           -- before the mappings that use it
ui.set_option("timeoutlen", 600)
ui.set_option("vim.start_mode", "insert")
require("clanker.defaults").setup{ editor = "vim" }

map("i", "jk", "<Esc>", { desc = "normal mode" })   -- like inoremap jk <Esc>
map("i", "<CR>", "submit")                          -- insert Enter sends too
map("i", "<C-j>", "<CR>", { remap = false })        -- ... and <C-j> adds a line
map("n", "<leader>p", "palette", { desc = "commands" })
map("n", "Q", "ggdG", { remap = true })             -- clear the draft
assert(api.keymap.leader() == ",")
assert(ui.get_option("editor.mode") == "vim")
```
