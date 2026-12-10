# 6. The transcript cursor

[Manual index](../MANUAL.md) · previous: [5. Vim mode](05-vim.md) · next: [7. Keymaps](07-keymaps.md)

![The transcript cursor on a code block](../screen-transcript-cursor.png)

Selecting and copying is most useful on the conversation itself, so the
transcript has its own Vim-style cursor in **both** editors (you do not need
vim mode).

- **Enter it**: `<C-k>` (action `focus_transcript`), or `/focus transcript`.
- **Leave it**: `i`, `a`, `q`, Enter, `<C-j>`, `<C-k>` (action `focus_input`)
  or Esc.
- While it has the keyboard, the pane gets the `mode_transcript` border, the
  cursor line uses `cursor_line`, and the badge reads `TRANSCRIPT`
  (`T-VISUAL`, `T-V-LINE`, `T-V-BLOCK`, `SEARCH`). The view stays put while
  replies stream; the cursor is anchored to its message, so it survives
  streaming, resizes and theme changes.

## Keys

| keys | what they do |
|---|---|
| `h j k l` | move by character / **display row** (the wrapped lines you see) |
| `w b e W B E`, `0 ^ $` | word and line motions |
| `gg G`, `H M L` | top / bottom; screen top / middle / bottom |
| `f t F T ; ,` | find within a row |
| `+ -`, Enter | next / previous row's first non-blank |
| `{ }` | paragraphs |
| `]m [m` | next / previous message (default mappings) |
| `]c [c` | next / previous code block (default mappings) |
| `m{a-z}`, `` `a ``, `'a`, ``` `` ```, `''` | marks anchored to their message |
| `<C-e> <C-y>`, `<C-d> <C-u>`, `<C-f> <C-b>` | scroll by line / half page / page, keeping the cursor on screen |
| `/` `?` `n` `N` | search with incremental highlight (Esc restores the cursor; smart-case) |
| `*` `#` | search the word under the cursor |
| Esc | clear the search highlight, then give the keyboard back |
| `v V <C-v>`, `o` | visual characters / lines / block, swap ends |
| `iw aw iW aW`, `i" a" i' a'`, `i( a( i[ a[ i{ a{` | text objects |
| `ip ap` | paragraph |
| `im am` | the whole message |
| `ic ac` | the code block (inside = the code, around = with its fences) |
| `y` (visual), `yy`, `Y`, `y{motion}`, `yim`, `yic`, `"ay` | yank |
| `<leader>y` / `<leader>c` | copy the message / code block under the cursor (default mappings) |
| `go` | view the attachment of the message under the cursor (default mapping) |
| `gt gT` | next / previous conversation pane (default mappings) |

Header and meta rows (the speaker line, "… N more lines") are part of the
motion space but are never yanked. Soft-wrapped rows are joined back, the
chrome (gutters, code-box borders) is stripped, and a whole message or code
block is copied from its original Markdown.

## Where yanks go

Yanks go to the registers the vim editor uses (`p` puts them in the draft;
the `paste` action, `<C-y>` in the standard editor, does the same) and, with
`clipboard = "osc52"` (the default), to the system clipboard through an
OSC 52 escape sequence. Most terminals, tmux (`set -g set-clipboard on`) and
SSH sessions support it. Clanker never runs a clipboard program. A notice
says what was copied. `clipboard = "none"` keeps yanks in the registers.

![A linewise selection in the transcript](../screen-transcript-visual.png)

## Customising

Mappings in `t` (transcript) and `T` (transcript visual) take priority over
the built-in keys, so you can rebind any of them; keys that finish a command
in progress (`y` then `j`, `f` then a character) are never mapped.

```lua
-- tested with defaults
local map = h.api.keymap.set
map("n", "<Tab>", "toggle_focus")                     -- vim normal <-> transcript
map("t", "<Tab>", "toggle_focus")
map("e", "<A-t>", "focus_transcript")                 -- standard editor
map("t", "Y", "yank_message", { desc = "copy msg" })
map("transcript", "s", "search_forward")
map("transcript_visual", "<C-c>", "<Esc>")
```
