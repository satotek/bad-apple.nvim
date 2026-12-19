local paths = require("bad-apple.paths")

local M = {}
local converting = {}

function M.prepare(source_path, options, on_ready)
  local expanded = vim.fn.fnamemodify(vim.fn.expand(source_path), ":p")
  if paths.is_bav_path(expanded) then
    on_ready(expanded, options.audio_path)
    return
  end

  local stat = vim.uv.fs_stat(expanded)
  if not stat or stat.type ~= "file" then
    error("video file was not found: " .. source_path)
  end

  local mtime_sec = stat.mtime and stat.mtime.sec or 0
  local key = vim.fn.sha256(string.format("%s:%d:%d", expanded, stat.size, mtime_sec)):sub(1, 16)
  local directory = paths.cache_dir() .. "/" .. key
  local movie = directory .. "/movie.bav.gz"
  local audio = directory .. "/audio.mp3"

  if vim.fn.filereadable(movie) == 1 then
    local cached_audio = vim.fn.filereadable(audio) == 1 and audio or false
    on_ready(movie, cached_audio)
    return
  end

  if converting[key] then
    vim.notify("bad-apple.nvim: video conversion is already in progress", vim.log.levels.INFO)
    return
  end

  local encoder = paths.resolve_encoder(options.encoder_path)
  if not encoder then
    error("bav-encode was not found; build bav-encode or run :BadApple first")
  end
  if vim.fn.executable("ffmpeg") ~= 1 then
    error("ffmpeg is required to play non-BAV video files")
  end

  vim.fn.mkdir(directory, "p")
  converting[key] = true
  vim.notify("bad-apple.nvim: converting " .. vim.fn.fnamemodify(expanded, ":t") .. " to BAV3...", vim.log.levels.INFO)

  vim.system({ encoder, "--video", expanded, movie, audio }, { text = true }, function(result)
    vim.schedule(function()
      converting[key] = nil
      if result.code ~= 0 then
        local message = vim.trim(result.stderr ~= "" and result.stderr or "video conversion failed")
        vim.notify("bad-apple.nvim: " .. message, vim.log.levels.ERROR)
        return
      end
      local extracted_audio = vim.fn.filereadable(audio) == 1 and audio or false
      on_ready(movie, extracted_audio)
    end)
  end)
end

return M
