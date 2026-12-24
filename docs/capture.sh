#!/usr/bin/env bash
# Regenerates the real captures in docs/ from the release binary running the
# BUILT-IN DEFAULT CONFIG (no init.lua) against the local mock model server
# (examples/mock_server.rs), so no API key is needed:
#   docs/headless.txt     headless run (-x ... --linger), --list-runs, replay
#   docs/screen-*.txt     TUI pane text (intermediate, not committed) (tmux capture-pane -p), incl. screen-vim.txt
#                         and screen-transcript.txt
#   docs/screen-*.ansi    same with colours (intermediate, not committed); docs/screen-*.png rendered by ansi2png.py
#   docs/screen-layout.*  the same mock, running examples/layout.lua
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --quiet --example mock_server
cargo build --release --quiet
D=$(mktemp -d)
PORT=${PORT:-8797}
S=clankercap$$
target/release/examples/mock_server 127.0.0.1:$PORT >"$D/mock.log" 2>&1 &
MOCK=$!
trap 'kill $MOCK 2>/dev/null; tmux kill-session -t $S 2>/dev/null || true' EXIT
sleep 0.5
export XDG_CONFIG_HOME="$D/cfg" OPENAI_BASE_URL="http://127.0.0.1:$PORT/v1" OPENAI_API_KEY=dummy MODEL=mock
unset ANTHROPIC_API_KEY GEMINI_API_KEY BRAVE_API_KEY TAVILY_API_KEY SEARXNG_URL NO_COLOR || true
B=target/release/clanker

# ---- headless ---------------------------------------------------------------
H=docs/headless.txt
{
  echo '$ clanker -x "Hello! Show me some markdown" -x "Please remind me to stretch" --linger 8'
  $B --data-dir "$D/h" -x "Hello! Show me some markdown" -x "Please remind me to stretch" --linger 8 2>&1
  echo "[exit $?]"; echo
  echo '$ clanker --list-runs'; $B --data-dir "$D/h" --list-runs; echo
  echo '$ clanker replay last'; $B --data-dir "$D/h" replay last
} >"$H"

# ---- TUI --------------------------------------------------------------------
tmux new-session -d -s $S -x 110 -y 34 \
  "COLORTERM=truecolor TERM=xterm-256color $B --data-dir $D/t; sleep 30"
k() { tmux send-keys -t $S "$@"; }
cap() { # cap FILE TITLE
  { echo "===== $2 ====="; tmux capture-pane -p -t $S | sed -E 's/ +$//'; echo; } >>"$1"
}
snap() { # snap NAME
  tmux capture-pane -e -N -p -t $S >"docs/$1.ansi"
  python3 docs/ansi2png.py "docs/$1.ansi" "docs/$1.png"
}
M=docs/screen-chat.txt; : >"$M"
sleep 2; cap $M "1. Startup with the built-in default config (no init.lua): welcome, status line from Lua"; snap screen-welcome
k "Hello! Show me some markdown" Enter; sleep 0.8; cap $M "2. Mid-stream: spinner and live tokens"
sleep 4.5; cap $M "3. Finished reply (markdown rendering)"; snap screen-chat

R=docs/screen-reminder.txt; : >"$R"
k "Please remind me to stretch" Enter; sleep 3.5
cap $R "R1. The model calls the harness_schedule_add system tool (durable schedule, 'remind' handler from clanker.defaults)"
sleep 7; cap $R "R2. 5 s later the schedule fires: the handler wakes the conversation and the model answers"; snap screen-reminder

U=docs/screen-ui.txt; : >"$U"
k "/"; sleep 0.4; cap $U "U1. '/': slash commands defined in Lua (clanker.defaults via h.api.ui.command)"
k "th"; sleep 0.3; k Tab; sleep 0.4; cap $U "U2. '/th' + Tab: '/theme ' with argument completion"
k Escape C-u; sleep 0.2
k C-p; sleep 0.4; cap $U "U3. Ctrl+P: command palette"; k Escape; sleep 0.2
k F1; sleep 0.4; cap $U "U4. F1: keys (h.api.keymap.set) and commands"; k Escape; sleep 0.2
k F4; sleep 0.4; k Down Down; sleep 0.5; cap $U "U5. F4: theme picker (h.api.ui.pick) with live preview"; snap screen-theme-picker
k Escape; sleep 0.3; k "/theme tokyonight" Enter; sleep 0.6; snap screen-theme-tokyonight
k "/theme default" Enter; sleep 0.4

V=docs/screen-vim.txt; : >"$V"
k "/vim on" Enter; sleep 0.5
k i "Hello! Show me some markdown" Escape; sleep 0.3; k Enter; sleep 5
k i "Explain borrow checking" ; sleep 0.2; k Escape; sleep 0.4; k 0 w v e; sleep 0.4
cap $V "V1. /vim on: starts in NORMAL; 'i' typed the draft, Enter in normal mode sent it; 'v e' selects a word"; snap screen-vim-normal
k Escape; sleep 0.3; k Space; sleep 0.6
cap $V "V2. <Space> (leader) pressed: which-key lists the pending mappings (h.api.keymap.set in clanker.defaults)"; snap screen-vim-whichkey
sleep 1.2; k ":t"; sleep 0.5
cap $V "V3. ':t' - the command line never pops a list while typing (:q<Enter> would not flash one either)"
k Tab; sleep 0.5
cap $V "V3b. Tab: the menu opens (first match completed); Tab / S-Tab cycle, Esc closes it"; snap screen-vim-cmdline
k Escape; sleep 0.2; k Escape; sleep 0.3; k g g d G; sleep 0.2
k i "alpha one" Enter "beta two" Enter "gamma three" Escape; sleep 0.3; k g g 0 C-v j j l l; sleep 0.4
cap $V "V4. Visual block: Ctrl-v j j l l (V-BLOCK); I / A / c / d / y / r work on the rectangle"; snap screen-vim-block
k Escape; sleep 0.3; k g g; sleep 0.2; k q a; sleep 0.2; k A "!" Escape; sleep 0.3; k j; sleep 0.4
cap $V "V5. q a: recording into register a (the footer shows 'recording @a'); q stops, @a replays"; snap screen-vim-recording
k q; sleep 0.2; k "2@a"; sleep 0.4
cap $V "V6. 2@a replayed the macro on the next lines"
k g g d G; sleep 0.2; k ":vim off" Enter; sleep 0.4
cap $V "V7. :vim off: back to the standard editor"
sleep 4

X=docs/screen-transcript.txt; : >"$X"
k C-k; sleep 0.4; k "[" "c"; sleep 0.2; k j l l l; sleep 0.4
cap $X "X1. Ctrl+K: the transcript has the keyboard (TRANSCRIPT badge, cursor line); [c jumped to a code block"; snap screen-transcript-cursor
k V j j; sleep 0.4
cap $X "X2. V j j: a linewise visual selection in the transcript (T-V-LINE)"; snap screen-transcript-visual
k y; sleep 0.3; cap $X "X3. y: yanked into the registers and the system clipboard (OSC 52); the code is copied without the box chrome"
k "/" m o c k; sleep 0.4; cap $X "X4. /mock: incremental search highlights every match"
k Enter; sleep 0.2; k n; sleep 0.4
cap $X "X5. Enter, n: next match; matches stay highlighted"; snap screen-transcript-search
k Escape; sleep 0.2; k Escape; sleep 0.3
cap $X "X6. Esc clears the highlight, Esc again gives the keyboard back to the input"

P=docs/screen-parallel.txt; : >"$P"
k "/split" Enter; sleep 0.6
k "Hello from the second pane" Enter; sleep 0.1; k M-Left; sleep 0.1
k "And hello again from the first" Enter; sleep 0.9
cap $P "P1. /split: two conversations side by side, both streaming at once (parallel runs)"; snap screen-parallel
sleep 5; cap $P "P2. Both finished"
k "/quit" Enter; sleep 1; cap $M "4. After /quit: terminal restored, runs saved"
echo '$ clanker --list-runs   (after the TUI session)' >>"$H"; $B --data-dir "$D/t" --list-runs >>"$H"

# ---- layout (examples/layout.lua: panes, ASCII borders and glyphs) ----------
tmux kill-session -t $S 2>/dev/null || true
tmux new-session -d -s $S -x 110 -y 34 \
  "COLORTERM=truecolor TERM=xterm-256color $B --data-dir $D/l --config examples/layout.lua; sleep 30"
sleep 2; k "Hello! Show me some markdown" Enter; sleep 5
L=docs/screen-layout.txt; : >"$L"
cap $L "L1. examples/layout.lua: a sidebar of Lua panes (schedules, tools, context), ASCII borders and glyphs"; snap screen-layout
k "/quit" Enter; sleep 1
echo "mock server log:"; cat "$D/mock.log"
echo "wrote $H docs/screen-*.txt docs/screen-*.ansi docs/screen-*.png"
