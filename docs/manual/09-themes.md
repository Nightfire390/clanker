# 9. Themes

[Manual index](../MANUAL.md) · previous: [8. Options](08-options.md) · next: [10. Layouts and panes](10-layouts-and-panes.md)

![The theme picker previews as you move](../screen-theme-picker.png)

A theme is a table from **role** to colour. The defaults register
`default`, `tokyonight`, `catppuccin-mocha`, `gruvbox`, `nord` and `light`;
`/theme` (F4) opens a picker that previews as you move, `/theme name`
switches directly, and the choice is saved (state key `clanker.theme`).

## Defining a theme

```lua
-- tested
local ui = h.api.ui
ui.theme("midnight", {
  bg = "#0b0e14", fg = "#c7c7c7", accent = "#59c2ff", accent_fg = "#0b0e14",
  user = "#59c2ff", assistant = "#aad94c", tool = "#d2a6ff", error = "#f07178",
  border = "#1b1f29", border_focus = "#59c2ff", code_bg = "#11151c",
})
ui.theme("midnight-warm", { extends = "midnight", accent = "#ffb454", border_focus = "#ffb454" })
ui.set_theme("midnight-warm")
assert(ui.theme_name() == "midnight-warm")
local names = {}
for _, n in ui.themes() do names[n] = true end
assert(names.midnight and names["midnight-warm"])
assert(not pcall(ui.theme, "bad", { no_such_role = "red" }))   -- unknown roles raise
assert(not pcall(ui.set_theme, "nope"))                         -- so do unknown themes
ui.set_theme("default")                                         -- always available
```

- Roles you leave out come from the built-in `default` theme, or from the
  theme named by `extends` (which must be defined first).
- Defining a theme again with the same name replaces it.
- `NO_COLOR` set in the environment forces a monochrome theme (selection
  is reverse video) whatever the config says.

| function | what it does |
|---|---|
| `h.api.ui.theme(name, def)` | define or replace a theme; raises on an unknown role or a bad colour |
| `h.api.ui.themes()` | the names of the defined themes |
| `h.api.ui.set_theme(name)` | switch theme; raises on an unknown name (`"default"` always exists) |
| `h.api.ui.theme_name()` | the current theme name, or nil before any `set_theme` |

## Colours

| form | example |
|---|---|
| `#rrggbb`, `#rgb` | `"#1a1b26"`, `"#f80"` |
| a name (case, spaces, `_` and `-` ignored; `grey` = `gray`) | `"cyan"`, `"Dark Gray"`, `"light-blue"`, `"darkgrey"` |
| a 256-colour index | `"42"` or `42` |
| the terminal's own colour | `"reset"`, `"none"` or `"default"` |

The names are the 16 terminal colours: `black`, `red`, `green`, `yellow`,
`blue`, `magenta`, `cyan`, `gray`, `darkgray`, `lightred`, `lightgreen`,
`lightyellow`, `lightblue`, `lightmagenta`, `lightcyan`, `white`.

## Every role

| role | used for |
|---|---|
| `bg` | the screen background |
| `fg` | ordinary text |
| `text_strong` | emphasised text (`**bold**`, the `strong` segment style) |
| `muted` | secondary text (timestamps, hints, the `muted` style) |
| `border` | pane and box borders |
| `border_focus` | the border of the focused pane |
| `accent` | highlights: the badge style, selected items, links |
| `accent_fg` | text drawn on an `accent` background |
| `header_bg` | status line background |
| `header_fg` | status line text |
| `user` | your messages |
| `assistant` | the model's messages |
| `system` | notes and system lines |
| `tool` | tool calls and results |
| `server_tool` | hosted server-side tool calls (`◆ server · web_search …`); themes without it use the default colour |
| `error` | errors (also the `error` notification) |
| `warning` | warnings |
| `success` | success marks (also `info` notifications, `tools on`) |
| `code_fg` | code block text |
| `code_bg` | code block background |
| `inline_code` | `inline code` |
| `heading` | Markdown headings, help section titles |
| `quote` | block quotes |
| `selection_fg` | selected text |
| `selection_bg` | selection background (visual mode, pickers) |
| `status_key` | keys in the footer hints |
| `status_fg` | footer text |
| `spinner` | the busy spinner |
| `mode_normal` | the NORMAL badge |
| `mode_insert` | the INSERT badge |
| `mode_visual` | the VISUAL badges |
| `mode_command` | the COMMAND badge |
| `mode_transcript` | the TRANSCRIPT badge and the transcript-focus border |
| `cursor_line` | the transcript cursor's row |
| `search_match` | search matches |
| `popup_bg` | menus, pickers, the which-key popup and floats |
| `title` | pane titles |
| `title_focus` | the focused pane's title |

## Styles in status segments and panes

The status line (`h.api.ui.status`) and pane spans accept a `style` that
names a role-backed style: `accent`, `muted` (or `dim`), `success` (`ok`),
`warning` (`warn`), `error`, `user`, `assistant`, `tool`, `strong`. Pane
spans also accept any role name above as `style`, and explicit `fg`/`bg`
colours plus `bold`, `italic`, `underline`, `dim` and `reverse`
([10. Layouts and panes](10-layouts-and-panes.md#rendering)).
