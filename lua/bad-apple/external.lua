-- External frame source for hosts that decode outside Neovim (browser/Wasm
-- hosts, embeds, tests). No subprocess is spawned: the host pushes semantic
-- events through feed_* (typically via nvim_exec_lua over RPC) and collects
-- control commands queued by Player (pause, seek, ...) either from the return
-- value of feed_patch(), via drain_commands(), or via optional vim.rpcnotify
-- push notifications. The host owns the playback clock and audio in this mode.

local M = {}

-- External calls run on the main loop (not libuv fast events), so Player can
-- flush buffer updates synchronously without a vim.schedule tick of latency.
M.sync_flush = true

local callbacks = nil
local commands = {}
local active_handle = nil
local rpc_notify = nil

local function resolve_rpc_notify(options)
  local cfg = options and options.rpc_notify
  if cfg == nil then
    cfg = vim.g.bad_apple_rpc_notify
  end
  if cfg == true then
    return { channel = 0, event = "bad_apple_command" }
  end
  if type(cfg) == "string" and cfg ~= "" then
    return { channel = 0, event = cfg }
  end
  if type(cfg) == "table" then
    return {
      channel = cfg.channel or 0,
      event = cfg.event or "bad_apple_command",
    }
  end
  return nil
end

local function emit(command)
  commands[#commands + 1] = command
  if rpc_notify then
    pcall(vim.rpcnotify, rpc_notify.channel, rpc_notify.event, command)
  end
end

function M.start(source, options, settings, viewport, cb)
  callbacks = cb
  commands = {}
  rpc_notify = resolve_rpc_notify(options)

  if options and options._notify_start then
    emit(source and ("start " .. source) or "start")
  end
  if viewport then
    emit(string.format("resize %d %d", viewport.cols, viewport.rows))
  end
  if settings then
    if settings.muted then
      emit("m")
    end
    if settings.style and settings.style ~= "braille" then
      emit("style " .. settings.style)
    end
    if settings.inverted then
      emit("invert 1")
    end
    if settings.dithered then
      emit("dither 1")
    end
    if settings.looping then
      emit("loop 1")
    end
    if not settings.close_on_end then
      emit("end_pause 1")
    end
    if settings.speed and math.abs(settings.speed - 1.0) > 0.001 then
      emit(string.format("speed %.4f", settings.speed))
    end
    if settings.volume and math.abs(settings.volume - 1.0) > 0.001 then
      emit(string.format("volume %.4f", settings.volume))
    end
    if settings.cell_aspect and settings.cell_aspect ~= 0.5 then
      emit(string.format("aspect %.4f", settings.cell_aspect))
    end
  end

  local handle = {}
  function handle.send(command)
    if active_handle ~= handle then
      return false
    end
    emit(command)
    return true
  end
  function handle.stop()
    if active_handle ~= handle then
      return
    end
    active_handle = nil
    callbacks = nil
    commands = {}
    emit("stop")
    rpc_notify = nil
  end
  active_handle = handle
  return handle
end

function M.feed_metadata(metadata)
  if callbacks and callbacks.on_metadata then
    callbacks.on_metadata(metadata)
  end
end

-- Apply a frame patch and return any pending control commands in the same RPC
-- round-trip so hosts do not need a separate drain_commands() call per frame.
function M.feed_patch(rows, total_rows, frame_index)
  if callbacks and callbacks.on_patch then
    callbacks.on_patch(rows, total_rows, frame_index)
  end
  return M.drain_commands()
end

function M.feed_ended()
  if callbacks and callbacks.on_ended then
    callbacks.on_ended()
  end
end

-- Synchronize host-owned playback state (e.g. from browser UI controls) into
-- Player's winbar without echoing control commands back to the host.
function M.feed_state(state)
  if callbacks and callbacks.on_state then
    callbacks.on_state(state)
  end
end

function M.drain_commands()
  local drained = commands
  commands = {}
  return drained
end

return M
