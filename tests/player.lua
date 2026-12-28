vim.opt.runtimepath:append(vim.fn.getcwd())

local source = assert(vim.env.BAD_APPLE_TEST_MOVIE, "BAD_APPLE_TEST_MOVIE is required")
local bad_apple = require("bad-apple")

-- Configure window options and guicursor beforehand to verify restoration after stop().
local initial_win = vim.api.nvim_get_current_win()
local initial_guicursor = vim.o.guicursor
vim.wo[initial_win].number = true
vim.wo[initial_win].signcolumn = "yes"
vim.wo[initial_win].wrap = true

bad_apple.setup({
  engine_path = vim.env.BAD_APPLE_TEST_ENGINE,
  encoder_path = vim.env.BAD_APPLE_TEST_ENCODER,
})
bad_apple.play(source)

local rendered = vim.wait(5000, function()
  local buffer = vim.fn.bufnr("bad-apple://player")
  return buffer >= 0 and vim.api.nvim_buf_line_count(buffer) > 1
end, 20)

assert(rendered, "player did not render a frame within five seconds")
assert(vim.o.guicursor:find("BadAppleCursor") ~= nil, "cursor was not hidden while player buffer is active")

local buffer = vim.fn.bufnr("bad-apple://player")
local window = vim.fn.bufwinid(buffer)
assert(vim.bo[buffer].undolevels == -1, "undolevels must be -1 to avoid unbounded undo history")

local mappings = {}
for _, key in ipairs({ "h", "l", "r", "i", "d", "s", "c", "f", "?", "L", "[", "]", "+", "-", "5", "<Space>" }) do
  local mapping = vim.fn.maparg(key, "n", false, true)
  assert(type(mapping.callback) == "function", key .. " mapping was not installed")
  mappings[key] = mapping.callback
end

-- Verify winbar shows progress metadata and slim hint.
local winbar_ready = vim.wait(2000, function()
  local bar = vim.wo[window].winbar
  return bar:find("Bad Apple!!") ~= nil and bar:find("/") ~= nil and bar:find("?:help", 1, true) ~= nil
end, 20)
assert(winbar_ready, "winbar did not render playback metadata")

-- Verify relative seek and percentage jump (0-9) both update frames.
local before_seek = table.concat(vim.api.nvim_buf_get_lines(buffer, 0, -1, false), "\n")
mappings.l()
local sought = vim.wait(2000, function()
  return table.concat(vim.api.nvim_buf_get_lines(buffer, 0, -1, false), "\n") ~= before_seek
end, 20)
assert(sought, "player did not render a different frame after seeking")

mappings["5"]()
local jumped = vim.wait(2000, function()
  return vim.wo[window].winbar:find("00:00 /") == nil
end, 20)
assert(jumped, "player did not jump on percentage seek key '5'")

-- Verify invert, dither, style (half-block), theme, FPS stats, help overlay, loop, speed, and volume controls.
mappings.i()
assert(vim.wo[window].winbar:find("INV") ~= nil, "invert flag was not shown in winbar")
mappings.d()
assert(vim.wo[window].winbar:find("DITHER") ~= nil, "dither flag was not shown in winbar")
mappings.L()
assert(vim.wo[window].winbar:find("LOOP") ~= nil, "loop flag was not shown in winbar")
mappings["]"]()
assert(vim.wo[window].winbar:find("1.25x") ~= nil, "speed indicator was not shown in winbar")
mappings["["]()
mappings["-"]()
assert(vim.wo[window].winbar:find("VOL:90%%", 1, true) ~= nil, "volume indicator was not shown in winbar")
mappings["+"]()

mappings.f()
assert(vim.wo[window].winbar:find("fps #", 1, true) ~= nil, "measured FPS stats were not shown in winbar")
mappings.f()

mappings.c()
assert(vim.wo[window].winbar:find("MONO") ~= nil, "theme preset MONO was not shown in winbar")
mappings.c()
assert(vim.wo[window].winbar:find("CRT") ~= nil, "theme preset CRT was not shown in winbar")

local wins_before_help = #vim.api.nvim_list_wins()
mappings["?"]()
assert(#vim.api.nvim_list_wins() == wins_before_help + 1, "help popup did not open")
mappings["?"]()
assert(#vim.api.nvim_list_wins() == wins_before_help, "help popup did not close")

mappings.s()
assert(vim.wo[window].winbar:find("BLOCK") ~= nil, "half-block flag was not shown in winbar")
local rendered_block = vim.wait(2000, function()
  local text = table.concat(vim.api.nvim_buf_get_lines(buffer, 0, -1, false), "")
  return text:find("[█▀▄]") ~= nil
end, 20)
assert(rendered_block, "half-block style did not render block glyphs")

mappings.s()
mappings.i()
mappings.d()
mappings.L()

mappings.h()
mappings.r()
mappings["<Space>"]()
mappings["<Space>"]()

-- Verify shrinking both width and height trims trailing buffer lines.
-- Open splits so set_width / set_height actually shrink the player window.
vim.cmd("botright split")
vim.cmd("wincmd k")
vim.cmd("botright vsplit")
vim.cmd("wincmd h")
local initial_lines = vim.api.nvim_buf_line_count(buffer)
local target_width = math.max(vim.api.nvim_win_get_width(window) - 6, 20)
local target_height = math.max(initial_lines - 3, 8)
vim.api.nvim_win_set_width(window, target_width)
vim.api.nvim_win_set_height(window, target_height)
local expected_width = vim.api.nvim_win_get_width(window)
local expected_height = vim.api.nvim_win_get_height(window)
assert(expected_height < initial_lines, "test setup failed to shrink window height")
vim.api.nvim_exec_autocmds("WinResized", {})
local resized = vim.wait(2000, function()
  local lines = vim.api.nvim_buf_get_lines(buffer, 0, -1, false)
  return #lines == expected_height and vim.fn.strchars(lines[1]) == expected_width
end, 20)
assert(resized, "player did not rerender and trim lines to the resized window")
assert(vim.api.nvim_buf_is_valid(buffer), "player exited while handling controls")

bad_apple.stop()

-- Verify window options and guicursor are restored after stop() in current-window mode.
assert(vim.wo[initial_win].number == true, "window 'number' option was not restored")
assert(vim.wo[initial_win].signcolumn == "yes", "window 'signcolumn' option was not restored")
assert(vim.wo[initial_win].wrap == true, "window 'wrap' option was not restored")
assert(vim.o.guicursor == initial_guicursor, "guicursor was not restored after stop()")

-- Verify floating window mode opens, renders, and closes cleanly.
bad_apple.play(source, { open = "float" })
local float_rendered = vim.wait(5000, function()
  local float_buf = vim.fn.bufnr("bad-apple://player")
  if float_buf < 0 then
    return false
  end
  local float_win = vim.fn.bufwinid(float_buf)
  if float_win < 0 then
    return false
  end
  local config = vim.api.nvim_win_get_config(float_win)
  return config.relative ~= "" and vim.api.nvim_buf_line_count(float_buf) > 1
end, 20)
assert(float_rendered, "floating window mode did not render a frame")

local float_win = vim.fn.bufwinid(vim.fn.bufnr("bad-apple://player"))
bad_apple.stop()
assert(not vim.api.nvim_win_is_valid(float_win), "floating window was not closed on stop()")
assert(vim.o.guicursor == initial_guicursor, "guicursor was not restored after float stop()")

-- Optional: verify close_on_end = false pauses on the final frame with a short movie.
local short_movie = vim.env.BAD_APPLE_TEST_SHORT_MOVIE
if short_movie and short_movie ~= "" then
  bad_apple.play(short_movie, { close_on_end = false })
  local paused_at_end = vim.wait(5000, function()
    local b = vim.fn.bufnr("bad-apple://player")
    if b < 0 then
      return false
    end
    local w = vim.fn.bufwinid(b)
    return w >= 0 and vim.wo[w].winbar:find("⏹", 1, true) ~= nil
  end, 20)
  assert(paused_at_end, "close_on_end=false did not pause on final frame")
  bad_apple.stop()
end

-- Optional: verify playing a raw video file (.mp4) converts, caches, and renders.
local test_video = vim.env.BAD_APPLE_TEST_VIDEO
if test_video and test_video ~= "" then
  bad_apple.play(test_video)
  local converted_rendered = vim.wait(10000, function()
    local b = vim.fn.bufnr("bad-apple://player")
    return b >= 0 and vim.api.nvim_buf_line_count(b) > 1
  end, 50)
  assert(converted_rendered, "non-BAV video file did not convert and render")
  bad_apple.stop()
end

-- Verify :BadAppleInstall command is registered with bang support.
vim.cmd("runtime plugin/bad-apple.lua")
local install_cmd = vim.api.nvim_get_commands({})["BadAppleInstall"]
assert(install_cmd and install_cmd.bang == true, ":BadAppleInstall! command was not registered")

-- Verify the engine protocol parser reports mismatch / malformed packets via on_error.
local Engine = require("bad-apple.engine")
local function u16_le(n)
  return string.char(n % 256, math.floor(n / 256) % 256)
end
local function u32_le(n)
  return string.char(
    n % 256,
    math.floor(n / 256) % 256,
    math.floor(n / 65536) % 256,
    math.floor(n / 16777216) % 256
  )
end
local function frame_packet(payload)
  return u32_le(#payload) .. payload
end
local function capture_parser()
  local events = { errors = {}, patches = {}, metadata = nil, ended = false }
  local parser = Engine.new_parser({
    on_metadata = function(metadata)
      events.metadata = metadata
    end,
    on_patch = function(rows, total_rows, frame_index)
      events.patches[#events.patches + 1] = {
        rows = rows,
        total_rows = total_rows,
        frame_index = frame_index,
      }
    end,
    on_ended = function()
      events.ended = true
    end,
    on_error = function(reason)
      events.errors[#events.errors + 1] = reason
    end,
  })
  return parser, events
end

-- 1) v0.6.0-style FRAME_PATCH without prior MESSAGE_METADATA.
local parser1, events1 = capture_parser()
local legacy_payload = string.char(1) .. u32_le(0) .. u16_le(1) .. u16_le(0) .. u32_le(3) .. "abc"
parser1:consume(frame_packet(legacy_payload))
assert(#events1.errors == 1, "legacy v0.6.0 packet without metadata must trigger on_error")

-- 2) MESSAGE_METADATA with unsupported protocol version (99).
local parser2, events2 = capture_parser()
local future_meta = string.char(2) .. u16_le(30) .. u32_le(100) .. u16_le(480) .. u16_le(360) .. u16_le(99)
parser2:consume(frame_packet(future_meta))
assert(#events2.errors == 1, "unsupported protocol_version must trigger on_error")

-- 3) Backward-compatible 11-byte MESSAGE_METADATA (v0.7.0) is accepted, a valid
--    patch is delivered, then a malformed/newline patch is rejected.
local parser3, events3 = capture_parser()
local v070_meta = string.char(2) .. u16_le(30) .. u32_le(100) .. u16_le(480) .. u16_le(360)
parser3:consume(frame_packet(v070_meta))
assert(
  events3.metadata ~= nil and events3.metadata.fps == 30 and events3.metadata.frame_count == 100,
  "v0.7.0 11-byte metadata must remain compatible"
)
assert(#events3.errors == 0, "v0.7.0 metadata must not error")
local valid_patch = string.char(1)
  .. u32_le(0)
  .. u16_le(1)
  .. u16_le(1)
  .. u16_le(0)
  .. u32_le(3)
  .. "abc"
parser3:consume(frame_packet(valid_patch))
assert(#events3.patches == 1 and events3.patches[1].rows[0] == "abc", "valid patch must be delivered")
local newline_patch = string.char(1) .. u32_le(1) .. u16_le(1) .. u16_le(1) .. u16_le(0) .. u32_le(3) .. "a\nb"
parser3:consume(frame_packet(newline_patch))
assert(#events3.errors == 1, "newline inside frame row must trigger on_error")

-- 4) Truncated row payload inside FRAME_PATCH after valid metadata.
local parser4, events4 = capture_parser()
local v2_meta = string.char(2) .. u16_le(30) .. u32_le(100) .. u16_le(480) .. u16_le(360) .. u16_le(2)
parser4:consume(frame_packet(v2_meta))
assert(events4.metadata ~= nil and #events4.errors == 0, "v2 metadata must be accepted")
local truncated_patch = string.char(1) .. u32_le(1) .. u16_le(1) .. u16_le(1) .. u16_le(0) .. u32_le(10) .. "short"
parser4:consume(frame_packet(truncated_patch))
assert(#events4.errors == 1, "truncated row payload must trigger on_error")

-- 5) A transport invoking callbacks.on_error must make Player:fail_protocol
--    notify an ERROR mentioning :BadAppleInstall! and stop the player cleanly.
local Player = require("bad-apple.player")
local captured_callbacks = nil
local fake_transport = {
  start = function(_, _, _, _, cb)
    captured_callbacks = cb
    return {
      send = function()
        return true
      end,
      stop = function() end,
    }
  end,
}
local original_notify = vim.notify
local notifications = {}
vim.notify = function(message, level)
  notifications[#notifications + 1] = { message = message, level = level }
end
local stopped = false
local player = Player.new({
  open = "current",
  style = "braille",
  theme = "default",
  invert = false,
  dither = false,
  loop = false,
  close_on_end = true,
  speed = 1.0,
  volume = 1.0,
  show_fps = false,
  hide_cursor = true,
  cell_aspect = 0.5,
  winbar = true,
}, function()
  stopped = true
end, fake_transport)
player:start(nil)
assert(captured_callbacks ~= nil, "fake transport did not receive callbacks")
captured_callbacks.on_error("simulated protocol mismatch")
local failed = vim.wait(2000, function()
  return stopped
end, 20)
vim.notify = original_notify
assert(failed, "Player:fail_protocol must stop the player cleanly")
assert(#notifications == 1, "fail_protocol must notify exactly once")
assert(
  notifications[1].level == vim.log.levels.ERROR,
  "fail_protocol notification must be at ERROR level"
)
assert(
  notifications[1].message:find(":BadAppleInstall!", 1, true) ~= nil,
  "fail_protocol notification must mention :BadAppleInstall!"
)
assert(
  notifications[1].message:find("simulated protocol mismatch", 1, true) ~= nil,
  "fail_protocol notification must include the error reason"
)
assert(vim.fn.bufnr("bad-apple://player") == -1, "fail_protocol must close the player buffer")

print("player integration test passed")
