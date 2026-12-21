# Clanker

Clanker is a bring-your-own-key terminal chat app and agent harness. Its Rust core runs a sandboxed Luau VM, streams from OpenAI-compatible, OpenAI Responses, Anthropic, and Gemini providers (with API keys or Rust-managed subscription OAuth), and supports MCP as both a client and a server. The built-in Lua config is a complete chat app. You can change or replace its chat loop, prompts, tools, commands, keys, and layout.

![Clanker terminal chat](docs/screen-chat.png)

## Quickstart

1. Download the archive for your platform from [GitHub Releases](https://github.com/Nightfire390/clanker/releases) when binaries are available. Release targets are Linux x86-64 (GNU), macOS Apple silicon and Intel, and Windows x86-64 (MSVC). Compare the archive's SHA-256 hash with `SHA256SUMS` before extracting it, then put `clanker` (or `clanker.exe` on Windows) on your `PATH`.
2. Set a provider key and open Clanker. For example, in a Bash-compatible shell:

   ```bash
   export OPENAI_API_KEY=your-key
   clanker
   ```

   In PowerShell, set `$env:OPENAI_API_KEY = "your-key"` and run `clanker`. You can use `ANTHROPIC_API_KEY` or `GEMINI_API_KEY` instead — or sign in with your ChatGPT subscription via `clanker auth login chatgpt` and run `clanker -p chatgpt`. For local endpoints or opt-in Grok OAuth, see [provider setup](docs/manual/02-providers.md).
3. Type a message and press **Enter**. Press **F1** for help, **Ctrl+P** for the command palette, or **Esc** to interrupt a reply.

### Build from source

Install a stable Rust toolchain and the platform's C++ build tools for the vendored Luau compiler (GCC or Clang on Linux, Xcode Command Line Tools on macOS, or Visual Studio C++ Build Tools on Windows). From a checkout, run:

```bash
cargo build --locked --release --bin clanker
```

The binary is in `target/release/`. The release archives do not include `clanker-ref-mcp`, the test and example server. See the [MCP guide](docs/MCP.md) to build it separately.

## Use and customize

```bash
clanker -x "Summarise https://example.com"         # headless, one prompt
clanker --headless --json                         # read stdin; print events as JSON lines
clanker --list-runs                               # list saved conversations
clanker replay last                              # read the last transcript without re-execution
clanker --init                                    # write an editable config in the platform config directory
clanker auth login chatgpt                         # sign in with a ChatGPT subscription (OAuth)
clanker auth status                                # check OAuth sign-in status (never prints tokens)
clanker mcp-serve --config examples/mcp-server.lua # expose Lua tools over MCP stdio
```

- **Terminal UI.** Split the view to stream two conversations at once. Use the [Vim input editor](docs/manual/05-vim.md), navigate and copy with the [transcript cursor](docs/manual/06-transcript.md), or define your own [layouts and panes](docs/manual/10-layouts-and-panes.md).
- **Runs and reminders.** Conversations are append-only JSONL event logs. Replay reads the recorded events without running tools or calling the model. Scheduled reminders survive restarts.
- **Lua config.** Start with [defaults plus overrides](examples/minimal.lua) or a [small agent from scratch](examples/from-scratch.lua). Edits hot-reload in the TUI. Run `clanker --check-config` to check the config without opening the TUI.

## Security boundaries

- **No shell or dynamic code execution.** There is no `io`, `os.execute`, or dynamic `load`. Clanker only spawns the MCP servers named by the config author. The model can call only the tools the config exposes.
- **Files are opt-in.** Configs can allow specific directories. Access is read-only unless the config enables writes, and paths are checked after resolving symlinks. No shipped tool reads or writes files.
- **Network, keys, and OAuth.** Lua's HTTP client limits requests to public addresses and applies size and time caps. Keep API keys in the environment or `secrets.toml`, not in the Lua config; subscription OAuth tokens live strictly on the Rust side under `<data-dir>/auth/` (`0700`/`0600`) and are never exposed to Lua or the model. Both `<data-dir>/auth/` and `secrets.toml` are hard-blocked from `h.api.fs`.

See [files, HTTP, and the security model](docs/manual/16-files-http-security.md) for details.

## Documentation

| Start here | Covers |
| --- | --- |
| [User manual](docs/MANUAL.md) | Setup, providers, the terminal UI, replay, and CLI flags |
| [Configuration guide](docs/CONFIG.md) and [examples](examples/) | Defaults, custom tools, keymaps, layouts, and a complete minimal agent |
| [Lua API reference](docs/API.md) and [Luau types](docs/clanker.d.luau) | Every `h.api` function, runnable examples, and editor completion |
| [MCP guide](docs/MCP.md) | Attach stdio or HTTP servers, or serve Clanker's tools to another client |

See a [headless session and replay](docs/headless.txt), or reproduce the screenshots without a provider key using the [capture script](docs/capture.sh) and its mock model.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --bins
cargo test --locked --all-targets --no-fail-fast
```

The debug build is required because some tests run the `clanker-ref-mcp` helper as a subprocess. GitHub Actions uploads Rust test coverage as a `rust-coverage` artifact. To generate HTML coverage locally in Bash, install `cargo-llvm-cov` and the `llvm-tools-preview` Rust component, then build and test with the same instrumentation:

```bash
source <(cargo llvm-cov show-env --sh)
cargo llvm-cov clean --workspace
cargo build --locked --bins
cargo test --locked --all-targets --no-fail-fast
cargo llvm-cov report --html
```

Regenerate the API reference with `cargo run --locked -- --api-docs` and the Luau types with `cargo run --locked -- --api-types`. The test suite checks the documentation and runs its examples.

## License

Clanker is free software: you can redistribute it and/or modify it under the
terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later version.

Copyright (C) 2026 Aaditya Kansal

See the [LICENSE](LICENSE) file for the full text.
