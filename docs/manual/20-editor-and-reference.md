# 20. Editor support and the API reference

[Manual index](../MANUAL.md) · previous: [19. Troubleshooting, limitations and migrating](19-troubleshooting.md)

This chapter covers the two references that ship with Clanker and how to get
completion, hover docs and type checking for your config in an editor.

## The two references

| file | what it is | regenerate with |
|---|---|---|
| [docs/API.md](../API.md) | every function and method under `h`: signature, description, Luau type, errors, and a runnable example per section | `clanker --api-docs > docs/API.md` |
| [docs/clanker.d.luau](../clanker.d.luau) | the same API as a Luau definition file, for luau-lsp | `clanker --api-types > clanker.d.luau` |

Both are printed by the `clanker` binary, so they always match the version
you run. Print your own copy rather than downloading one for a different
version.

### How they are generated

You do not need Rust doc comments (`cargo doc`) to write a config: those
describe Clanker's Rust internals, not the Lua API. The Lua API reference is
data inside the binary:

- `src/harness/apidoc.rs` holds the sections, each function's signature and
  description, and one example per section.
- `src/harness/apitypes.rs` holds each function's Luau type, the errors it
  raises, and the shared type aliases (`Run`, `Message`, `ToolResult`, ...).

Tests keep them honest:

- every function installed under `h` is documented, and every documented
  function exists (the test walks the live `h` table);
- every documented function has a type, and every type is documented;
- every type name used is defined, and the definition file parses as Luau;
- docs/API.md and docs/clanker.d.luau are byte-for-byte what the binary
  prints (a stale copy fails the build);
- every API.md example runs, as does every `-- tested` block in this manual;
- every command, action, keymap mode, option, theme role, hook event, event
  type, CLI flag and system tool appears in the manual or the reference.

### Reading an entry

```text
- `h.api.state.get(key, default?)`
  Read a key (JSON value), or `default` when missing.
  *Type:* `h.api.state.get: (key: string, default: any?) -> any`
  *Errors:* Raises for an invalid key.
```

- `?` after a name means optional; `T?` is `T` or nil.
- `(A, B)` after `->` means two return values (`local text, truncated = ...`).
- `(self: Run, ...)` is a method: call it with a colon, `run:note("hi")`.
- *async* functions yield, so call them from a task (the config itself, a
  loop, a hook, a handler, a tool or a UI callback); see
  [Globals](../API.md#globals).
- *Errors* lists what raises. Network, model and tool failures are returned
  as values (`nil, err`, `{error = ...}`, `{is_error = true}`) instead of
  raised, so check them; catch raised errors with `pcall`.

## Setting up luau-lsp

Clanker configs are Luau, so [luau-lsp](https://github.com/JohnnyMorganz/luau-lsp)
gives completion, hover docs (the descriptions from the reference) and type
errors. These steps were checked with luau-lsp 1.70.1.

1. Write the definitions next to your config (and redo this after upgrading
   Clanker):

   ```sh
   cd ~/.config/clanker
   clanker --api-types > clanker.d.luau
   ```

2. Optional, so `require("clanker.defaults")` resolves: write the built-in
   module beside it. Clanker never loads this copy (built-in modules always
   win); it is only for the editor.

   ```sh
   clanker --print-defaults=module > clanker.defaults.lua
   ```

3. Configure your editor (below). Two settings matter: the platform is
   `standard` (not Roblox), and requires are resolved relative to the file
   (`useOriginalRequireByStringSemantics`), as Clanker does.

### VS Code

Install the *Luau Language Server* extension (`JohnnyMorganz.luau-lsp`) and
add to the workspace's `.vscode/settings.json`:

```json
{
  "luau-lsp.platform.type": "standard",
  "luau-lsp.types.definitionFiles": { "clanker": "clanker.d.luau" },
  "luau-lsp.require.useOriginalRequireByStringSemantics": true,
  "files.associations": { "*.lua": "luau" }
}
```

### Neovim

With nvim-lspconfig:

```text
require("lspconfig").luau_lsp.setup {
  cmd = { "luau-lsp", "lsp",
          "--definitions=@clanker=" .. vim.fn.expand("~/.config/clanker/clanker.d.luau") },
  filetypes = { "lua", "luau" },
  settings = { ["luau-lsp"] = {
    platform = { type = "standard" },
    require = { useOriginalRequireByStringSemantics = true },
  } },
}
```

(Neovim's own config is Lua too; limit the server to your Clanker directory,
for example with `root_dir`, so it does not check your Neovim config against
Clanker's API.)

### The command line

The same checks, without an editor (useful before `clanker --check-config`):

```sh
echo '{ "luau-lsp.require.useOriginalRequireByStringSemantics": true }' > lsp.json
luau-lsp analyze --platform=standard --settings=lsp.json \
  --definitions=@clanker=clanker.d.luau --ignore='*clanker.defaults.lua' init.lua
```

A config with `h.api.ui.notify(h.api.time.now())` reports
`Expected this to be 'string', but got 'number'`.

### Strictness

Files are checked in non-strict mode by default: unknown things are `any` and
only clear mistakes are reported. Put `--!strict` on the first line of a file
for full checking, or set a default for a directory in `.luaurc`:

```json
{ "languageMode": "strict" }
```

### Messages you can ignore or silence

| message | why | what to do |
|---|---|---|
| `Expected this to be 'string', but got '{...}'` on a layout tree such as `{ "col", { pane = "chat" } }` | Luau infers an array's element type from its first element | pass the tree straight to `h.api.ui.layout` (typed `LayoutNode`), or write `({ "col", ... } :: any)` |
| `Value of type 'X?' could be nil` | functions like `h.api.schedule.get`, `h.api.fs.stat`, `h.api.ui.pane_state` return nil when there is nothing | check first: `local s = h.api.schedule.get(id); if s then ... end` |
| `Unknown require` for `clanker.defaults` | the editor cannot see built-in modules | step 2 above |
| `Unknown global` in a manual snippet | the snippet continues an earlier one (for example the tutorial's `local api = h.api`) | copy the earlier block too |
| `ImplicitReturn`, `LocalUnused` | style lints | optional; return explicitly, or prefix the name with `_` |

## Checking a config at runtime

Types catch shape mistakes; the harness catches the rest:

- `clanker --check-config` loads the config with a throwaway data directory
  and exits non-zero on errors ([18](18-cli.md#the-command-line)).
- Every error carries its source (`hook:<event>`, `tool:<name>`,
  `loop <id>`, `model:<provider>/<model>`) and file and line; see
  [19](19-troubleshooting.md).
