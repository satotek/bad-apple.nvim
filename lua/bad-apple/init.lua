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

local function start_player(source, play_options)
  if player then
    player:stop()
  end
  local merged = play_options and vim.tbl_deep_extend("force", options, play_options) or options
  player = Player.new(merged, function(stopped_player)
    if player == stopped_player then
      player = nil
    end
  end)
  player:start(source)
end

function M.play(source, play_options)
  local merged = play_options and vim.tbl_deep_extend("force", options, play_options) or options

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
