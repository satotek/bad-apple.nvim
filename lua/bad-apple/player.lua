local Player = {}
Player.__index = Player
local paths = require("bad-apple.paths")

local MESSAGE_FRAME_PATCH = 1
local MESSAGE_METADATA = 2
local MESSAGE_ENDED = 3
local PROTOCOL_VERSION = 2
local MAX_PAYLOAD_BYTES = 16 * 1024 * 1024

local WINDOW_OPTIONS = {
  "wrap",
  "number",
  "relativenumber",
  "signcolumn",
  "foldcolumn",
  "statuscolumn",
  "cursorline",
  "cursorcolumn",
  "list",
  "spell",
  "conceallevel",
  "scrolloff",
  "sidescrolloff",
  "winbar",
  "winhighlight",
}

local THEMES = {
  { name = "default", label = nil, hl = { link = "Normal" } },
  { name = "mono", label = "MONO", hl = { fg = "#ffffff", bg = "#000000" } },
  { name = "crt", label = "CRT", hl = { fg = "#33ff66", bg = "#061108" } },
  { name = "amber", label = "AMBER", hl = { fg = "#ffb000", bg = "#140c00" } },
  { name = "touhou", label = "TOUHOU", hl = { fg = "#fff5f5", bg = "#3b0a0f" } },
}

local HELP_LINES = {
  "  <Space>    Pause / resume (or replay at end)",
  "  h / l      Seek -5s / +5s",
  "  0 .. 9     Jump to 0% .. 90%",
  "  r          Restart from beginning",
  "  [ / ]      Playback speed -0.25x / +0.25x",
  "  + / -      Volume +10% / -10%",
  "  m          Toggle audio mute",
  "  L          Toggle loop playback",
  "  s          Switch Braille / Half-block style",
  "  i          Toggle black/white inversion",
  "  d          Toggle 4x4 Bayer dithering",
  "  c          Cycle color theme preset",
  "  f          Toggle measured FPS stats",
  "  ?          Toggle this help window",
  "  q          Quit player",
}

local function read_u16(bytes, offset)
  local a, b = bytes:byte(offset, offset + 1)
  return a + b * 0x100
end

local function read_u32(bytes, offset)
  local a, b, c, d = bytes:byte(offset, offset + 3)
  return a + b * 0x100 + c * 0x10000 + d * 0x1000000
end

local function format_time(seconds)
  local clamped = math.max(0, math.floor(seconds))
  local minutes = math.floor(clamped / 60)
  local remainder = clamped % 60
  return string.format("%02d:%02d", minutes, remainder)
end

local function resolve_invert(setting)
  if setting == "auto" or setting == nil then
    return vim.o.background == "light"
  end
  return setting == true
end

local function resolve_style(setting)
  if setting == "block" or setting == "halfblock" or setting == "half-block" then
    return "block"
  end
  return "braille"
end

local function resolve_theme_index(name)
  for idx, theme in ipairs(THEMES) do
    if theme.name == name then
      return idx
    end
  end
  return 1
end

local function clamp(value, low, high)
  return math.min(high, math.max(low, value))
end

local function ensure_highlights()
  vim.api.nvim_set_hl(0, "BadAppleCanvas", { default = true, link = "Normal" })
  vim.api.nvim_set_hl(0, "BadAppleBar", { default = true, link = "StatusLine" })
  vim.api.nvim_set_hl(0, "BadAppleCursor", { default = true, blend = 100 })
end

local function compute_float_config(float_options)
  local width_ratio = (float_options and float_options.width) or 0.85
  local height_ratio = (float_options and float_options.height) or 0.85
  local width = math.max(20, math.floor(vim.o.columns * width_ratio))
  local available_lines = math.max(8, vim.o.lines - vim.o.cmdheight - 2)
  local height = math.max(8, math.floor(available_lines * height_ratio))
  local row = math.max(0, math.floor((available_lines - height) / 2))
  local col = math.max(0, math.floor((vim.o.columns - width) / 2))
  return {
    relative = "editor",
    width = width,
    height = height,
    row = row,
    col = col,
    style = "minimal",
    border = (float_options and float_options.border) or "rounded",
    title = " Bad Apple!! ",
    title_pos = "center",
  }
end

function Player.new(options, on_stop)
  return setmetatable({
    options = options,
    on_stop = on_stop,
    buffer = nil,
    window = nil,
    help_buffer = nil,
    help_window = nil,
    open_mode = options.open or "current",
    saved_buffer = nil,
    saved_window_options = nil,
    saved_guicursor = nil,
    augroup = nil,
    process = nil,
    stdin = nil,
    stdout = nil,
    stderr = nil,
    bytes = "",
    paused = false,
    ended = false,
    muted = false,
    style = resolve_style(options.style),
    theme_index = resolve_theme_index(options.theme),
    inverted = resolve_invert(options.invert),
    dithered = options.dither == true,
    looping = options.loop == true,
    close_on_end = options.close_on_end ~= false,
    show_fps = options.show_fps == true,
    speed = clamp(tonumber(options.speed) or 1.0, 0.25, 4.0),
    volume = clamp(tonumber(options.volume) or 1.0, 0.0, 2.0),
    fps = nil,
    frame_count = nil,
    frame_index = 0,
    frame_timestamps = {},
    measured_fps = 0,
    last_winbar = nil,
    last_columns = nil,
    last_rows = nil,
    pending_rows = {},
    pending_total_rows = nil,
    pending_frame_index = nil,
    render_scheduled = false,
    metadata_received = false,
    protocol_error = false,
    stopping = false,
  }, Player)
end

function Player:apply_theme()
  local theme = THEMES[self.theme_index] or THEMES[1]
  vim.api.nvim_set_hl(0, "BadAppleCanvas", theme.hl)
end

function Player:hide_cursor()
  if self.options.hide_cursor == false or self.stopping then
    return
  end
  if self.saved_guicursor ~= nil then
    return
  end
  self.saved_guicursor = vim.o.guicursor
  pcall(function()
    vim.o.guicursor = "a:BadAppleCursor/BadAppleCursor"
  end)
end

function Player:restore_cursor()
  if self.saved_guicursor == nil then
    return
  end
  local previous = self.saved_guicursor
  self.saved_guicursor = nil
  pcall(function()
    vim.o.guicursor = previous
  end)
end

function Player:close_help()
  if self.help_window and vim.api.nvim_win_is_valid(self.help_window) then
    pcall(vim.api.nvim_win_close, self.help_window, true)
  end
  self.help_window = nil
  if self.help_buffer and vim.api.nvim_buf_is_valid(self.help_buffer) then
    pcall(vim.api.nvim_buf_delete, self.help_buffer, { force = true })
  end
  self.help_buffer = nil
end

function Player:toggle_help()
  if self.help_window and vim.api.nvim_win_is_valid(self.help_window) then
    self:close_help()
    return
  end
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].buftype = "nofile"
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].swapfile = false
  vim.bo[buf].undolevels = -1
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, HELP_LINES)
  vim.bo[buf].modifiable = false

  local width = 50
  local height = #HELP_LINES
  local available_lines = math.max(height, vim.o.lines - vim.o.cmdheight - 2)
  local row = math.max(0, math.floor((available_lines - height) / 2))
  local col = math.max(0, math.floor((vim.o.columns - width) / 2))

  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = math.min(width, math.max(20, vim.o.columns - 4)),
    height = math.min(height, available_lines),
    row = row,
    col = col,
    style = "minimal",
    border = "rounded",
    title = " Bad Apple!! Controls ",
    title_pos = "center",
    zindex = 60,
  })
  self.help_buffer = buf
  self.help_window = win

  local close = function()
    self:close_help()
  end
  for _, key in ipairs({ "?", "q", "<Esc>" }) do
    vim.keymap.set("n", key, close, { buffer = buf, silent = true })
  end
end

function Player:install_controls()
  local controls = {
    q = function()
      require("bad-apple").stop()
    end,
    ["<Space>"] = function()
      require("bad-apple").toggle_pause()
    end,
    m = function()
      self:toggle_mute()
    end,
    h = function()
      self:seek(-5)
    end,
    l = function()
      self:seek(5)
    end,
    r = function()
      self:restart()
    end,
    i = function()
      self:toggle_invert()
    end,
    d = function()
      self:toggle_dither()
    end,
    s = function()
      self:toggle_style()
    end,
    c = function()
      self:cycle_theme()
    end,
    f = function()
      self:toggle_fps()
    end,
    ["?"] = function()
      self:toggle_help()
    end,
    L = function()
      self:toggle_loop()
    end,
    ["["] = function()
      self:adjust_speed(-0.25)
    end,
    ["]"] = function()
      self:adjust_speed(0.25)
    end,
    ["+"] = function()
      self:adjust_volume(0.1)
    end,
    ["="] = function()
      self:adjust_volume(0.1)
    end,
    ["-"] = function()
      self:adjust_volume(-0.1)
    end,
  }
  for digit = 0, 9 do
    controls[tostring(digit)] = function()
      self:seek_ratio(digit / 10)
    end
  end
  for lhs, callback in pairs(controls) do
    vim.keymap.set("n", lhs, callback, { buffer = self.buffer, silent = true })
  end
end

function Player:snapshot_window_options(window)
  local saved = {}
  for _, name in ipairs(WINDOW_OPTIONS) do
    local ok, value = pcall(function()
      return vim.wo[window][name]
    end)
    if ok then
      saved[name] = value
    end
  end
  return saved
end

function Player:restore_window_options()
  if not self.saved_window_options or not self.window or not vim.api.nvim_win_is_valid(self.window) then
    return
  end
  local window = self.window
  for name, value in pairs(self.saved_window_options) do
    pcall(function()
      vim.wo[window][name] = value
    end)
  end
  self.saved_window_options = nil
end

function Player:configure_window(window)
  local overrides = {
    wrap = false,
    number = false,
    relativenumber = false,
    signcolumn = "no",
    foldcolumn = "0",
    statuscolumn = "",
    cursorline = false,
    cursorcolumn = false,
    list = false,
    spell = false,
    conceallevel = 0,
    scrolloff = 0,
    sidescrolloff = 0,
    winhighlight = "Normal:BadAppleCanvas,EndOfBuffer:BadAppleCanvas,WinBar:BadAppleBar,WinBarNC:BadAppleBar",
  }
  for name, value in pairs(overrides) do
    pcall(function()
      vim.wo[window][name] = value
    end)
  end
end

function Player:create_buffer()
  ensure_highlights()
  if self.theme_index ~= 1 then
    self:apply_theme()
  end

  -- Avoid E95 if a stale scratch buffer with the same name survived.
  local existing = vim.fn.bufnr("bad-apple://player")
  if existing >= 0 and vim.api.nvim_buf_is_valid(existing) then
    pcall(vim.api.nvim_buf_delete, existing, { force = true })
  end

  local buffer = vim.api.nvim_create_buf(false, true)
  self.buffer = buffer

  vim.bo[buffer].buftype = "nofile"
  vim.bo[buffer].bufhidden = "wipe"
  vim.bo[buffer].swapfile = false
  vim.bo[buffer].undofile = false
  -- Disable undo history so 30fps line updates do not accumulate thousands of undo entries.
  vim.bo[buffer].undolevels = -1
  vim.bo[buffer].syntax = "off"
  vim.bo[buffer].modeline = false
  vim.bo[buffer].filetype = "bad-apple"
  vim.bo[buffer].modifiable = false

  -- Disable common indent-guide / completion plugins on the playback buffer.
  vim.b[buffer].miniindentscope_disable = true
  vim.b[buffer].snacks_indent = false
  vim.b[buffer].indent_blankline_enabled = false
  vim.b[buffer].ibl_enabled = false
  vim.b[buffer].completion = false
  vim.b[buffer].autopairs_enabled = false

  vim.api.nvim_buf_set_name(buffer, "bad-apple://player")

  if self.open_mode == "float" then
    self.window = vim.api.nvim_open_win(buffer, true, compute_float_config(self.options.float))
  elseif self.open_mode == "tab" then
    vim.cmd("tabnew")
    self.window = vim.api.nvim_get_current_win()
    vim.api.nvim_win_set_buf(self.window, buffer)
  else
    self.window = vim.api.nvim_get_current_win()
    self.saved_buffer = vim.api.nvim_win_get_buf(self.window)
    self.saved_window_options = self:snapshot_window_options(self.window)
    vim.api.nvim_win_set_buf(self.window, buffer)
  end

  self:configure_window(self.window)
  self:update_winbar()
  self:install_controls()
  self:hide_cursor()

  self.augroup = vim.api.nvim_create_augroup("BadApplePlayer", { clear = true })

  vim.api.nvim_create_autocmd({ "VimResized", "WinResized" }, {
    group = self.augroup,
    callback = function(event)
      local from_editor_resize = event.event == "VimResized"
      vim.schedule(function()
        self:resize(from_editor_resize)
      end)
    end,
  })

  vim.api.nvim_create_autocmd("BufEnter", {
    group = self.augroup,
    buffer = buffer,
    callback = function()
      self:hide_cursor()
    end,
  })

  vim.api.nvim_create_autocmd({ "BufLeave", "VimLeavePre" }, {
    group = self.augroup,
    callback = function()
      self:restore_cursor()
    end,
  })

  vim.api.nvim_create_autocmd("BufWipeout", {
    group = self.augroup,
    buffer = buffer,
    once = true,
    callback = function()
      self:stop(false)
    end,
  })
end

function Player:viewport_dimensions()
  local window = self.window
  if not window or not vim.api.nvim_win_is_valid(window) then
    return 80, 24
  end
  local columns = math.max(vim.api.nvim_win_get_width(window), 20)
  local height = vim.api.nvim_win_get_height(window)
  local rows = math.max(height, 8)
  return columns, rows
end

function Player:record_frame_sample()
  local now = vim.uv.hrtime()
  local samples = self.frame_timestamps
  samples[#samples + 1] = now
  local cutoff = now - 1e9
  local first_valid = 1
  while first_valid <= #samples and samples[first_valid] < cutoff do
    first_valid = first_valid + 1
  end
  if first_valid > 1 then
    local trimmed = {}
    for i = first_valid, #samples do
      trimmed[#trimmed + 1] = samples[i]
    end
    samples = trimmed
    self.frame_timestamps = samples
  end
  if #samples >= 2 then
    local span = samples[#samples] - samples[1]
    if span > 0 then
      self.measured_fps = (#samples - 1) * 1e9 / span
    end
  end
end

function Player:update_winbar()
  if self.options.winbar == false then
    return
  end
  if not self.window or not vim.api.nvim_win_is_valid(self.window) then
    return
  end
  if vim.api.nvim_win_get_buf(self.window) ~= self.buffer then
    return
  end

  local icon = self.ended and "⏹" or (self.paused and "⏸" or "▶")
  local progress = ""
  if self.fps and self.fps > 0 and self.frame_count and self.frame_count > 0 then
    local elapsed = self.frame_index / self.fps
    local total = self.frame_count / self.fps
    local ratio = math.min(1, math.max(0, self.frame_index / self.frame_count))
    local bar_width = 16
    local filled = math.floor(ratio * bar_width + 0.5)
    local bar = string.rep("█", filled) .. string.rep("░", bar_width - filled)
    progress = string.format(" %s / %s [%s]", format_time(elapsed), format_time(total), bar)
  end

  local flags = {}
  if self.show_fps then
    flags[#flags + 1] = string.format("%.1f fps #%d", self.measured_fps, self.frame_index)
  end
  if self.muted then
    flags[#flags + 1] = "MUTE"
  elseif math.abs(self.volume - 1.0) > 0.001 then
    flags[#flags + 1] = string.format("VOL:%d%%%%", math.floor(self.volume * 100 + 0.5))
  end
  if math.abs(self.speed - 1.0) > 0.001 then
    flags[#flags + 1] = string.format("%.3gx", self.speed)
  end
  if self.looping then
    flags[#flags + 1] = "LOOP"
  end
  if self.style == "block" then
    flags[#flags + 1] = "BLOCK"
  end
  local theme = THEMES[self.theme_index]
  if theme and theme.label then
    flags[#flags + 1] = theme.label
  end
  if self.inverted then
    flags[#flags + 1] = "INV"
  end
  if self.dithered then
    flags[#flags + 1] = "DITHER"
  end
  local flag_text = #flags > 0 and (" [" .. table.concat(flags, " ") .. "]") or ""
  local hints = self.ended and "r:replay ?:help q:quit" or "?:help q:quit"
  local text = string.format(" %s Bad Apple!!%s%s%%=%s ", icon, progress, flag_text, hints)

  if text ~= self.last_winbar then
    self.last_winbar = text
    pcall(function()
      vim.wo[self.window].winbar = text
    end)
  end
end

function Player:schedule_flush()
  if self.render_scheduled then
    return
  end
  self.render_scheduled = true
  vim.schedule(function()
    self.render_scheduled = false
    self:flush_frame()
  end)
end

function Player:flush_frame()
  if self.stopping or not self.buffer or not vim.api.nvim_buf_is_valid(self.buffer) then
    self.pending_rows = {}
    return
  end

  local pending = self.pending_rows
  local total_rows = self.pending_total_rows
  local frame_index = self.pending_frame_index
  self.pending_rows = {}
  self.pending_total_rows = nil
  self.pending_frame_index = nil

  if frame_index then
    if frame_index ~= self.frame_index then
      self:record_frame_sample()
    end
    self.frame_index = frame_index
  end

  local changed_rows = {}
  for row in pairs(pending) do
    changed_rows[#changed_rows + 1] = row
  end

  if #changed_rows > 0 or total_rows then
    table.sort(changed_rows)
    vim.bo[self.buffer].modifiable = true

    local current_lines = vim.api.nvim_buf_line_count(self.buffer)
    local target_lines = total_rows or current_lines
    if #changed_rows > 0 then
      target_lines = math.max(target_lines, changed_rows[#changed_rows] + 1)
    end
    if target_lines > current_lines then
      vim.api.nvim_buf_set_lines(
        self.buffer,
        current_lines,
        -1,
        false,
        vim.fn["repeat"]({ "" }, target_lines - current_lines)
      )
    end

    -- Batch contiguous changed rows into single nvim_buf_set_lines calls.
    local idx = 1
    while idx <= #changed_rows do
      local run_start = changed_rows[idx]
      local run_end = run_start
      local run_lines = { pending[run_start] }
      idx = idx + 1
      while idx <= #changed_rows and changed_rows[idx] == run_end + 1 do
        run_end = changed_rows[idx]
        run_lines[#run_lines + 1] = pending[run_end]
        idx = idx + 1
      end
      vim.api.nvim_buf_set_lines(self.buffer, run_start, run_end + 1, false, run_lines)
    end

    if total_rows and vim.api.nvim_buf_line_count(self.buffer) > total_rows then
      vim.api.nvim_buf_set_lines(self.buffer, total_rows, -1, false, {})
    end

    vim.bo[self.buffer].modifiable = false
  end

  self:update_winbar()
end

function Player:fail_protocol(reason)
  if self.protocol_error then
    return
  end
  self.protocol_error = true
  self.bytes = ""
  self.pending_rows = {}
  self.pending_total_rows = nil
  self.pending_frame_index = nil
  vim.schedule(function()
    vim.notify(
      "bad-apple.nvim: incompatible bav-engine protocol ("
        .. reason
        .. "). Run :BadAppleInstall! to update binaries and assets.",
      vim.log.levels.ERROR
    )
    self:stop(true)
  end)
end

function Player:apply_message(payload)
  if self.protocol_error then
    return
  end
  if #payload < 1 then
    self:fail_protocol("empty message payload")
    return
  end

  local message_type = payload:byte(1)
  if message_type == MESSAGE_METADATA then
    if #payload < 11 then
      self:fail_protocol("truncated metadata payload")
      return
    end
    if #payload >= 13 then
      local protocol_version = read_u16(payload, 12)
      if protocol_version ~= PROTOCOL_VERSION then
        self:fail_protocol(
          string.format("expected protocol v%d, got v%d", PROTOCOL_VERSION, protocol_version)
        )
        return
      end
    end
    self.metadata_received = true
    self.fps = read_u16(payload, 2)
    self.frame_count = read_u32(payload, 4)
    self:schedule_flush()
    return
  end

  if message_type == MESSAGE_ENDED then
    self.ended = true
    self.paused = true
    self:schedule_flush()
    return
  end

  if message_type ~= MESSAGE_FRAME_PATCH then
    return
  end

  if not self.metadata_received then
    self:fail_protocol("missing metadata header; outdated bav-engine binary")
    return
  end

  if #payload < 9 then
    self:fail_protocol("truncated frame patch header")
    return
  end

  local frame_index = read_u32(payload, 2)
  local total_rows = read_u16(payload, 6)
  local row_count = read_u16(payload, 8)
  local cursor = 10
  local decoded_rows = {}

  for _ = 1, row_count do
    if cursor + 5 > #payload then
      self:fail_protocol("truncated row entry header")
      return
    end
    local row = read_u16(payload, cursor)
    local length = read_u32(payload, cursor + 2)
    cursor = cursor + 6
    if cursor + length - 1 > #payload then
      self:fail_protocol("truncated row entry payload")
      return
    end
    local line = payload:sub(cursor, cursor + length - 1)
    if line:find("[\r\n]") then
      self:fail_protocol("row text contains unexpected newline")
      return
    end
    decoded_rows[row] = line
    cursor = cursor + length
  end

  if cursor ~= #payload + 1 then
    self:fail_protocol("unexpected trailing bytes in frame patch")
    return
  end

  -- Drop stale queued rows beyond the new height when shrinking the window.
  if self.pending_total_rows and total_rows < self.pending_total_rows then
    for row in pairs(self.pending_rows) do
      if row >= total_rows then
        self.pending_rows[row] = nil
      end
    end
  end

  self.pending_frame_index = frame_index
  self.pending_total_rows = total_rows
  for row, line in pairs(decoded_rows) do
    self.pending_rows[row] = line
  end

  self:schedule_flush()
end

function Player:consume(data)
  if self.protocol_error then
    return
  end
  self.bytes = self.bytes .. data
  while #self.bytes >= 4 do
    local payload_size = read_u32(self.bytes, 1)
    if payload_size > MAX_PAYLOAD_BYTES then
      self:fail_protocol("frame payload exceeds maximum size")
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

function Player:start(source)
  local engine = paths.resolve_engine(self.options.engine_path)
  if not engine then
    error("bav-engine was not found; run cargo build or configure engine_path")
  end
  local movie = paths.resolve_movie(source or self.options.movie_path)
  if not movie then
    error("movie.bav was not found; run :BadApple or configure movie_path")
  end

  self:create_buffer()
  local columns, rows = self:viewport_dimensions()
  self.last_columns = columns
  self.last_rows = rows
  local arguments = { movie, tostring(columns), tostring(rows) }
  local audio = self.options.audio_path ~= false and paths.resolve_audio(self.options.audio_path) or nil
  if audio then
    arguments[#arguments + 1] = audio
  end
  self.stdout = vim.uv.new_pipe(false)
  self.stderr = vim.uv.new_pipe(false)
  self.stdin = vim.uv.new_pipe(false)
  self.process = vim.uv.spawn(engine, {
    args = arguments,
    stdio = { self.stdin, self.stdout, self.stderr },
  }, function(code)
    vim.schedule(function()
      if self.stopping then
        return
      end
      if code ~= 0 then
        vim.notify("bad-apple.nvim: bav-engine exited with code " .. code, vim.log.levels.ERROR)
      end
      self:stop(true)
    end)
  end)
  if not self.process then
    self.stdin:close()
    self.stdout:close()
    self.stderr:close()
    error("failed to start bav-engine")
  end

  if self.style ~= "braille" then
    self:send("style " .. self.style)
  end
  if self.inverted then
    self:send("invert 1")
  end
  if self.dithered then
    self:send("dither 1")
  end
  if self.looping then
    self:send("loop 1")
  end
  if not self.close_on_end then
    self:send("end_pause 1")
  end
  if math.abs(self.speed - 1.0) > 0.001 then
    self:send(string.format("speed %.4f", self.speed))
  end
  if math.abs(self.volume - 1.0) > 0.001 then
    self:send(string.format("volume %.4f", self.volume))
  end
  if self.options.cell_aspect and self.options.cell_aspect ~= 0.5 then
    self:send(string.format("aspect %.4f", self.options.cell_aspect))
  end

  self.stdout:read_start(function(error_message, data)
    if error_message then
      vim.schedule(function()
        vim.notify("bad-apple.nvim: " .. error_message, vim.log.levels.ERROR)
      end)
    elseif data then
      self:consume(data)
    end
  end)
  self.stderr:read_start(function(_, data)
    if data and data ~= "" then
      vim.schedule(function()
        vim.notify("bad-apple.nvim: " .. vim.trim(data), vim.log.levels.ERROR)
      end)
    end
  end)
end

function Player:toggle_mute()
  if self:send("m") then
    self.muted = not self.muted
    self:update_winbar()
    vim.notify(self.muted and "bad-apple.nvim: Muted" or "bad-apple.nvim: Unmuted")
  end
end

function Player:toggle_pause()
  if self:send("p") then
    if self.ended then
      self.ended = false
      self.paused = false
    else
      self.paused = not self.paused
    end
    self:update_winbar()
  end
end

function Player:restart()
  if self:send("restart") then
    self.ended = false
    self.paused = false
    self:update_winbar()
  end
end

function Player:toggle_invert()
  if self:send("invert") then
    self.inverted = not self.inverted
    self:update_winbar()
  end
end

function Player:toggle_dither()
  if self:send("dither") then
    self.dithered = not self.dithered
    self:update_winbar()
  end
end

function Player:toggle_style()
  local next_style = self.style == "braille" and "block" or "braille"
  if self:send("style " .. next_style) then
    self.style = next_style
    self:update_winbar()
  end
end

function Player:cycle_theme()
  self.theme_index = (self.theme_index % #THEMES) + 1
  self:apply_theme()
  self:update_winbar()
end

function Player:toggle_fps()
  self.show_fps = not self.show_fps
  self:update_winbar()
end

function Player:toggle_loop()
  local next_loop = not self.looping
  if self:send("loop " .. (next_loop and "1" or "0")) then
    self.looping = next_loop
    self:update_winbar()
  end
end

function Player:adjust_speed(delta)
  local next_speed = clamp(math.floor((self.speed + delta) * 4 + 0.5) / 4, 0.5, 2.0)
  if math.abs(next_speed - self.speed) < 0.001 then
    return
  end
  if self:send(string.format("speed %.4f", next_speed)) then
    self.speed = next_speed
    self:update_winbar()
  end
end

function Player:adjust_volume(delta)
  local next_volume = clamp(math.floor((self.volume + delta) * 10 + 0.5) / 10, 0.0, 2.0)
  if self.muted and next_volume > 0 then
    self:send("m")
    self.muted = false
  end
  if self:send(string.format("volume %.4f", next_volume)) then
    self.volume = next_volume
    self:update_winbar()
  end
end

function Player:seek(seconds)
  if self:send("seek " .. seconds) then
    self.ended = false
    self:update_winbar()
  end
end

function Player:seek_ratio(ratio)
  if self:send(string.format("seek_ratio %.4f", clamp(ratio, 0.0, 1.0))) then
    self.ended = false
    self:update_winbar()
  end
end

function Player:send(command)
  if self.stdin and not self.stdin:is_closing() then
    self.stdin:write(command .. "\n")
    return true
  end
  return false
end

function Player:resize(from_editor_resize)
  if self.stopping or not self.window or not vim.api.nvim_win_is_valid(self.window) then
    return
  end
  if vim.api.nvim_win_get_buf(self.window) ~= self.buffer then
    return
  end
  if self.open_mode == "float" and from_editor_resize then
    pcall(vim.api.nvim_win_set_config, self.window, compute_float_config(self.options.float))
  end
  local columns, rows = self:viewport_dimensions()
  if columns == self.last_columns and rows == self.last_rows then
    return
  end
  self.last_columns = columns
  self.last_rows = rows
  self:send(string.format("resize %d %d", columns, rows))
end

function Player:stop(close_buffer)
  if self.stopping then
    return
  end
  self.stopping = true

  self:close_help()
  self:restore_cursor()

  for _, pipe in ipairs({ self.stdin, self.stdout, self.stderr }) do
    if pipe and not pipe:is_closing() then
      pipe:read_stop()
      pipe:close()
    end
  end
  self.stdout = nil
  self.stderr = nil
  self.stdin = nil

  if self.process and not self.process:is_closing() then
    self.process:kill("sigterm")
    self.process:close()
  end
  self.process = nil

  if self.augroup then
    pcall(vim.api.nvim_del_augroup_by_id, self.augroup)
    self.augroup = nil
  end

  if close_buffer ~= false then
    if
      self.open_mode == "current"
      and self.window
      and vim.api.nvim_win_is_valid(self.window)
      and vim.api.nvim_win_get_buf(self.window) == self.buffer
      and self.saved_buffer
      and vim.api.nvim_buf_is_valid(self.saved_buffer)
    then
      -- Restore the previous buffer before deleting the scratch buffer so splits stay intact.
      pcall(vim.api.nvim_win_set_buf, self.window, self.saved_buffer)
    end
    if (self.open_mode == "float" or self.open_mode == "tab") and self.window and vim.api.nvim_win_is_valid(self.window) then
      pcall(vim.api.nvim_win_close, self.window, true)
    end
    if self.buffer and vim.api.nvim_buf_is_valid(self.buffer) then
      pcall(vim.api.nvim_buf_delete, self.buffer, { force = true })
    end
  end

  if self.open_mode == "current" then
    self:restore_window_options()
  end

  if self.on_stop then
    self.on_stop(self)
  end
end

return Player
