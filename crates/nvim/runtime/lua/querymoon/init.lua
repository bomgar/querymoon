-- querymoon's Neovim plugin. Loaded from the app's runtime directory.
--
-- Users may configure it in their init.lua:
--   if vim.g.querymoon then
--     require("querymoon").setup({ open = "tab drop" })  -- or open = function(path) ... end
--   end
--
-- `signs` configures the signs of running statements (see signs.lua):
--   require("querymoon").setup({ signs = { ok = "✔" } })  -- or signs = false

local M = {}

local confirm = require("querymoon.confirm")
local signs = require("querymoon.signs")

local config = {
  -- Ex command (given the escaped path) or function(path) used to open files
  -- from the connection tree.
  open = "drop",
}

local state = {
  socket = nil,
  working_dir = nil,
  channel = nil,
  -- Buffer-local mappings in SQL buffers, from the app's config.toml:
  -- action ("statement", "selection", "file", "cancel", "commit", "rollback",
  -- "auto_commit"; "apply_edits", "abort_edits" in the edit preview) -> keys.
  keymaps = {},
  -- Set on the first attach (start screen handling happens once).
  attached = false,
  -- The open preview of edited result cells: { id, win, buf }.
  preview = nil,
  -- Edits with this id or a lower one are over; their preview never opens (again).
  edits_over = 0,
  -- The open window of SQL to read (M.show_sql): { win, buf }.
  shown = nil,
}

-- What each mapping action does: mode and <Plug> mapping.
local actions = {
  history = { mode = "n", plug = "<Plug>(querymoon-history)", desc = "Insert SQL from query history" },
  explain = { mode = { "n", "x" }, plug = "<Plug>(querymoon-explain)", desc = "Explain (estimated plan)" },
  explain_analyze = { mode = { "n", "x" }, plug = "<Plug>(querymoon-explain-analyze)", desc = "Analyze (executes read-only query)" },
  statement = { mode = "n", plug = "<Plug>(querymoon-run-statement)", desc = "Run SQL statement" },
  selection = { mode = "x", plug = "<Plug>(querymoon-run-selection)", desc = "Run selected SQL" },
  file = { mode = "n", plug = "<Plug>(querymoon-run-file)", desc = "Run SQL file" },
  cancel = { mode = "n", plug = "<Plug>(querymoon-cancel)", desc = "Cancel running SQL" },
  commit = { mode = "n", plug = "<Plug>(querymoon-commit)", desc = "Commit the transaction" },
  rollback = { mode = "n", plug = "<Plug>(querymoon-rollback)", desc = "Roll back the transaction" },
  auto_commit = { mode = "n", plug = "<Plug>(querymoon-auto-commit)", desc = "Toggle auto-commit" },
}

--- User configuration; may be called before or after the app attaches.
function M.setup(opts)
  opts = opts or {}
  if opts.signs ~= nil then
    signs.setup(opts.signs)
  end
  config = vim.tbl_extend("force", config, opts)
end

--- Sends an event to the app on its RPC channel.
local function notify_app(event, payload)
  if not state.channel then
    return
  end
  payload = payload or {}
  payload.event = event
  pcall(vim.rpcnotify, state.channel, "querymoon", payload)
end

local function buffer_payload(buf)
  return {
    path = vim.api.nvim_buf_get_name(buf),
    buftype = vim.bo[buf].buftype,
    filetype = vim.bo[buf].filetype,
  }
end

--- Asks the server which connection a buffer belongs to (sets b:querymoon_connection).
local function request_buffer_info(client, buf)
  client:request("querymoon/bufferInfo", { uri = vim.uri_from_bufnr(buf) }, function(err, result)
    if err or not result or not vim.api.nvim_buf_is_valid(buf) then
      return
    end
    local id = result.connectionId
    if id == vim.NIL then
      id = nil
    end
    vim.b[buf].querymoon_connection = id
    if buf == vim.api.nvim_get_current_buf() then
      notify_app("buf_enter", buffer_payload(buf))
    end
  end, buf)
end

-- Highlight groups the app derives its theme from.
local theme_groups = {
  "Normal", "NormalFloat", "Comment", "WinSeparator", "Title", "Visual", "CursorLine",
  "Pmenu", "PmenuSel", "DiagnosticError", "DiagnosticWarn", "Search",
  "CurSearch", "IncSearch",
}

--- The colorscheme as the app needs it: resolved fg/bg per group (-1 if unset).
function M._theme()
  local normal = vim.api.nvim_get_hl(0, { name = "Normal", link = false })
  local groups = {}
  for _, name in ipairs(theme_groups) do
    local hl = vim.api.nvim_get_hl(0, { name = name, link = false })
    local fg, bg = hl.fg, hl.bg
    if hl.reverse then
      fg, bg = bg or normal.bg, fg or normal.fg
    end
    table.insert(groups, { name, fg or -1, bg or -1 })
  end
  return { background = vim.o.background, groups = groups }
end

local function send_theme()
  notify_app("theme", M._theme())
end

-- Why SQL cannot run in a buffer that is no SQL file (unnamed, the welcome
-- page, other filetypes). Whether a SQL *file* belongs to a connection is up to
-- the language server, which answers a run in an unbound file itself.
M.NOT_A_SQL_FILE = "querymoon: this buffer is not a SQL file of a connection, so there is nothing to run it on. "
  .. "SQL runs in files under connections/<id>/sql/ in the working directory: "
  .. "open one from the connection tree, or create one (right-click a connection: New SQL file…)."

--- The querymoon client attached to a buffer, or nil (with a message saying why).
local function client_for(buf)
  -- A buffer without a file never belongs to a connection.
  local client = vim.api.nvim_buf_get_name(buf) ~= ""
    and vim.lsp.get_clients({ bufnr = buf, name = "querymoon" })[1]
  if client then
    return client
  end
  if vim.api.nvim_buf_get_name(buf) == "" or vim.bo[buf].filetype ~= "sql" then
    vim.notify(M.NOT_A_SQL_FILE, vim.log.levels.WARN)
  else
    vim.notify(
      "querymoon: this SQL file is not attached to the querymoon language server (see :checkhealth querymoon)",
      vim.log.levels.WARN
    )
  end
  return nil
end

--- An LSP position for a 0-based row and byte column in the client's encoding.
local function lsp_position(buf, row, col, client)
  local line = vim.api.nvim_buf_get_lines(buf, row, row + 1, false)[1] or ""
  col = math.min(col, #line)
  return { line = row, character = vim.str_utfindex(line, client.offset_encoding, col, false) }
end

--- The last visual selection as an LSP range (end exclusive).
local function selection_range(buf, client)
  local mode = vim.fn.visualmode()
  local s = vim.api.nvim_buf_get_mark(buf, "<")
  local e = vim.api.nvim_buf_get_mark(buf, ">")
  if s[1] > e[1] or (s[1] == e[1] and s[2] > e[2]) then
    s, e = e, s
  end
  if mode == "v" then
    local line = vim.api.nvim_buf_get_lines(buf, e[1] - 1, e[1], false)[1] or ""
    -- The end mark is on the last selected character; include all of its bytes.
    local last = e[2] + 1
    if last <= #line then
      last = e[2] + #vim.fn.strcharpart(line:sub(e[2] + 1), 0, 1)
    end
    return {
      start = lsp_position(buf, s[1] - 1, s[2], client),
      ["end"] = lsp_position(buf, e[1] - 1, last, client),
    }
  end
  -- Linewise (and blockwise, treated as linewise): whole lines.
  return {
    start = { line = s[1] - 1, character = 0 },
    ["end"] = { line = e[1], character = 0 },
  }
end

--- Sends a run command. The length of the first line tells the server whether a
--- \r before a \n in its text is a line ending or part of the SQL (#265).
--- 'fileformat' does not: after changing only that the server has the old text.
local function request_run(client, buf, command, args)
  local first = vim.api.nvim_buf_get_lines(buf, 0, 1, false)[1] or ""
  args = vim.tbl_extend("force", args, { firstLineBytes = #first })
  client:request("workspace/executeCommand", { command = command, arguments = { args } }, nil, buf)
end

--- The client command `querymoon.run` of the "Run ..." code actions.
function M.run_command(command, ctx)
  local client = vim.lsp.get_client_by_id(ctx.client_id)
  if client and vim.api.nvim_buf_is_valid(ctx.bufnr) then
    request_run(client, ctx.bufnr, command.command, command.arguments[1])
  end
end

--- Runs SQL in the current buffer: mode is "statement" (under the cursor),
--- "selection" (the last visual selection, or the whole lines `lines` =
--- { first, last } (1-based, inclusive) when given) or "file".
function M.run(mode, lines, command)
  local buf = vim.api.nvim_get_current_buf()
  local client = client_for(buf)
  if not client then
    return
  end
  local args = { uri = vim.uri_from_bufnr(buf) }
  if mode == "statement" then
    local cursor = vim.api.nvim_win_get_cursor(0)
    args.mode = "statement"
    args.position = lsp_position(buf, cursor[1] - 1, cursor[2], client)
  elseif mode == "selection" then
    args.mode = "selection"
    if lines then
      args.range = {
        start = { line = lines[1] - 1, character = 0 },
        ["end"] = { line = lines[2], character = 0 },
      }
    else
      args.range = selection_range(buf, client)
    end
  elseif mode == "file" then
    args.mode = "buffer"
  else
    error("querymoon.run: unknown mode " .. tostring(mode))
  end
  request_run(client, buf, command or "querymoon.run", args)
end

--- The client command `querymoon.format` of the "Format statement" / "Format
--- selection" code actions: formats the statements touching the range in its
--- argument. Code action requests carry no indentation settings, so this asks
--- for range formatting with the buffer's ('shiftwidth', 'expandtab').
function M.format_command(command, ctx)
  local buf = ctx.bufnr
  local client = vim.lsp.get_client_by_id(ctx.client_id)
  if not client or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  local params = {
    textDocument = { uri = vim.uri_from_bufnr(buf) },
    range = command.arguments[1].range,
    options = {
      tabSize = vim.lsp.util.get_effective_tabstop(buf),
      insertSpaces = vim.bo[buf].expandtab,
    },
  }
  local tick = vim.api.nvim_buf_get_changedtick(buf)
  client:request("textDocument/rangeFormatting", params, function(err, edits)
    if err then
      vim.notify("querymoon: formatting failed: " .. tostring(err.message), vim.log.levels.WARN)
    elseif edits and vim.api.nvim_buf_is_valid(buf) and vim.api.nvim_buf_get_changedtick(buf) == tick then
      -- Edits for an older text would land in the wrong places.
      vim.lsp.util.apply_text_edits(edits, buf, client.offset_encoding)
    end
  end, buf)
end

--- Sends a command about the current buffer's connection to the server.
local function connection_command(command)
  local buf = vim.api.nvim_get_current_buf()
  local client = client_for(buf)
  if client then
    client:request(
      "workspace/executeCommand",
      { command = command, arguments = { { uri = vim.uri_from_bufnr(buf) } } },
      nil,
      buf
    )
  end
end

--- Cancels the SQL running for the current buffer's connection.
function M.cancel()
  connection_command("querymoon.cancel")
end

--- Commits the transaction of the current buffer's connection.
function M.commit()
  connection_command("querymoon.commit")
end

--- Rolls back the transaction of the current buffer's connection.
function M.rollback()
  connection_command("querymoon.rollback")
end

--- Switches auto-commit of the current buffer's connection on or off.
function M.toggle_auto_commit()
  connection_command("querymoon.toggleAutoCommit")
end

-- Edited result cells (0032, 0055): the app owns the waiting edits. Neovim
-- owns the preview and answers through LSP. If delivery fails, the app channel
-- reports only that the preview closed (edit_preview_closed), never an apply.
-- Ids only grow, so edits_over keeps out old requests arriving late.

--- Closes the preview window (without answering the app); returns what it showed.
local function close_preview()
  local preview = state.preview
  state.preview = nil
  if preview and vim.api.nvim_win_is_valid(preview.win) then
    pcall(vim.api.nvim_win_close, preview.win, true)
  end
  return preview
end

-- Review id -> client id until the answer gets a reply. On disconnect there
-- may be no callback. The app ignores a close once it has taken the review.
local pending_answers = {}

local function preview_closed(id)
  pending_answers[id] = nil
  notify_app("edit_preview_closed", { id = id })
end

local function client_exited(_, _, client_id)
  -- on_exit runs in a fast context, where windows cannot be closed.
  vim.schedule(function()
    confirm.client_exited(client_id)
  end)
  for id, owner in pairs(pending_answers) do
    if owner == client_id then
      preview_closed(id)
    end
  end
end

--- Tells the server to apply or abort the previewed edits.
local function answer_edits(command, preview)
  local id = preview.id
  local params = { command = command, arguments = { { id = id } } }
  for _, client in ipairs(vim.lsp.get_clients({ name = "querymoon" })) do
    if not client:is_stopped() then
      pending_answers[id] = client.id
      local sent = client:request("workspace/executeCommand", params, function(err)
        if err and pending_answers[id] then
          preview_closed(id)
        else
          pending_answers[id] = nil
        end
      end)
      if sent then
        return
      end
    end
  end
  preview_closed(id)
  if command == "querymoon.applyEdits" then
    vim.notify(
      "querymoon: the language server is not running. Changes are still in the grid",
      vim.log.levels.ERROR
    )
  end
end

local function finish_edits(command)
  local preview = close_preview()
  if not preview then
    vim.notify("querymoon: no changes are waiting to be applied", vim.log.levels.WARN)
    return
  end
  answer_edits(command, preview)
end

--- Closes the preview of the edits `id` without answering: the app dropped
--- them (Cancel in the result panel). A newer preview stays.
function M._close_preview(id)
  state.edits_over = math.max(state.edits_over, id)
  if state.preview and state.preview.id <= id then
    close_preview()
  end
end

--- Applies the changes shown in the preview window.
function M.apply_edits()
  finish_edits("querymoon.applyEdits")
end

--- Closes the preview window without applying (the edits stay in the grid).
function M.abort_edits()
  finish_edits("querymoon.abortEdits")
end

--- The size of the preview window for `lines` (wrapped long lines included):
--- room to read SQL, at least 60% of the editor's width and half its height
--- (more if the statements need it), never more than the editor minus a margin.
function M._preview_size(lines, columns, rows)
  local max_width = math.max(20, columns - 4)
  local max_height = math.max(3, rows - 4)
  local longest = 0
  for _, line in ipairs(lines) do
    longest = math.max(longest, vim.fn.strdisplaywidth(line))
  end
  -- +3: the left margin (fold column) and a little space on the right.
  local width = math.min(max_width, math.max(60, math.floor(columns * 0.6), longest + 3))
  local text_width = width - 1
  local needed = 0
  for _, line in ipairs(lines) do
    needed = needed + math.max(1, math.ceil(vim.fn.strdisplaywidth(line) / text_width))
  end
  local height = math.min(max_height, math.max(needed, math.floor(rows * 0.5)))
  return width, height
end

--- Opens a read-only SQL buffer with `lines` in a floating window that has
--- focus, sized by `_preview_size`, with `title` and `footer` on its border.
--- Returns the buffer and the window.
local function open_float(lines, title, footer)
  local buf = vim.api.nvim_create_buf(false, true)
  -- A blank line above and below the statements, so they do not touch the border.
  lines = vim.list_extend({ "" }, lines)
  table.insert(lines, "")
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  local bo = vim.bo[buf]
  bo.buftype = "nofile"
  bo.bufhidden = "wipe"
  bo.swapfile = false
  bo.modifiable = false
  bo.filetype = "sql"
  local width, height = M._preview_size(lines, vim.o.columns, vim.o.lines)
  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    width = width,
    height = height,
    row = math.max(0, math.floor((vim.o.lines - height) / 2) - 1),
    col = math.max(0, math.floor((vim.o.columns - width) / 2)),
    style = "minimal",
    border = "rounded",
    title = " " .. title .. " ",
    title_pos = "center",
    footer = " " .. footer .. " ",
    footer_pos = "center",
  })
  -- Long statements wrap, in this window only; an empty fold column keeps
  -- them off the left border.
  local function set(option, value)
    vim.api.nvim_set_option_value(option, value, { win = win, scope = "local" })
  end
  set("wrap", true)
  set("linebreak", true)
  set("foldcolumn", "1")
  set("foldenable", false)
  set("winhighlight", "FoldColumn:NormalFloat")
  return buf, win
end

--- Shows statements that save edited result cells, read-only, in a floating
--- window with keys to apply (default <CR>) or abort (q, <Esc>). Called by the
--- app; a preview still open is replaced (the app dropped its edits).
function M.preview_edits(id, title, lines)
  if id <= state.edits_over then
    return
  end
  state.edits_over = id - 1
  close_preview()
  local keys = state.keymaps or {}
  local apply, abort = keys.apply_edits, keys.abort_edits
  local hints = {}
  if apply then
    table.insert(hints, apply .. " apply")
  end
  table.insert(hints, (abort and (abort .. " / ") or "") .. "<Esc> abort")
  local buf, win = open_float(lines, "Save " .. title .. "?", table.concat(hints, "  ·  "))
  if apply then
    vim.keymap.set("n", apply, M.apply_edits, { buffer = buf, nowait = true, desc = "Apply the changes" })
  end
  for _, key in ipairs({ abort, "<Esc>" }) do
    if key then
      vim.keymap.set("n", key, M.abort_edits, { buffer = buf, nowait = true, desc = "Abort the changes" })
    end
  end
  state.preview = { id = id, win = win, buf = buf }
  -- Closed some other way (:q, <C-w>c): the changes are not applied.
  vim.api.nvim_create_autocmd("WinClosed", {
    pattern = tostring(win),
    once = true,
    callback = function()
      local preview = state.preview
      if preview and preview.win == win then
        state.preview = nil
        answer_edits("querymoon.abortEdits", preview)
      end
    end,
  })
end

-- SQL to read (decision record 0040, the DDL of a tree object): shown like the
-- edit preview, but nothing waits for an answer; `q` or <Esc> closes it.

--- Shows `lines` of SQL, read-only, in a floating window titled `title`. One
--- at a time: a window still open is replaced.
function M.show_sql(title, lines)
  local shown = state.shown
  if shown and vim.api.nvim_win_is_valid(shown.win) then
    pcall(vim.api.nvim_win_close, shown.win, true)
  end
  local buf, win = open_float(lines, title, "q / <Esc> close")
  local function close()
    pcall(vim.api.nvim_win_close, win, true)
  end
  for _, key in ipairs({ "q", "<Esc>" }) do
    vim.keymap.set("n", key, close, { buffer = buf, nowait = true, desc = "Close" })
  end
  state.shown = { win = win, buf = buf }
  vim.api.nvim_create_autocmd("WinClosed", {
    pattern = tostring(win),
    once = true,
    callback = function()
      if state.shown and state.shown.win == win then
        state.shown = nil
      end
    end,
  })
end

--- Defines the <Plug> mappings and user commands (global, idempotent).
local function define_commands()
  vim.keymap.set("n", actions.statement.plug, function()
    M.run("statement")
  end, { desc = actions.statement.desc })
  vim.keymap.set("x", actions.selection.plug, ":<C-u>lua require('querymoon').run('selection')<CR>", {
    silent = true,
    desc = actions.selection.desc,
  })
  vim.keymap.set("n", actions.file.plug, function()
    M.run("file")
  end, { desc = actions.file.desc })
  vim.keymap.set("n", actions.cancel.plug, M.cancel, { desc = actions.cancel.desc })
  vim.keymap.set("n", actions.commit.plug, M.commit, { desc = actions.commit.desc })
  vim.keymap.set("n", actions.rollback.plug, M.rollback, { desc = actions.rollback.desc })
  vim.keymap.set("n", actions.auto_commit.plug, M.toggle_auto_commit, { desc = actions.auto_commit.desc })

  local function history(action)
    local buf = vim.api.nvim_get_current_buf()
    local client = client_for(buf)
    if client then
      require("querymoon.history")(client, buf, action)
    end
  end
  vim.keymap.set("n", actions.history.plug, function()
    history("list")
  end, { desc = actions.history.desc })
  vim.api.nvim_create_user_command("QuerymoonHistory", function(cmd)
    history(cmd.bang and "all" or "list")
  end, { bang = true, desc = actions.history.desc })
  vim.api.nvim_create_user_command("QuerymoonHistoryClear", function()
    history("clear")
  end, { desc = "Clear query history for this connection" })

  local function run_range(cmd, command)
    if cmd.range > 0 then
      -- The range is the last visual selection's lines (`:'<,'>`, typed after
      -- selecting): run the selection itself, characterwise included. Any other
      -- range (`:2,3`, `:%`) runs exactly its lines, whatever was selected last.
      local s = vim.api.nvim_buf_get_mark(0, "<")[1]
      local e = vim.api.nvim_buf_get_mark(0, ">")[1]
      if s > 0 and math.min(s, e) == cmd.line1 and math.max(s, e) == cmd.line2 then
        M.run("selection", nil, command)
      else
        M.run("selection", { cmd.line1, cmd.line2 }, command)
      end
    else
      M.run("statement", nil, command)
    end
  end
  vim.api.nvim_create_user_command("QuerymoonRun", run_range, { range = true, desc = actions.statement.desc })
  local function plan_command(action, name, command)
    vim.api.nvim_create_user_command(name, function(cmd)
      run_range(cmd, command)
    end, { range = true, desc = action.desc })
    vim.keymap.set("n", action.plug, "<Cmd>" .. name .. "<CR>", { desc = action.desc })
    vim.keymap.set("x", action.plug, ":" .. name .. "<CR>", { silent = true, desc = action.desc })
  end
  plan_command(actions.explain, "QuerymoonExplain", "querymoon.explain")
  plan_command(actions.explain_analyze, "QuerymoonExplainAnalyze", "querymoon.explainAnalyze")
  vim.api.nvim_create_user_command("QuerymoonRunFile", function()
    M.run("file")
  end, { desc = "Run the whole SQL file" })
  vim.api.nvim_create_user_command("QuerymoonCancel", M.cancel, { desc = "Cancel the running SQL" })
  vim.api.nvim_create_user_command("QuerymoonCommit", M.commit, { desc = "Commit the connection's transaction" })
  vim.api.nvim_create_user_command(
    "QuerymoonRollback",
    M.rollback,
    { desc = "Roll back the connection's transaction" }
  )
  vim.api.nvim_create_user_command(
    "QuerymoonApplyEdits",
    M.apply_edits,
    { desc = "Apply the edited result cells shown in the preview" }
  )
  vim.api.nvim_create_user_command(
    "QuerymoonAbortEdits",
    M.abort_edits,
    { desc = "Close the preview of edited result cells without applying them" }
  )
  vim.api.nvim_create_user_command(
    "QuerymoonAutoCommit",
    M.toggle_auto_commit,
    { desc = "Switch auto-commit of the connection on or off" }
  )
end

--- Sets the configured buffer-local mappings in a SQL buffer.
local function map_keys(buf)
  for action, keys in pairs(state.keymaps or {}) do
    local spec = actions[action]
    if spec and type(keys) == "string" and keys ~= "" then
      vim.keymap.set(spec.mode, keys, spec.plug, { buffer = buf, remap = true, desc = spec.desc })
    end
  end
end

--- Starts (or reuses) the querymoon language server client for a buffer.
local function start_client(buf)
  if not state.socket or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  vim.lsp.start({
    name = "querymoon",
    cmd = vim.lsp.rpc.connect(state.socket),
    root_dir = state.working_dir,
    on_exit = client_exited,
    handlers = {
      ["querymoon/runState"] = signs.handler,
      ["querymoon/confirmRun"] = confirm.handler,
    },
    commands = { ["querymoon.format"] = M.format_command, ["querymoon.run"] = M.run_command },
    on_attach = function(client, bufnr)
      request_buffer_info(client, bufnr)
      map_keys(bufnr)
    end,
  }, { bufnr = buf })
end

-- Start screens of popular plugins. The app opens files from its tree, so it
-- starts on an empty buffer instead.
local start_screens = {
  alpha = true,
  dashboard = true,
  ministarter = true,
  snacks_dashboard = true,
  starter = true,
}

--- An untouched, empty, unnamed buffer (like the one Neovim starts with).
local function is_blank(buf)
  return vim.api.nvim_buf_is_loaded(buf)
    and vim.bo[buf].buflisted
    and vim.bo[buf].buftype == ""
    and vim.bo[buf].filetype == ""
    and not vim.bo[buf].modified
    and vim.api.nvim_buf_get_name(buf) == ""
    and vim.api.nvim_buf_line_count(buf) == 1
    and vim.api.nvim_buf_get_lines(buf, 0, 1, false)[1] == ""
end

--- Replaces a start screen in the current window with an empty buffer.
local function leave_start_screen()
  local buf = vim.api.nvim_get_current_buf()
  if not start_screens[vim.bo[buf].filetype] then
    return false
  end
  -- Neovim's first buffer if still blank, else a new one (not :enew, which
  -- would reuse the start screen's buffer along with its mappings).
  local blank = vim.api.nvim_buf_is_valid(1) and is_blank(1) and 1 or vim.api.nvim_create_buf(true, false)
  vim.api.nvim_win_set_buf(0, blank)
  pcall(vim.api.nvim_buf_delete, buf, { force = true })
  return true
end

M._leave_start_screen = leave_start_screen

-- Welcome page (decision record 0026): what the start buffer shows instead of
-- an empty, editable buffer that belongs to no connection.
local welcome_actions = {
  { "statement", "run the statement under the cursor" },
  { "selection", "run the selection (visual mode)" },
  { "file", "run the whole file" },
  { "history", "insert SQL from query history" },
  { "explain", "show the estimated plan (statement or selection)" },
  { "explain_analyze", "execute a read-only query and show the actual plan" },
  { "cancel", "cancel the running SQL" },
  { "commit", "commit the transaction" },
  { "rollback", "roll back the transaction" },
  { "auto_commit", "switch auto-commit on or off" },
}

--- The welcome page: lines and highlights ({ group, line, start col, end col }).
function M._welcome_lines()
  local lines, marks = {}, {}
  local function add(text, group, from, to)
    table.insert(lines, text)
    if group then
      table.insert(marks, { group, #lines - 1, from or 0, to or #text })
    end
  end
  add("querymoon", "Title")
  add("")
  add("SQL runs in files that belong to a connection: a file under")
  add("connections/<id>/sql/ in the working directory runs on connection <id>.")
  add("")
  add("Open a SQL file from the connection tree, or create one:")
  add("right-click a connection, New SQL file…")
  add("")
  add("  :QuerymoonSettings  change the text size and other settings", "Special", 2, 20)
  add("")
  add("In a SQL file (keys from [keymaps] in config.toml):", "Title")
  local width, rows = 0, {}
  for _, entry in ipairs(welcome_actions) do
    local keys = (state.keymaps or {})[entry[1]]
    if type(keys) == "string" and keys ~= "" then
      table.insert(rows, { keys, entry[2] })
      width = math.max(width, #keys)
    end
  end
  if #rows == 0 then
    add("  (no keymaps configured)", "Comment")
  end
  for _, row in ipairs(rows) do
    add(("  %-" .. width .. "s  %s"):format(row[1], row[2]), "Special", 2, 2 + #row[1])
  end
  add("  :QuerymoonRun  :QuerymoonRunFile  :QuerymoonCancel", "Special", 2)
  add("  :QuerymoonHistory  insert previous SQL (! for all executions)", "Special", 2, 19)
  add("  :QuerymoonExplain  :QuerymoonExplainAnalyze", "Special", 2)
  add("  :QuerymoonCommit  :QuerymoonRollback  :QuerymoonAutoCommit", "Special", 2)
  add("")
  if state.working_dir then
    add("Working directory: " .. vim.fn.fnamemodify(state.working_dir, ":~"), "Comment")
  end
  add("  :help querymoon  offline manual", "Special", 2, 17)
  add("More: README at https://github.com/bomgar/querymoon#readme", "Comment")
  add("Hide this page: vim.g.querymoon_welcome = false in your Neovim config", "Comment")
  return lines, marks
end

local welcome_ns = vim.api.nvim_create_namespace("querymoon_welcome")

--- Replaces a blank current buffer with the welcome page (unless turned off).
--- The page is a read-only scratch buffer: never written, no swap file, wiped
--- when another buffer takes its window (e.g. a file opened from the tree).
local function show_welcome()
  local blank = vim.api.nvim_get_current_buf()
  if vim.g.querymoon_welcome == false or not is_blank(blank) then
    return false
  end
  local buf = vim.api.nvim_create_buf(false, true)
  local lines, marks = M._welcome_lines()
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  for _, m in ipairs(marks) do
    vim.api.nvim_buf_set_extmark(buf, welcome_ns, m[2], m[3], { end_col = m[4], hl_group = m[1] })
  end
  local bo = vim.bo[buf]
  bo.buftype = "nofile"
  bo.bufhidden = "wipe"
  bo.swapfile = false
  bo.modified = false
  bo.modifiable = false
  bo.filetype = "querymoon_welcome"
  -- The run keymaps explain themselves here instead of doing nothing.
  map_keys(buf)
  vim.api.nvim_win_set_buf(0, buf)
  -- The blank buffer would linger as an empty listed buffer otherwise.
  if #vim.fn.win_findbuf(blank) == 0 and is_blank(blank) then
    pcall(vim.api.nvim_buf_delete, blank, {})
  end
  return true
end

M._show_welcome = show_welcome

--- Start screen handling: a plugin's start screen or Neovim's blank first
--- buffer give way to the welcome page.
local function start_buffer()
  leave_start_screen()
  show_welcome()
end

--- Called by the app after Neovim started (over RPC). Safe to call again.
function M._attach(opts)
  state.socket = opts.socket
  state.working_dir = opts.working_dir
  state.channel = opts.channel
  state.keymaps = opts.keymaps or {}
  signs.set_nerd_font(opts.nerd_font)
  signs.define_highlights()
  define_commands()

  local group = vim.api.nvim_create_augroup("querymoon", { clear = true })
  vim.api.nvim_create_autocmd("FileType", {
    group = group,
    pattern = "sql",
    callback = function(ev)
      -- Files only: not the preview of edited cells or other scratch buffers.
      if vim.bo[ev.buf].buftype == "" then
        start_client(ev.buf)
      end
    end,
  })
  vim.api.nvim_create_autocmd("BufEnter", {
    group = group,
    callback = function(ev)
      notify_app("buf_enter", buffer_payload(ev.buf))
    end,
  })
  vim.api.nvim_create_autocmd("ColorScheme", {
    group = group,
    callback = function()
      signs.define_highlights()
      send_theme()
    end,
  })
  vim.api.nvim_create_autocmd("OptionSet", { group = group, pattern = "background", callback = send_theme })

  if not state.attached then
    state.attached = true
    start_buffer()
    -- Some start screens open a moment later (scheduled after UIEnter).
    vim.defer_fn(start_buffer, 50)
  end

  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(buf) and vim.bo[buf].filetype == "sql" then
      start_client(buf)
    end
  end
  notify_app("buf_enter", buffer_payload(vim.api.nvim_get_current_buf()))
  send_theme()
end

--- Opens a file using the configured command or function.
function M.open(path)
  local open = config.open
  if type(open) == "function" then
    open(path)
  else
    vim.cmd(open .. " " .. vim.fn.fnameescape(path))
  end
end

-- Files renamed or deleted from the app's tree (decision record 0034). The app
-- changes the file on disk; the file's buffer follows here.

--- A path with its directory resolved (symlinks, `..`) but not its last part,
--- which may be gone from disk already or be a symlink itself.
local function resolved(path)
  return vim.fs.joinpath(vim.fn.resolve(vim.fs.dirname(path)), vim.fs.basename(path))
end

--- The file buffer of `path`, if there is one.
local function file_buffer(path)
  local target = resolved(path)
  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    local name = vim.api.nvim_buf_get_name(buf)
    if name ~= "" and vim.bo[buf].buftype == "" and resolved(name) == target then
      return buf
    end
  end
end

--- Whether `path` is open with unsaved changes.
function M.file_modified(path)
  local buf = file_buffer(path)
  return buf ~= nil and vim.bo[buf].modified
end

--- Appends `lines` to the loaded buffer of the file `path`, after a blank line
--- (none in an empty buffer), as one change that can be undone. Returns
--- false when the file has no loaded buffer: the app appends to the file.
function M.append_to_file(path, lines)
  local buf = file_buffer(path)
  if not buf or not vim.api.nvim_buf_is_loaded(buf) then
    return false
  end
  local count = vim.api.nvim_buf_line_count(buf)
  local last = vim.api.nvim_buf_get_lines(buf, count - 1, count, false)[1]
  local start = count
  local added = vim.list_extend({}, lines)
  if count == 1 and last == "" then
    start = 0
  elseif last ~= "" then
    table.insert(added, 1, "")
  end
  vim.api.nvim_buf_set_lines(buf, start, count, false, added)
  return true
end

--- Gives the buffer of a file renamed on disk from `old` to `new` the new name.
--- Unsaved changes are kept; the language server sees the old document close
--- and the new one open.
function M.file_renamed(old, new)
  local buf = file_buffer(old)
  if not buf then
    return
  end
  local old_name = vim.api.nvim_buf_get_name(buf)
  local attached = #vim.lsp.get_clients({ bufnr = buf, name = "querymoon" }) > 0
  -- An unloaded buffer is loaded for the rename and unloaded again: renaming it
  -- alone would leave it "not edited" (E13 on its next `:write`) too.
  local unloaded = not vim.api.nvim_buf_is_loaded(buf)
  if unloaded then
    vim.fn.bufload(buf)
  end
  -- Neovim's client keeps the URI it attached with (loading attaches it too):
  -- close the old document now; reading the file again attaches it anew.
  for _, client in ipairs(vim.lsp.get_clients({ bufnr = buf, name = "querymoon" })) do
    vim.lsp.buf_detach_client(buf, client.id)
  end
  vim.api.nvim_buf_call(buf, function()
    vim.cmd("keepalt file " .. vim.fn.fnameescape(new))
    -- `:file` marks the buffer as not edited, so `:write` would refuse to
    -- overwrite the (renamed) file: reading it again clears that.
    if vim.bo[buf].modified then
      local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
      local view = vim.fn.winsaveview()
      vim.cmd("silent keepalt keepjumps edit!")
      vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
      vim.fn.winrestview(view)
    else
      vim.cmd("silent keepalt keepjumps edit")
    end
  end)
  if unloaded then
    vim.cmd("bunload " .. buf)
  end
  -- `:file` keeps the old name as an unlisted, unloaded buffer.
  for _, other in ipairs(vim.api.nvim_list_bufs()) do
    if
      other ~= buf
      and vim.api.nvim_buf_get_name(other) == old_name
      and not vim.bo[other].buflisted
      and not vim.api.nvim_buf_is_loaded(other)
    then
      pcall(vim.api.nvim_buf_delete, other, {})
    end
  end
  if attached then
    start_client(buf)
  end
  if buf == vim.api.nvim_get_current_buf() then
    notify_app("buf_enter", buffer_payload(buf))
  end
end

--- Wipes the buffer of a file deleted on disk, discarding unsaved changes.
--- Windows that showed it show their alternate buffer or an empty one.
function M.file_deleted(path)
  local buf = file_buffer(path)
  if not buf then
    return
  end
  for _, win in ipairs(vim.fn.win_findbuf(buf)) do
    local alt = vim.api.nvim_win_call(win, function()
      return vim.fn.bufnr("#")
    end)
    if alt <= 0 or alt == buf or not vim.bo[alt].buflisted then
      alt = vim.api.nvim_create_buf(true, false)
    end
    vim.api.nvim_win_set_buf(win, alt)
  end
  pcall(vim.api.nvim_buf_delete, buf, { force = true })
  show_welcome()
end

--- Runs a file change from the app, reporting errors inside Neovim.
function M._file_change(fn, ...)
  local ok, err = pcall(M[fn], ...)
  if not ok then
    vim.notify("querymoon: " .. tostring(err), vim.log.levels.ERROR)
  end
end

--- Internal state, for the health check and tests.
function M._state()
  return vim.deepcopy(state)
end

return M
