-- The prompt before running UPDATE or DELETE without WHERE (decision record
-- 0056). The language server asks with `querymoon/confirmRun` and waits for
-- { run, remember }. Every way out but the run key answers "do not run".

local M = {}

local ns = vim.api.nvim_create_namespace("querymoon_confirm")

-- The open prompt: { win, buf, client_id, remember, checkbox, finish }.
local open = nil

local function checkbox_line(remember)
  return ("[%s] Remember for this session"):format(remember and "x" or " ")
end

--- The prompt's lines and the 0-based row of its checkbox.
function M._lines(statements)
  local lines = { "", "Without WHERE, every row can change:", "" }
  local width = 0
  for _, statement in ipairs(statements) do
    width = math.max(width, #tostring(statement.line))
  end
  for _, statement in ipairs(statements) do
    table.insert(lines, ("  line %-" .. width .. "d  %s"):format(statement.line, statement.sql))
  end
  vim.list_extend(lines, { "", checkbox_line(false), "" })
  return lines, #lines - 2
end

--- Width and height for `lines`: as large as they need when wrapped, within the editor.
function M._size(lines, min_width, columns, rows)
  local longest = min_width
  for _, line in ipairs(lines) do
    longest = math.max(longest, vim.fn.strdisplaywidth(line) + 3)
  end
  local width = math.max(20, math.min(longest, columns - 4))
  local height = 0
  for _, line in ipairs(lines) do
    -- -2: the fold column, and words that do not fit at the end of a line.
    height = height + math.max(1, math.ceil(vim.fn.strdisplaywidth(line) / (width - 2)))
  end
  return width, math.max(3, math.min(height, rows - 4))
end

local function close(run)
  local prompt = open
  if not prompt then
    return
  end
  open = nil
  if vim.api.nvim_win_is_valid(prompt.win) then
    pcall(vim.api.nvim_win_close, prompt.win, true)
  end
  prompt.finish({ run = run, remember = run and prompt.remember })
end

local function toggle()
  local prompt = open
  if not prompt then
    return
  end
  prompt.remember = not prompt.remember
  vim.bo[prompt.buf].modifiable = true
  vim.api.nvim_buf_set_lines(prompt.buf, prompt.checkbox, prompt.checkbox + 1, false, {
    checkbox_line(prompt.remember),
  })
  vim.bo[prompt.buf].modifiable = false
  -- Shows the change when many statements pushed the checkbox out of view.
  vim.api.nvim_win_set_cursor(prompt.win, { prompt.checkbox + 1, 1 })
end

--- Shows the prompt and calls `finish` once with the answer. One at a time: a
--- prompt still open is answered with "do not run".
function M.show(params, client_id, finish)
  close(false)
  vim.cmd.stopinsert()
  local lines, checkbox = M._lines(params.statements)
  -- A border title is one line.
  local title = " Run without WHERE on " .. params.connection:gsub("%c", " ") .. "? "
  local footer = " <Space> remember  ·  y run  ·  q / <Esc> cancel "
  local buf = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.api.nvim_buf_set_extmark(buf, ns, 1, 0, { end_col = #lines[2], hl_group = "DiagnosticWarn" })
  local bo = vim.bo[buf]
  bo.buftype = "nofile"
  bo.bufhidden = "wipe"
  bo.swapfile = false
  bo.modifiable = false
  local min_width = math.max(vim.fn.strdisplaywidth(title), vim.fn.strdisplaywidth(footer))
  local width, height = M._size(lines, min_width, vim.o.columns, vim.o.lines)
  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = width,
    height = height,
    row = math.max(0, math.floor((vim.o.lines - height) / 2) - 1),
    col = math.max(0, math.floor((vim.o.columns - width) / 2)),
    style = "minimal",
    border = "rounded",
    title = title,
    title_pos = "center",
    footer = footer,
    footer_pos = "center",
    -- No BufEnter: the app keeps showing the connection and results of the file
    -- the question is about.
    noautocmd = true,
  })
  for option, value in pairs({
    wrap = true,
    linebreak = true,
    foldcolumn = "1",
    foldenable = false,
    winfixbuf = true,
    winhighlight = "FoldColumn:NormalFloat",
  }) do
    vim.api.nvim_set_option_value(option, value, { win = win, scope = "local" })
  end
  open = {
    win = win,
    buf = buf,
    client_id = client_id,
    remember = false,
    checkbox = checkbox,
    finish = finish,
  }
  local function map(key, action, desc)
    vim.keymap.set("n", key, action, { buffer = buf, nowait = true, desc = desc })
  end
  -- Not <CR>: the run key is <C-CR>, and pressing Enter again must not confirm.
  map("y", function()
    close(true)
  end, "Run the statements")
  map("<Space>", toggle, "Remember for this session")
  for _, key in ipairs({ "q", "<Esc>" }) do
    map(key, function()
      close(false)
    end, "Do not run")
  end
  -- Closed some other way (:q, <C-w>c).
  vim.api.nvim_create_autocmd("WinClosed", {
    pattern = tostring(win),
    once = true,
    callback = function()
      if open and open.win == win then
        close(false)
      end
    end,
  })
end

--- Closes the prompt of a language server that has gone: nobody waits for it.
function M.client_exited(client_id)
  if open and open.client_id == client_id then
    close(false)
  end
end

--- LSP handler of `querymoon/confirmRun`. Neovim runs handlers of server
--- requests in a coroutine and sends what they return.
function M.handler(_, params, ctx)
  local co = assert(coroutine.running(), "querymoon: cannot wait for an answer here")
  M.show(params, ctx.client_id, function(answer)
    -- Scheduled, so that the answer never comes before the yield below.
    vim.schedule(function()
      coroutine.resume(co, answer)
    end)
  end)
  return coroutine.yield()
end

--- For tests: the open prompt without its callback.
function M._open()
  return open and { win = open.win, buf = open.buf, remember = open.remember }
end

return M
