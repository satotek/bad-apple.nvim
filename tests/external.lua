vim.opt.runtimepath:append(vim.fn.getcwd())

local bad_apple = require("bad-apple")
local external = require("bad-apple.external")

local notified = {}
local original_rpcnotify = vim.rpcnotify
vim.rpcnotify = function(channel, event, command)
  notified[#notified + 1] = { channel = channel, event = event, command = command }
end

bad_apple.setup({})
bad_apple.play_external({
  muted = true,
  style = "block",
  invert = true,
  dither = true,
  loop = true,
  close_on_end = false,
  speed = 1.25,
  volume = 0.9,
  cell_aspect = 0.6,
  rpc_notify = true,
})

-- Initial viewport and non-default settings must be queued for the host so it
-- starts in sync with Player's UI state.
local initial_commands = external.drain_commands()
local has_resize = false
for _, command in ipairs(initial_commands) do
  if command:match("^resize %d+ %d+$") then
    has_resize = true
  end
end
assert(has_resize, "initial resize command must be queued for the host")
for _, expected in ipairs({
  "m",
  "style block",
  "invert 1",
  "dither 1",
  "loop 1",
  "end_pause 1",
  "speed 1.2500",
  "volume 0.9000",
  "aspect 0.6000",
}) do
  assert(vim.tbl_contains(initial_commands, expected), "initial command not queued: " .. expected)
end
assert(#notified == #initial_commands, "rpc_notify must push each emitted command")
assert(
  notified[1].channel == 0 and notified[1].event == "bad_apple_command",
  "rpc_notify must broadcast on bad_apple_command by default"
)

bad_apple.feed_metadata({ fps = 12, frame_count = 100, cols = 16, rows = 2 })

local buffer = vim.fn.bufnr("bad-apple://player")
assert(buffer >= 0, "external player buffer was not created")
local window = vim.fn.bufwinid(buffer)
assert(window >= 0, "external player window was not created")
assert(vim.wo[window].winbar:find("MUTE", 1, true) ~= nil, "initial muted=true must reflect in winbar")

-- External transport flushes synchronously on the main loop without needing vim.wait.
local returned_commands = bad_apple.feed_patch({ [0] = "hello wasm", [1] = "second line" }, 2, 0)
local lines = vim.api.nvim_buf_get_lines(buffer, 0, -1, false)
assert(
  lines[1] == "hello wasm" and lines[2] == "second line",
  "feed_patch must synchronously render rows into the player buffer"
)
assert(#returned_commands == 0, "feed_patch must return empty command list when none are queued")

-- Player control commands can be collected in the same RPC call via feed_patch().
bad_apple.toggle_pause()
local piggybacked = bad_apple.feed_patch({ [0] = "frame 1" }, 2, 1)
assert(
  vim.tbl_contains(piggybacked, "p"),
  "feed_patch must return queued control commands in the same round-trip"
)
assert(#external.drain_commands() == 0, "feed_patch must drain queued commands")

-- Host-driven state updates must sync winbar without echoing commands back to the host.
bad_apple.feed_state({
  paused = false,
  muted = false,
  inverted = false,
  style = "braille",
  speed = 1.5,
  volume = 1.0,
})
local synced_bar = vim.wo[window].winbar
assert(synced_bar:find("▶", 1, true) ~= nil, "feed_state must update paused icon")
assert(synced_bar:find("MUTE", 1, true) == nil, "feed_state must clear MUTE flag")
assert(synced_bar:find("INV", 1, true) == nil, "feed_state must clear INV flag")
assert(synced_bar:find("BLOCK", 1, true) == nil, "feed_state must clear BLOCK flag")
assert(synced_bar:find("1.5x", 1, true) ~= nil, "feed_state must update speed indicator")
assert(#external.drain_commands() == 0, "feed_state must not echo commands back to the host")

bad_apple.feed_ended()
assert(
  vim.wo[window].winbar:find("⏹", 1, true) ~= nil,
  "feed_ended must synchronously transition the player to the ended state"
)

bad_apple.stop()
assert(
  vim.tbl_contains(external.drain_commands(), "stop"),
  "stop() must queue a stop command for the host"
)
assert(
  notified[#notified].command == "stop",
  "rpc_notify must emit stop command on player stop()"
)
assert(vim.fn.bufnr("bad-apple://player") == -1, "player buffer must be closed on stop()")

-- Verify :BadApple / play() routes to the external transport and notifies "start"
-- when transport = "external" or vim.g.bad_apple_external = true.
bad_apple.setup({ transport = "external" })
bad_apple.play()
local start_cmds = external.drain_commands()
assert(start_cmds[1] == "start", "play() in external mode must emit 'start' first")
bad_apple.stop()
external.drain_commands()

bad_apple.setup({})
vim.g.bad_apple_external = true
vim.cmd("runtime plugin/bad-apple.lua")
vim.cmd("BadApple float")
local cmd_start_cmds = external.drain_commands()
assert(cmd_start_cmds[1] == "start", ":BadApple with g:bad_apple_external must emit 'start'")
local float_buf = vim.fn.bufnr("bad-apple://player")
local float_win = vim.fn.bufwinid(float_buf)
assert(
  float_win >= 0 and vim.api.nvim_win_get_config(float_win).relative ~= "",
  ":BadApple float must open a floating window in external mode"
)
bad_apple.stop()
vim.g.bad_apple_external = nil
vim.rpcnotify = original_rpcnotify

print("external transport test passed")
