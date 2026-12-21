# Clanker manual

Everything you need to use Clanker and to write your own config or agent,
for Clanker 1.0. Each chapter stands on its own; code blocks marked
`-- tested` are run by the test suite, so they work as written.

- **New here?** Read 1–4, then the [tutorial](manual/14-tutorial-agent.md).
- **Writing a config?** Start with [3. The defaults](manual/03-defaults.md),
  then [11. Runs](manual/11-runs-and-models.md),
  [12. Tools](manual/12-tools-and-schedules.md) and
  [13. Hooks](manual/13-hooks.md); keep the [API reference](API.md) open and
  set up [editor support](manual/20-editor-and-reference.md).
- **Upgrading from 0.11?** See
  [Migrating from 0.11](manual/19-troubleshooting.md#migrating-from-011).

## Chapters

1. **[Getting started](manual/01-getting-started.md)**  
   [Install](manual/01-getting-started.md#install) · [First run](manual/01-getting-started.md#first-run) · [Where things live](manual/01-getting-started.md#where-things-live) · [Your own config](manual/01-getting-started.md#your-own-config) · [Hot reload and checking a config](manual/01-getting-started.md#hot-reload-and-checking-a-config) · [Upgrading](manual/01-getting-started.md#upgrading)
2. **[Providers, keys and models](manual/02-providers.md)**  
   [Provider kinds and their status](manual/02-providers.md#provider-kinds-and-their-status) · [Every provider field](manual/02-providers.md#every-provider-field) · [Keys and secrets](manual/02-providers.md#keys-and-secrets) · [Choosing a model](manual/02-providers.md#choosing-a-model) · [Context windows](manual/02-providers.md#context-windows) · [Calling a model yourself](manual/02-providers.md#calling-a-model-yourself) · [Recipes](manual/02-providers.md#recipes) · [Subscription OAuth](manual/02-providers.md#subscription-oauth-openai-responses)
3. **[The defaults (`clanker.defaults`)](manual/03-defaults.md)**  
   [`setup` options](manual/03-defaults.md#setup-options) · [What `setup()` installs](manual/03-defaults.md#what-setup-installs) · [The module's functions](manual/03-defaults.md#the-modules-functions) · [Overriding pieces](manual/03-defaults.md#overriding-pieces)
4. **[Using the TUI](manual/04-tui.md)**  
   [The screen](manual/04-tui.md#the-screen) · [The standard editor (the default)](manual/04-tui.md#the-standard-editor-the-default) · [Commands, completion and the palette](manual/04-tui.md#commands-completion-and-the-palette) · [Pickers, the viewer and help](manual/04-tui.md#pickers-the-viewer-and-help) · [Notifications and the status line](manual/04-tui.md#notifications-and-the-status-line) · [Conversations (sessions)](manual/04-tui.md#conversations-sessions) · [Split panes and parallel conversations](manual/04-tui.md#split-panes-and-parallel-conversations) · [Background runs](manual/04-tui.md#background-runs) · [Attachments](manual/04-tui.md#attachments) · [Interrupting](manual/04-tui.md#interrupting) · [Terminal notes](manual/04-tui.md#terminal-notes)
5. **[Vim mode](manual/05-vim.md)**  
   [Modes](manual/05-vim.md#modes) · [Cheat sheet](manual/05-vim.md#cheat-sheet) · [The command line](manual/05-vim.md#the-command-line) · [The leader key and which-key](manual/05-vim.md#the-leader-key-and-which-key) · [A Neovim-style setup](manual/05-vim.md#a-neovim-style-setup)
6. **[The transcript cursor](manual/06-transcript.md)**  
   [Keys](manual/06-transcript.md#keys) · [Where yanks go](manual/06-transcript.md#where-yanks-go) · [Customising](manual/06-transcript.md#customising)
7. **[Keymaps and actions](manual/07-keymaps.md)**  
   [`h.api.keymap.set(modes, lhs, rhs, opts)`](manual/07-keymaps.md#hapikeymapsetmodes-lhs-rhs-opts) · [The other keymap functions](manual/07-keymaps.md#the-other-keymap-functions) · [Built-in actions](manual/07-keymaps.md#built-in-actions) · [The default mappings](manual/07-keymaps.md#the-default-mappings)
8. **[Options, settings and UI text](manual/08-options.md)**  
   [UI options](manual/08-options.md#ui-options) · [UI text](manual/08-options.md#ui-text) · [Harness settings (`h.api.config.set`)](manual/08-options.md#harness-settings-hapiconfigset) · [Facts about the running config](manual/08-options.md#facts-about-the-running-config)
9. **[Themes](manual/09-themes.md)**  
   [Defining a theme](manual/09-themes.md#defining-a-theme) · [Colours](manual/09-themes.md#colours) · [Every role](manual/09-themes.md#every-role) · [Styles in status segments and panes](manual/09-themes.md#styles-in-status-segments-and-panes)
10. **[Layouts, panes and floats](manual/10-layouts-and-panes.md)**  
   [The layout tree](manual/10-layouts-and-panes.md#the-layout-tree) · [Built-in panes](manual/10-layouts-and-panes.md#built-in-panes) · [Lua panes](manual/10-layouts-and-panes.md#lua-panes) · [Floats](manual/10-layouts-and-panes.md#floats) · [Managing panes](manual/10-layouts-and-panes.md#managing-panes) · [Borders and glyphs](manual/10-layouts-and-panes.md#borders-and-glyphs) · [Rendering](manual/10-layouts-and-panes.md#rendering) · [Walkthrough: examples/layout.lua](manual/10-layouts-and-panes.md#walkthrough-exampleslayoutlua)
11. **[Runs, loops and models](manual/11-runs-and-models.md)**  
   [A loop in twenty lines](manual/11-runs-and-models.md#a-loop-in-twenty-lines) · [Starting and opening runs](manual/11-runs-and-models.md#starting-and-opening-runs) · [The run object](manual/11-runs-and-models.md#the-run-object) · [Stopping and cancelling](manual/11-runs-and-models.md#stopping-and-cancelling) · [Parallel runs](manual/11-runs-and-models.md#parallel-runs) · [Sharing runs between models](manual/11-runs-and-models.md#sharing-runs-between-models) · [`h.api.model.request`](manual/11-runs-and-models.md#hapimodelrequest)
12. **[Tools, system tools, schedules and the web tools](manual/12-tools-and-schedules.md)**  
   [Defining a tool](manual/12-tools-and-schedules.md#defining-a-tool) · [System tools](manual/12-tools-and-schedules.md#system-tools) · [Handlers and schedules](manual/12-tools-and-schedules.md#handlers-and-schedules) · [The web tools (defaults)](manual/12-tools-and-schedules.md#the-web-tools-defaults)
13. **[Hooks](manual/13-hooks.md)**  
   [Order, errors and `fatal`](manual/13-hooks.md#order-errors-and-fatal) · [Every event](manual/13-hooks.md#every-event) · [What is recorded: `hook.fired`](manual/13-hooks.md#what-is-recorded-hookfired)
14. **[Tutorial: an agent from scratch](manual/14-tutorial-agent.md)**  
   [Step 1: a provider](manual/14-tutorial-agent.md#step-1-a-provider) · [Step 2: a loop](manual/14-tutorial-agent.md#step-2-a-loop) · [Step 3: tools and tool rounds](manual/14-tutorial-agent.md#step-3-tools-and-tool-rounds) · [Step 4: reminders](manual/14-tutorial-agent.md#step-4-reminders) · [Step 5: a guard hook](manual/14-tutorial-agent.md#step-5-a-guard-hook) · [Step 6: commands, keys and a status line](manual/14-tutorial-agent.md#step-6-commands-keys-and-a-status-line) · [Step 7: a pane](manual/14-tutorial-agent.md#step-7-a-pane) · [Step 8: headless and MCP](manual/14-tutorial-agent.md#step-8-headless-and-mcp) · [The whole agent](manual/14-tutorial-agent.md#the-whole-agent)
15. **[Attachments and context](manual/15-attachments-and-context.md)**  
   [Attachments](manual/15-attachments-and-context.md#attachments) · [Context assembly](manual/15-attachments-and-context.md#context-assembly) · [Context trimming](manual/15-attachments-and-context.md#context-trimming)
16. **[Files, HTTP and the security model](manual/16-files-http-security.md)**  
   [The security model](manual/16-files-http-security.md#the-security-model) · [File access opt-in](manual/16-files-http-security.md#file-access-opt-in) · [The HTTP guard](manual/16-files-http-security.md#the-http-guard) · [Secrets](manual/16-files-http-security.md#secrets) · [OAuth token isolation](manual/16-files-http-security.md#oauth-token-isolation)
17. **[MCP: client and server](manual/17-mcp.md)**  
   [Using MCP servers (client)](manual/17-mcp.md#using-mcp-servers-client) · [The reference server](manual/17-mcp.md#the-reference-server) · [Serving tools (server): `clanker mcp-serve`](manual/17-mcp.md#serving-tools-server-clanker-mcp-serve) · [Supported and unsupported](manual/17-mcp.md#supported-and-unsupported) · [Troubleshooting MCP](manual/17-mcp.md#troubleshooting-mcp)
18. **[Events, replay, storage and the command line](manual/18-cli.md)**  
   [The event log](manual/18-cli.md#the-event-log) · [Replay](manual/18-cli.md#replay) · [Storage](manual/18-cli.md#storage) · [The command line](manual/18-cli.md#the-command-line)
19. **[Troubleshooting, FAQ, limitations and migrating](manual/19-troubleshooting.md)**  
   [First checks](manual/19-troubleshooting.md#first-checks) · [Troubleshooting](manual/19-troubleshooting.md#troubleshooting) · [FAQ](manual/19-troubleshooting.md#faq) · [Limitations](manual/19-troubleshooting.md#limitations) · [Migrating from 0.11](manual/19-troubleshooting.md#migrating-from-011) · [Upgrading from older versions](manual/19-troubleshooting.md#upgrading-from-older-versions)
20. **[Editor support and the API reference](manual/20-editor-and-reference.md)**  
   [The two references](manual/20-editor-and-reference.md#the-two-references) · [Setting up luau-lsp](manual/20-editor-and-reference.md#setting-up-luau-lsp) · [Checking a config at runtime](manual/20-editor-and-reference.md#checking-a-config-at-runtime)

## References

- [API.md](API.md): every function under `h`, with types, errors and
  examples (generated by `clanker --api-docs`).
- [clanker.d.luau](clanker.d.luau): Luau type definitions for luau-lsp
  (generated by `clanker --api-types`).
- [CONFIG.md](CONFIG.md): the configuration guide in one page.
- [MCP.md](MCP.md): the MCP client and server in depth.
