local paths = require("bad-apple.paths")

-- Engine transport: owns the bav-engine child process and its length-prefixed
-- wire protocol. Player only sees semantic events (metadata, patch rows,
-- ended, error) through callbacks, so other transports (e.g. external.lua)
-- can feed the same Player without a subprocess.

local MESSAGE_FRAME_PATCH = 1
local MESSAGE_METADATA = 2
local MESSAGE_ENDED = 3
local PROTOCOL_VERSION = 2
local MAX_PAYLOAD_BYTES = 16 * 1024 * 1024

local M = {}

local function read_u16(bytes, offset)
  local a, b = bytes:byte(offset, offset + 1)
  return a + b * 0x100
end

local function read_u32(bytes, offset)
  local a, b, c, d = bytes:byte(offset, offset + 3)
  return a + b * 0x100 + c * 0x10000 + d * 0x1000000
end

local Parser = {}
Parser.__index = Parser

function Parser.new(callbacks)
  return setmetatable({
    callbacks = callbacks or {},
    bytes = "",
    metadata_received = false,
    protocol_error = false,
  }, Parser)
end

function Parser:fail(reason)
  if self.protocol_error then
    return
  end
  self.protocol_error = true
  self.bytes = ""
  if self.callbacks.on_error then
    self.callbacks.on_error(reason)
  end
end

function Parser:apply_message(payload)
  if self.protocol_error then
    return
  end
  if #payload < 1 then
    self:fail("empty message payload")
    return
  end

  local message_type = payload:byte(1)
  if message_type == MESSAGE_METADATA then
    if #payload < 11 then
      self:fail("truncated metadata payload")
      return
    end
    if #payload >= 13 then
      local protocol_version = read_u16(payload, 12)
      if protocol_version ~= PROTOCOL_VERSION then
        self:fail(
          string.format("expected protocol v%d, got v%d", PROTOCOL_VERSION, protocol_version)
        )
        return
      end
    end
    self.metadata_received = true
    if self.callbacks.on_metadata then
      self.callbacks.on_metadata({
        fps = read_u16(payload, 2),
        frame_count = read_u32(payload, 4),
        cols = read_u16(payload, 8),
        rows = read_u16(payload, 10),
      })
    end
    return
  end

  if message_type == MESSAGE_ENDED then
    if self.callbacks.on_ended then
      self.callbacks.on_ended()
    end
    return
  end

  if message_type ~= MESSAGE_FRAME_PATCH then
    return
  end

  if not self.metadata_received then
    self:fail("missing metadata header; outdated bav-engine binary")
    return
  end

  if #payload < 9 then
    self:fail("truncated frame patch header")
    return
  end

  local frame_index = read_u32(payload, 2)
  local total_rows = read_u16(payload, 6)
  local row_count = read_u16(payload, 8)
  local cursor = 10
  local decoded_rows = {}

  for _ = 1, row_count do
    if cursor + 5 > #payload then
      self:fail("truncated row entry header")
      return
    end
    local row = read_u16(payload, cursor)
    local length = read_u32(payload, cursor + 2)
    cursor = cursor + 6
    if cursor + length - 1 > #payload then
      self:fail("truncated row entry payload")
      return
    end
    local line = payload:sub(cursor, cursor + length - 1)
    if line:find("[\r\n]") then
      self:fail("row text contains unexpected newline")
      return
    end
    decoded_rows[row] = line
    cursor = cursor + length
  end

  if cursor ~= #payload + 1 then
    self:fail("unexpected trailing bytes in frame patch")
    return
  end

  if self.callbacks.on_patch then
    self.callbacks.on_patch(decoded_rows, total_rows, frame_index)
  end
end

function Parser:consume(data)
  if self.protocol_error then
    return
  end
  self.bytes = self.bytes .. data
  while #self.bytes >= 4 do
    local payload_size = read_u32(self.bytes, 1)
    if payload_size > MAX_PAYLOAD_BYTES then
      self:fail("frame payload exceeds maximum size")
      return
    end
    if #self.bytes < payload_size + 4 then
      return
    end
    local payload = self.bytes:sub(5, payload_size + 4)
    self.bytes = self.bytes:sub(payload_size + 5)
    self:apply_message(payload)
    if self.protocol_error then
      return
    end
  end
end

function M.new_parser(callbacks)
  return Parser.new(callbacks)
end

-- Start the engine subprocess. `settings` carries Player-resolved playback
-- options (style/invert/dither/loop/close_on_end/speed/volume/cell_aspect)
-- used for the initial stdin commands. Returns a handle with send/stop.
function M.start(source, options, settings, viewport, callbacks)
  local engine = paths.resolve_engine(options.engine_path)
  if not engine then
    error("bav-engine was not found; run cargo build or configure engine_path")
  end
  local movie = paths.resolve_movie(source or options.movie_path)
  if not movie then
    error("movie.bav was not found; run :BadApple or configure movie_path")
  end

  local arguments = { movie, tostring(viewport.cols), tostring(viewport.rows) }
  local audio = options.audio_path ~= false and paths.resolve_audio(options.audio_path) or nil
  if audio then
    arguments[#arguments + 1] = audio
  end

  local stdin = vim.uv.new_pipe(false)
  local stdout = vim.uv.new_pipe(false)
  local stderr = vim.uv.new_pipe(false)
  local stopped = false
  local parser = Parser.new(callbacks)

  local process
  local handle = {}
  function handle.send(command)
    if stdin and not stdin:is_closing() then
      stdin:write(command .. "\n")
      return true
    end
    return false
  end
  function handle.stop()
    stopped = true
    for _, pipe in ipairs({ stdin, stdout, stderr }) do
      if pipe and not pipe:is_closing() then
        pipe:read_stop()
        pipe:close()
      end
    end
    if process and not process:is_closing() then
      process:kill("sigterm")
      process:close()
    end
  end

  process = vim.uv.spawn(engine, {
    args = arguments,
    stdio = { stdin, stdout, stderr },
  }, function(code)
    vim.schedule(function()
      if stopped then
        return
      end
      if code ~= 0 then
        vim.notify("bad-apple.nvim: bav-engine exited with code " .. code, vim.log.levels.ERROR)
      end
      if callbacks.on_exit then
        callbacks.on_exit(code)
      end
    end)
  end)
  if not process then
    stdin:close()
    stdout:close()
    stderr:close()
    error("failed to start bav-engine")
  end

  if settings.muted then
    handle.send("m")
  end
  if settings.style ~= "braille" then
    handle.send("style " .. settings.style)
  end
  if settings.inverted then
    handle.send("invert 1")
  end
  if settings.dithered then
    handle.send("dither 1")
  end
  if settings.looping then
    handle.send("loop 1")
  end
  if not settings.close_on_end then
    handle.send("end_pause 1")
  end
  if math.abs(settings.speed - 1.0) > 0.001 then
    handle.send(string.format("speed %.4f", settings.speed))
  end
  if math.abs(settings.volume - 1.0) > 0.001 then
    handle.send(string.format("volume %.4f", settings.volume))
  end
  if settings.cell_aspect and settings.cell_aspect ~= 0.5 then
    handle.send(string.format("aspect %.4f", settings.cell_aspect))
  end

  stdout:read_start(function(error_message, data)
    if error_message then
      vim.schedule(function()
        vim.notify("bad-apple.nvim: " .. error_message, vim.log.levels.ERROR)
      end)
    elseif data then
      parser:consume(data)
    end
  end)
  stderr:read_start(function(_, data)
    if data and data ~= "" then
      vim.schedule(function()
        vim.notify("bad-apple.nvim: " .. vim.trim(data), vim.log.levels.ERROR)
      end)
    end
  end)

  return handle
end

return M
