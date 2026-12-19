local paths = require("bad-apple.paths")

local M = {}
local installing = false

local function target()
  local os = vim.uv.os_uname().sysname
  local architecture = vim.uv.os_uname().machine
  local targets = {
    Darwin = {
      arm64 = "aarch64-apple-darwin",
    },
    Linux = {
      aarch64 = "aarch64-unknown-linux-gnu",
      arm64 = "aarch64-unknown-linux-gnu",
      x86_64 = "x86_64-unknown-linux-gnu",
    },
  }
  local release_target = targets[os] and targets[os][architecture]
  if not release_target then
    error(string.format("unsupported platform: %s/%s", os, architecture))
  end
  return release_target
end

local function run_async(command, on_success, on_error)
  vim.system(command, { text = true }, function(result)
    vim.schedule(function()
      if result.code == 0 then
        on_success()
      else
        local message = vim.trim(result.stderr ~= "" and result.stderr or "command failed")
        on_error(message)
      end
    end)
  end)
end

local function download_async(url, destination, on_success, on_error)
  local temporary = destination .. ".download"
  run_async({ "curl", "-fL", "--retry", "3", "-o", temporary, url }, function()
    local ok, err = vim.uv.fs_rename(temporary, destination)
    if not ok then
      vim.uv.fs_unlink(temporary)
      on_error(err or ("failed to save " .. destination))
      return
    end
    on_success()
  end, function(message)
    vim.uv.fs_unlink(temporary)
    on_error(message ~= "" and message or ("download failed: " .. url))
  end)
end

local function verify_movie_header(path)
  local file = io.open(path, "rb")
  if not file then
    return false, "generated movie file is unreadable"
  end
  local header = file:read(4)
  file:close()
  if not header or #header < 4 then
    return false, "generated movie file is truncated"
  end
  if path:lower():sub(-3) == ".gz" then
    local b1, b2 = header:byte(1, 2)
    if b1 == 0x1f and b2 == 0x8b then
      return true
    end
    return false,
      "bav-encode produced an outdated format (release assets may still be updating); retry :BadAppleInstall! shortly"
  end
  if header == "BAV3" then
    return true
  end
  return false, "generated movie is not BAV3 format; retry :BadAppleInstall! shortly"
end

local function run_steps(steps, index, on_complete, on_error)
  if index > #steps then
    on_complete()
    return
  end
  steps[index](function()
    run_steps(steps, index + 1, on_complete, on_error)
  end, on_error)
end

function M.install(force, options, on_done)
  if installing then
    vim.notify("bad-apple.nvim: installation is already in progress", vim.log.levels.INFO)
    return
  end
  if vim.fn.executable("curl") ~= 1 then
    error("curl is required to download the player and source PV")
  end
  if vim.fn.executable("ffmpeg") ~= 1 then
    error("ffmpeg is required for the first local media conversion")
  end

  local directory = paths.data_dir()
  vim.fn.mkdir(directory .. "/bin", "p")
  local engine = paths.installed_engine()
  local encoder = paths.installed_encoder()
  local source = paths.source_video()
  local movie = paths.installed_movie()
  local audio = paths.installed_audio()
  local release_base = assert(options.release_base, "release_base is required"):gsub("/$", "")
  local release_target = target()

  local steps = {}

  if force or vim.fn.executable(engine) ~= 1 then
    steps[#steps + 1] = function(next_step, fail)
      vim.notify("bad-apple.nvim: downloading bav-engine...", vim.log.levels.INFO)
      download_async(release_base .. "/bav-engine-" .. release_target, engine, function()
        local ok, err = vim.uv.fs_chmod(engine, 493)
        if not ok then
          fail(err or "failed to chmod bav-engine")
          return
        end
        next_step()
      end, fail)
    end
  end

  if force or vim.fn.executable(encoder) ~= 1 then
    steps[#steps + 1] = function(next_step, fail)
      vim.notify("bad-apple.nvim: downloading bav-encode...", vim.log.levels.INFO)
      download_async(release_base .. "/bav-encode-" .. release_target, encoder, function()
        local ok, err = vim.uv.fs_chmod(encoder, 493)
        if not ok then
          fail(err or "failed to chmod bav-encode")
          return
        end
        next_step()
      end, fail)
    end
  end

  if vim.fn.filereadable(source) ~= 1 then
    steps[#steps + 1] = function(next_step, fail)
      vim.notify("bad-apple.nvim: downloading source PV for local conversion...", vim.log.levels.INFO)
      download_async(assert(options.source_url, "source_url is required"), source, next_step, fail)
    end
  end

  if force or vim.fn.filereadable(movie) ~= 1 or vim.fn.filereadable(audio) ~= 1 then
    steps[#steps + 1] = function(next_step, fail)
      vim.notify("bad-apple.nvim: generating local movie and audio assets...", vim.log.levels.INFO)
      run_async({ encoder, "--video", source, movie, audio }, next_step, function(message)
        fail(message ~= "" and message or "local media conversion failed")
      end)
    end
  end

  installing = true
  run_steps(steps, 1, function()
    installing = false
    local valid_movie, movie_err = verify_movie_header(movie)
    if not valid_movie then
      vim.uv.fs_unlink(movie)
      vim.notify("bad-apple.nvim: installation failed: " .. movie_err, vim.log.levels.ERROR)
      return
    end
    local legacy_movie = paths.legacy_installed_movie()
    if vim.fn.filereadable(movie) == 1 and vim.fn.filereadable(legacy_movie) == 1 then
      vim.uv.fs_unlink(legacy_movie)
    end
    vim.fn.writefile({ tostring(options.asset_version) }, paths.installed_version())
    vim.notify("bad-apple.nvim: local installation complete", vim.log.levels.INFO)
    if on_done then
      on_done()
    end
  end, function(message)
    installing = false
    vim.notify("bad-apple.nvim: installation failed: " .. message, vim.log.levels.ERROR)
  end)
end

return M
