local Player = require("bad-apple.player")
local convert = require("bad-apple.convert")
local paths = require("bad-apple.paths")

local M = {}

local defaults = {
  engine_path = nil,
  encoder_path = nil,
  movie_path = nil,
  audio_path = nil,
  asset_version = 4,
  release_base = "https://github.com/satotek/bad-apple.nvim/releases/latest/download",
  source_url = "https://archive.org/download/nicovideo-sm8628149/nicovideo-sm8628149_4c8a655c13612a596d6b97c58797d3c622adebddc6436264e47e615fdccb9d21.mp4",
  open = "current",
  transport = nil,
  rpc_notify = false,
  muted = false,
  style = "braille",
  theme = "default",
  invert = "auto",
  dither = false,
  loop = false,
  close_on_end = true,
  speed = 1.0,
  volume = 1.0,
  show_fps = false,
  hide_cursor = true,
  cell_aspect = 0.5,
  winbar = true,
  float = {
    width = 0.85,
    height = 0.85,
    border = "rounded",
  },
}

local options = vim.deepcopy(defaults)
local player = nil

function M.setup(user_options)
  options = vim.tbl_deep_extend("force", defaults, user_options or {})
end

local function start_player(source, play_options, transport)
  if player then
    player:stop()
  end
  local merged = play_options and vim.tbl_deep_extend("force", options, play_options) or options
  player = Player.new(merged, function(stopped_player)
    if player == stopped_player then
      player = nil
    end
  end, transport)
  player:start(source)
end

local function is_external_transport(merged)
  if merged.transport == "external" then
    return true
  end
  if merged.transport == nil and vim.g.bad_apple_external == true then
    return true
  end
  return false
end

function M.play(source, play_options)
  local merged = play_options and vim.tbl_deep_extend("force", options, play_options) or options

  if is_external_transport(merged) then
    local external_options = vim.deepcopy(merged)
    external_options._notify_start = true
    start_player(source, external_options, require("bad-apple.external"))
    return
  end

  if source then
    convert.prepare(source, merged, function(resolved_movie, resolved_audio)
      local next_options = vim.deepcopy(merged)
      if resolved_audio ~= nil then
        next_options.audio_path = resolved_audio
      end
      start_player(resolved_movie, next_options)
    end)
    return
  end

  if not options.engine_path and not options.movie_path and not options.audio_path then
    local stale = not paths.is_current(options.asset_version)
    local missing = not paths.resolve_engine() or not paths.resolve_movie() or not paths.resolve_audio()
    if stale or missing then
      require("bad-apple.install").install(stale, options, function()
        start_player(nil, play_options)
      end)
      return
    end
  end

  start_player(nil, play_options)
end

-- Play without spawning bav-engine: the host decodes frames itself and feeds
-- them through feed_patch/feed_metadata (see lua/bad-apple/external.lua).
-- Asset installation and video conversion are skipped in this mode.
function M.play_external(play_options)
  start_player(nil, play_options, require("bad-apple.external"))
end

function M.feed_metadata(metadata)
  require("bad-apple.external").feed_metadata(metadata)
end

function M.feed_patch(rows, total_rows, frame_index)
  return require("bad-apple.external").feed_patch(rows, total_rows, frame_index)
end

function M.feed_ended()
  require("bad-apple.external").feed_ended()
end

function M.feed_state(state)
  require("bad-apple.external").feed_state(state)
end

function M.drain_commands()
  return require("bad-apple.external").drain_commands()
end

function M.stop()
  if player then
    local current = player
    player = nil
    current:stop()
  end
end

function M.toggle_pause()
  if player then
    player:toggle_pause()
  end
end

function M.install(force, on_done)
  require("bad-apple.install").install(force, options, on_done)
end

return M
