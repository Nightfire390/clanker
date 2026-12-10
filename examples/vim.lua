-- Vim editing for the built-in chat agent, with mappings in the style of a
-- Neovim init.lua.
--   clanker --config examples/vim.lua
-- Or copy the lines you want into ~/.config/clanker/init.lua.
local api = h.api
local ui, map = api.ui, api.keymap.set

-- Options first: <leader> is expanded when a mapping is defined.
ui.set_option("leader", "<Space>")    -- the default; "," is popular too
ui.set_option("timeoutlen", 600)      -- ms to wait inside a key sequence
-- Vim starts in normal mode (the default). To start typing right away:
--   ui.set_option("vim.start_mode", "insert")
-- The `:` line shows its command menu only on Tab; for a list while you type:
--   ui.set_option("vim.cmdline_completion", "auto")

require("clanker.defaults").setup({ editor = "vim" })

-- Leave insert mode without reaching for Esc. "<Esc>" is replayed as a key
-- (not remapped), exactly like `inoremap jk <Esc>`.
map("i", "jk", "<Esc>", { desc = "normal mode" })

-- Enter: normal mode sends, insert mode adds a line, and :w sends (all
-- defaults). To make insert-mode Enter send as well, and use Shift-Enter or
-- <C-j> for lines:
--   map("i", "<CR>", "submit")
--   map("i", "<C-j>", "<CR>", { remap = false })
-- To keep normal-mode Enter for editing and send from <leader><CR> only:
--   map("n", "<CR>", "o<Esc>")
--   map("n", "<leader><CR>", "submit", { desc = "send" })

-- Transcript scrolling from the input (<C-k> moves the cursor into the
-- transcript itself; see below).
map("n", "<A-j>", "scroll_down")
map("n", "<A-k>", "scroll_up")
map("n", "<leader>g", "top", { desc = "transcript top" })
map("n", "<leader>G", "bottom", { desc = "transcript bottom" })

-- A Lua function; it receives { mode, lhs }.
map("n", "<leader>h", function(info)
  ui.notify("hello from " .. info.mode .. " " .. info.lhs)
end, { desc = "hello" })

-- Recursive mappings: Q runs whatever gg does, then dd.
map("n", "Q", "ggdG", { remap = true, desc = "clear draft" })

-- Same thing in visual mode, for two modes at once.
map({ "n", "v" }, "<leader>y", "y", { desc = "yank" })

-- The transcript cursor (modes "t" and "T"): <C-k> focuses it, then Vim
-- motions, / search, v V <C-v> and y work on the conversation, and yanks
-- land in the same registers as the input editor (p puts them). Tab
-- switches between draft and transcript; in the transcript, Y copies the
-- whole message and <leader>/ searches.
map({ "n", "transcript" }, "<Tab>", "toggle_focus", { desc = "focus" })
map("t", "Y", "yank_message", { desc = "copy msg" })
map("t", "<leader>/", "search_forward", { desc = "search" })
-- Copy only to the registers, never the system clipboard:
--   ui.set_option("clipboard", "none")

-- Remove a default you do not want.
api.keymap.del("n", "<leader>q")

-- Commands are typed with `:` in normal mode (there are no /commands in vim
-- mode): `:theme nord`, `:model`, `:new`, `:q` quits, `:w` sends, `:vim off`
-- returns to the standard editor. Tab opens the command menu. `/` and `?`
-- search the draft.
--
-- Macros (`qa ... q`, `@a`, `3@a`, `@@`), marks (`ma`, `` `a ``, `'a`, ``` `` ```)
-- and block selection (`<C-v>` then `I`, `A`, `c`, `d`, `y`, `r`) work like Vim.
--
-- UI text is yours to change, for example:
--   require("clanker.defaults").setup{
--     header = function(i) return (i.model or "no model") .. (i.tools and "" or " (tools off)") end,
--     text = { badges = { normal = "NORM", recording = "REC @{reg}" },
--              placeholder = { normal = "i to type · {cmd} for commands" } },
--   }
-- See docs/manual/08-options.md ("UI text").
