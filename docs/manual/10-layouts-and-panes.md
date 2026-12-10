# 10. Layouts, panes and floats

[Manual index](../MANUAL.md) · previous: [9. Themes](09-themes.md) · next: [11. Runs, loops and models](11-runs-and-models.md)

The screen is a **layout**: a tree of rows and columns whose leaves are
**panes**. Four panes are built in (`header`, `chats`, `input`, `footer`);
your config adds **Lua panes** (a `render` function returns what to draw)
and **floats** (panes drawn over the layout). Everything here is in
`h.api.ui` and is a harmless no-op in headless and `mcp-serve` modes
(`h.api.ui.available` is false there).

## The layout tree

```lua
-- tested
h.api.ui.layout{ "col",
  { pane = "header", size = 1 },
  { "row", fill = 1, min = 3,
    { pane = "chats", fill = 3 },
    { pane = "side", size = "30%", min = 20, max = 50 },
  },
  { pane = "input", size = "auto" },
  { pane = "footer", size = 1 },
}
local t = h.api.ui.get_layout()
assert(t[1] == "col" and t[3][1] == "row" and t[3][3].size == "30%")
```

- A **split** is a table whose first element is the direction:
  `"col"` (aliases `"column"`, `"vertical"`, `"v"`) stacks its children top
  to bottom; `"row"` (`"horizontal"`, `"h"`) puts them side by side.
- A **leaf** is `{ pane = "<id>" }`, or just the id as a string
  (`{ "row", "chats", "side" }`).
- **Sizes** along the split's axis, on any node:

  | field | meaning |
  |---|---|
  | `size = n` | exactly `n` cells (rows in a `col`, columns in a `row`) |
  | `size = "n%"` (or `percent = n`) | `n` percent of the split |
  | `size = "auto"` | the pane's natural size (the input grows with the draft up to `ui.input_max_rows`; a Lua pane its line count plus borders) |
  | `fill = w` (alias `ratio`) | a share of what is left, by weight (default 1) |
  | `min`, `max` | clamp any of the above, in cells |

  Fixed sizes, percents and `auto` are taken first; the rest is shared by
  `fill` weight.
- A leaf that names a pane that is **not defined** or is **hidden**
  (`set_visible(id, false)`) takes no space, and a split with nothing
  visible disappears; the other children grow. So a layout may mention
  panes that only some configs define.
- Trees nest at most 32 levels; a malformed node raises at the calling line
  (`layout: a split starts with "row" or "col", ...`).
- `h.api.ui.layout(nil)` restores the built-in layout (header, chats, input,
  footer). `h.api.ui.get_layout()` returns the current tree in the same form
  `layout` accepts (sizes normalised to `size`, `fill`, `min`, `max`).

### Named layouts in the defaults

`clanker.defaults` keeps named trees in `M.layouts` (`default`, and `zen`:
only the conversation and the input) and switches with `M.set_layout(name)`,
which also remembers the choice (state key `clanker.layout`). `/layout`
opens a picker, `/layout zen` switches, `setup{ layout = "zen" }` or a tree
sets the starting one. Add your own:

```lua
-- tested with defaults
local d = require("clanker.defaults")
d.layouts.wide = { "col", { pane = "chats", fill = 1 }, { pane = "input", size = "auto" } }
d.set_layout("wide")
assert(h.api.ui.get_layout()[2].pane == "chats")
```

`/toggle <pane>` shows or hides a pane, `/focus <pane>` gives it the
keyboard.

## Built-in panes

| id | what |
|---|---|
| `header` | the status line (`h.api.ui.status`, or the defaults' `setup{ header = fn }`) |
| `chats` | the conversation panes (one per shown run; `/split` adds one) |
| `input` | the input box, attachment chips and completion menus |
| `footer` | mode badge, key hints, notifications |

For these only `title` and `border` can be set
(`h.api.ui.pane{ id = "chats", title = "Chat", border = "double" }`); they
cannot float, and `h.api.ui.close("chats")` puts the defaults back.

## Lua panes

```lua
-- tested
h.api.ui.pane{
  id = "clock",                 -- letters, digits, - and _
  title = "Clock",              -- drawn in the border
  border = "rounded",           -- or plain, double, thick, ascii, none (default: the border option)
  focusable = true,             -- may take the keyboard (default true)
  wrap = false,                 -- soft-wrap long lines (default false)
  mode = "clock",               -- keymap mode "pane:clock" (default: the id)
  state = { ticks = 0 },        -- a table kept between renders (ctx.state)
  refresh = { every_ms = 1000, on = { "schedule_fire" } },
  render = function(ctx)
    ctx.state.ticks += 1
    return {
      { text = h.api.time.iso(), style = "accent", bold = true },
      "rendered " .. ctx.state.ticks .. " times, " .. ctx.width .. "x" .. ctx.height,
    }
  end,
  on_event = function(ctx, event, ...) end,   -- before a refresh.on event re-renders
  on_key = function(ctx, key) end,            -- keys no mapping took ("j", "<CR>", "<C-x>")
  on_close = function() end,                  -- when a float is closed
}
local seen = {}
for _, p in h.api.ui.panes() do seen[p.id] = p end
assert(seen.clock.kind == "lua" and seen.chats.kind == "builtin")
```

`render(ctx)` gets `ctx = { id, width, height, focused, state }` (the inner
size, without borders) and returns either one string (split on newlines) or
a list whose items are:

- a **string**: one line;
- a **span** `{ text, style? | fg?, bg?, bold?, italic?, underline?, dim?, reverse? }`:
  one styled line (`style` is a theme role, see [9. Themes](09-themes.md));
- a **list of spans and strings**: one line made of pieces;
- a **widget**:

  | widget | fields |
  |---|---|
  | `{ widget = "list", items, selected? }` | `items` are strings or lists of spans; `selected` (1-based) is highlighted with the `selection_fg`/`selection_bg` roles and kept in view |
  | `{ widget = "gauge", ratio = 0..1 }` or `{ widget = "gauge", value, max }` | a bar with an optional `label` and `style` |
  | `{ widget = "table", rows, header?, widths?, selected? }` | rows of cells; `widths` fixes the first columns' widths |

  (`"progress"` is an alias of `"gauge"`.)

A render returns at most 10 000 blocks. A render that raises or runs past the
Lua time slice shows its error **inside the pane**; the rest of the screen
keeps working.

### When a pane re-renders

On resize and focus changes, after its `on_key`, every `refresh.every_ms`
(at least 50 ms), when one of the hook events in `refresh.on` fires (its
`on_event(ctx, event, ...)` runs first, with the hook's arguments), and on
`h.api.ui.refresh(id)` (all Lua panes without an id). Change the state from
outside with `h.api.ui.pane_state(id)`, then `refresh`.

### Transcript panes

`h.api.ui.pane{ id = "other", run = "<run id or name>" }` shows that run's
transcript, live, instead of rendering. It scrolls with the keys below and
cannot be edited.

### Keys in panes

While a Lua pane has the keyboard a key goes, in order:

1. to the mappings of mode `pane:<mode>` (the pane's `mode`, default its
   id), then of mode `p` (every pane), see
   [7. Keymaps](07-keymaps.md);
2. **Esc** closes a closable float, or gives the keyboard back to the input;
3. `on_key(ctx, key)` if the pane has one (key in Vim notation); the pane
   re-renders after it;
4. otherwise the built-in keys scroll the pane: `j`/`k`/arrows, Space and
   PageUp/PageDown, `g`/`G`/Home/End; `q` closes a closable float that has
   no `on_key`.

```lua
-- tested
h.api.ui.pane{ id = "todo", state = { sel = 1, items = { "a", "b" } },
  render = function(ctx) return { widget = "list", items = ctx.state.items, selected = ctx.state.sel } end }
h.api.keymap.set("pane:todo", "j", function()
  local s = h.api.ui.pane_state("todo"); s.sel = math.min(#s.items, s.sel + 1); h.api.ui.refresh("todo")
end, { desc = "down" })
h.api.keymap.set("p", "<F6>", "focus_next")       -- in every pane
```

**Focus order**: `<F6>` (action `focus_next`, `<C-w>w` in Vim normal mode)
and `focus_prev` cycle through the input, the transcript (when the `chats`
pane is drawn), then every visible focusable Lua pane in layout order.
`h.api.ui.focus(id)` jumps (`"input"`, `"transcript"` or a pane id).

## Floats

```lua
-- tested
h.api.ui.float{
  id = "help2", title = "Quick help",
  width = "50%", height = 8,        -- cells or "n%" (default 60% x 50%)
  anchor = "center",                -- top, bottom, left, right, top_left, top_right, bottom_left, bottom_right
  row = 0, col = 0,                 -- offsets from the anchor
  z = 50,                           -- higher draws on top (default 50)
  closable = true,                  -- Esc / q close it (default true)
  focus = false,                    -- don't take the keyboard when opened
  render = function() return { "F1 help", "Ctrl+P palette" } end,
}
assert(h.api.ui.visible("help2"))
h.api.ui.close("help2")
```

A float takes every `pane` field too. It is focused when opened unless
`focus = false` or `focusable = false`. Closing (Esc, `q`, the `close_float`
action or `h.api.ui.close(id)`) removes it and calls `on_close()`; with
`closable = false` only your code can close it. A float with `run = id`
shows a transcript.

## Managing panes

| function | does |
|---|---|
| `h.api.ui.panes()` | every pane: `{ id, kind, title, mode?, float?, focusable?, visible }`; `kind` is `"lua"`, `"builtin"` or `"transcript"` |
| `h.api.ui.set_visible(id, on)` / `toggle(id)` / `visible(id)` | hide and show; `toggle` returns the new visibility |
| `h.api.ui.resize(id, delta)` | grow (or shrink) a leaf: its cells, percent or fill weight; returns the new value |
| `h.api.ui.close(id)` | remove a Lua pane or float |
| `h.api.ui.refresh(id?)`, `pane_state(id)` | see above |

## Borders and glyphs

Two options change how everything is drawn
([8. Options](08-options.md#ui-options)):

- `border`: `"rounded"` (default), `"plain"`, `"double"`, `"thick"`,
  `"ascii"` (`+-|`) or `"none"`. A pane's own `border` field overrides it.
- `glyphs`: `"unicode"` (default) or `"ascii"`. In ASCII mode every symbol
  Clanker draws (spinners, bullets, box drawing in markdown, gauges) is
  replaced by an ASCII character, for terminals and fonts without them.

`h.api.ui.glyphs()` returns the table for the current setting, so your panes
match:

| name | unicode | ascii | | name | unicode | ascii |
|---|---|---|---|---|---|---|
| `running` | ⟳ | `~` | | `check` | ✓ | `v` |
| `idle` | ● | `*` | | `cross` | ✖ | `x` |
| `stopped` | ○ | `o` | | `arrow` | → | `->` |
| `schedule` | ⏰ | `@` | | `up` | ↑ | `^` |
| `attachment` | ▤ | `#` | | `down` | ↓ | `v` |
| `prompt` | › | `>` | | `tool` | ⚙ | `*` |
| `bar` | ▍ | `\|` | | `selected` | ▸ | `>` |
| `bullet` | • | `*` | | `gauge_full` | █ | `#` |
| `separator` | · | `-` | | `gauge_empty` | ░ | `.` |
| `ellipsis` | … | `...` | | | | |

## Rendering

Panes are drawn with the current theme. A span's `style` names a style
(`accent`, `muted`, `success`, `warning`, `error`, `strong`, ...) or any
theme role (see [9. Themes](09-themes.md#styles-in-status-segments-and-panes));
`fg`/`bg` take colours as in themes and win over the style. The focused
pane's border uses `border_focus` and its title `title_focus`.

## Walkthrough: examples/layout.lua

[examples/layout.lua](../../examples/layout.lua) turns the default chat into
a dashboard. Run it with `clanker --config examples/layout.lua`.

![layout](../screen-layout.png)

1. **Defaults first.** `require("clanker.defaults").setup()` gives the whole
   chat agent; everything after it adds to or overrides it.
2. **ASCII look.** `ui.set_option("border", "ascii")` and
   `ui.set_option("glyphs", "ascii")` make it safe for any terminal.
3. **A named layout.** It adds `defaults.layouts.wide`: header, then a row
   with the conversation (`fill = 3`) and a sidebar column (`size = "32%"`,
   clamped to 24..48 cells) holding three panes, then the input and footer;
   `defaults.set_layout("wide")` switches to it (`/layout default` goes back).
4. **The schedules board** is a focusable `list` pane that refreshes every
   second (countdowns) and on `schedule_fire`. Its selection lives in
   `state`; `pane:schedules` mappings `j`/`k` move it and `x` cancels the
   selected schedule with `h.api.schedule.cancel`.
5. **The tools pane** (`focusable = false`) is a `table` of model-visible
   tools and MCP servers, using `ui.glyphs()` for the check marks; it
   refreshes on `reload` and `ready`.
6. **The context meter** is a `gauge` of the focused conversation's
   estimated tokens (`h.api.util.estimate_tokens(run:messages())`) against
   `h.api.model.context_window()`, refreshed on `run_finished` and
   `post_model_response`.
7. **A notes float** opened by `/notes` or `<F7>`: `on_key` edits
   `ctx.state.text` and saves it with `h.api.state.set`, so the notes
   survive restarts; Esc closes it. `<F8>` toggles the three sidebar panes
   with `ui.toggle`, and the split they are in disappears when all three are
   hidden.
