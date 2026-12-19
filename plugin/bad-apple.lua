if vim.g.loaded_bad_apple_nvim then
  return
end
vim.g.loaded_bad_apple_nvim = true

vim.api.nvim_create_user_command("BadApplePlay", function(command)
  require("bad-apple").play(command.args ~= "" and command.args or nil)
end, {
  nargs = "?",
  complete = "file",
})

vim.api.nvim_create_user_command("BadApple", function(command)
  local mode = command.args ~= "" and command.args or nil
  require("bad-apple").play(nil, mode and { open = mode } or nil)
end, {
  nargs = "?",
  complete = function()
    return { "current", "float", "tab" }
  end,
})
