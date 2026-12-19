-- Signs in the sign column for the statements of the latest run of a buffer
-- (decision record 0033). The language server sends `querymoon/runState`
-- notifications; this module turns them into extmarks with a sign.
--
-- Users configure them in their init.lua:
--   require("querymoon").setup({ signs = { ok = "✔", running = { "-", "\\", "|", "/" } } })
--   require("querymoon").setup({ signs = false })  -- no signs

local M = {}

local ns = vim.api.nvim_create_namespace("querymoon_run")

M.namespace = ns

-- States the server sends, with their highlight groups (linked by default).
M.highlights = {
  queued = { "QuerymoonSignQueued", "Comment" },
  running = { "QuerymoonSignRunning", "DiagnosticSignInfo" },
  ok = { "QuerymoonSignOk", "DiagnosticSignOk" },
  failed = { "QuerymoonSignFailed", "DiagnosticSignError" },
  skipped = { "QuerymoonSignSkipped", "DiagnosticSignWarn" },
}

local spinner = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" }

local function nf(code)
  return vim.fn.nr2char(code)
end

-- Default glyphs: plain Unicode, or Nerd Font icons when the app found a font
-- that has them.
M.glyphs = {
  unicode = { queued = "○", running = spinner, ok = "✓", failed = "✗", skipped = "⊘" },
  nerd_font = {
    queued = nf(0xf017), -- nf-fa-clock_o
    running = spinner,
    ok = nf(0xf00c), -- nf-fa-check
    failed = nf(0xf00d), -- nf-fa-times
    skipped = nf(0xf05e), -- nf-fa-ban
  },
}

-- How often the running sign moves to its next frame.
M.FRAME_MS = 100

-- How long after a change of its signs a buffer's 'statuscolumn' is drawn
-- again: longer than a statuscolumn caches signs (snacks.nvim: 50 ms).
M.REFRESH_MS = 75

local options = {
  enabled = true,
  -- User overrides by state; `running` may be a string or a list of frames.
  glyphs = {},
  priority = 20,
}

local state = {
  nerd_font = false,
  -- Per buffer: { run = id, marks = { [index] = { id, state, text } } }.
  runs = {},
  -- Buffers watched for edits (nvim_buf_attach).
  watched = {},
  frame = 1,
  timer = nil,
  -- Per buffer: the pending statuscolumn refresh ({ again = changed since }).
  refresh = {},
}

--- User configuration: false turns the signs off; a table sets glyphs by state
--- (and `priority`).
function M.setup(opts)
  if opts == false then
    options.enabled = false
    M.clear_all()
    return
  end
  opts = opts or {}
  options.enabled = true
  options.priority = opts.priority or options.priority
  for name in pairs(M.highlights) do
    if opts[name] ~= nil then
      options.glyphs[name] = opts[name]
    end
  end
end

--- Defines the highlight groups (again after a colorscheme cleared them).
function M.define_highlights()
  for _, hl in pairs(M.highlights) do
    vim.api.nvim_set_hl(0, hl[1], { link = hl[2], default = true })
  end
end

--- Whether the app found a Nerd Font (picks the default glyphs).
function M.set_nerd_font(found)
  state.nerd_font = found and true or false
end

--- The sign text for a state, at spinner frame `frame`.
function M.glyph(name, frame)
  local glyph = options.glyphs[name]
  if glyph == nil then
    glyph = (state.nerd_font and M.glyphs.nerd_font or M.glyphs.unicode)[name]
  end
  if type(glyph) == "table" then
    glyph = glyph[((frame or 1) - 1) % #glyph + 1]
  end
  return glyph or "?"
end

--- The extmark options for a mark in `name` state spanning to (end_row, end_col).
local function mark_opts(name, end_row, end_col, id)
  return {
    id = id,
    end_row = end_row,
    end_col = end_col,
    -- Text typed at the end belongs to the statement (and changes it). At the
    -- start, a line added above must not: text typed right before the
    -- statement is noticed through the character before it instead.
    end_right_gravity = true,
    sign_text = M.glyph(name, state.frame),
    sign_hl_group = (M.highlights[name] or M.highlights.queued)[1],
    priority = options.priority,
  }
end

local function text_of(buf, row, col, end_row, end_col)
  local ok, lines = pcall(vim.api.nvim_buf_get_text, buf, row, col, end_row, end_col, {})
  return ok and table.concat(lines, "\n") or nil
end

--- The statement's text with the character before it on its line (if any).
local function statement_text(buf, row, col, end_row, end_col)
  local prefix = vim.api.nvim_buf_get_lines(buf, row, row + 1, false)[1] or ""
  local before = prefix:sub(1, col):match("[%z\1-\127\194-\244][\128-\191]*$") or ""
  local text = text_of(buf, row, col, end_row, end_col)
  return text and (before .. "\0" .. text)
end

--- A byte position for an LSP position, clamped to the buffer.
local function byte_position(buf, position, encoding)
  local count = vim.api.nvim_buf_line_count(buf)
  local row = math.min(position.line, count - 1)
  local line = vim.api.nvim_buf_get_lines(buf, row, row + 1, false)[1] or ""
  if position.line >= count then
    return row, #line
  end
  local ok, col = pcall(vim.str_byteindex, line, encoding, position.character, false)
  return row, ok and math.min(col, #line) or #line
end

--- Draws the buffer's 'statuscolumn' again a little after its signs changed.
--- Neovim redraws the lines whose signs change at once, but a statuscolumn
--- that caches signs (e.g. snacks.nvim's) may answer from a cache filled just
--- before the change, and nothing redraws those lines after the cache expires.
--- A pending refresh is not postponed by later changes (updates may keep
--- coming faster than `REFRESH_MS`); changes while it is pending get one more.
local function refresh(buf)
  local pending = state.refresh[buf]
  if pending then
    pending.again = true
    return
  end
  pending = { again = false }
  state.refresh[buf] = pending
  vim.defer_fn(function()
    if state.refresh[buf] ~= pending then
      return
    end
    state.refresh[buf] = nil
    if not vim.api.nvim_buf_is_valid(buf) then
      return
    end
    pcall(vim.api.nvim__redraw, { buf = buf, statuscolumn = true })
    if pending.again then
      refresh(buf)
    end
  end, M.REFRESH_MS)
end

local function clear(buf)
  state.runs[buf] = nil
  if vim.api.nvim_buf_is_valid(buf) then
    vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
    refresh(buf)
  end
end

--- Removes every sign (signs turned off).
function M.clear_all()
  for buf in pairs(state.runs) do
    clear(buf)
  end
  M._update_timer()
end

--- Where a mark is now: row, col, end_row, end_col (nil if it is gone).
local function position_of(buf, mark)
  local pos = vim.api.nvim_buf_get_extmark_by_id(buf, ns, mark.id, { details = true })
  if not pos[1] then
    return nil
  end
  local details = pos[3] or {}
  return pos[1], pos[2], details.end_row or pos[1], details.end_col or pos[2]
end

--- Drops the marks of statements whose text changed. Every mark is checked:
--- several edits in one tick (e.g. a formatter's, bottom-up) move each other's
--- rows, so the rows they touched are not known afterwards.
local function check_edits(buf)
  local run = state.runs[buf]
  if not run or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  local dropped = false
  for index, mark in pairs(run.marks) do
    local row, col, end_row, end_col = position_of(buf, mark)
    if not row then
      run.marks[index] = nil
    elseif statement_text(buf, row, col, end_row, end_col) ~= mark.text then
      pcall(vim.api.nvim_buf_del_extmark, buf, ns, mark.id)
      run.marks[index] = nil
      dropped = true
    end
  end
  if dropped then
    refresh(buf)
  end
  M._update_timer()
end

--- Watches a buffer for edits that change a statement with a sign.
local function watch(buf)
  if state.watched[buf] then
    return
  end
  local pending = false
  local attached = vim.api.nvim_buf_attach(buf, false, {
    on_lines = function(_, b)
      if not state.runs[b] then
        state.watched[b] = nil
        return true -- detach: nothing to watch
      end
      if pending then
        return
      end
      pending = true
      vim.schedule(function()
        pending = false
        check_edits(b)
      end)
    end,
    on_reload = function(_, b)
      clear(b)
      vim.schedule(M._update_timer)
    end,
    on_detach = function(_, b)
      state.watched[b] = nil
      state.runs[b] = nil
      vim.schedule(M._update_timer)
    end,
  })
  state.watched[buf] = attached or nil
end

local function any_running()
  for _, run in pairs(state.runs) do
    for _, mark in pairs(run.marks) do
      if mark.state == "running" then
        return true
      end
    end
  end
  return false
end

--- Sets a mark's sign for its state (where the mark is now).
local function redraw(buf, mark)
  local row, col, end_row, end_col = position_of(buf, mark)
  if row then
    pcall(vim.api.nvim_buf_set_extmark, buf, ns, row, col, mark_opts(mark.state, end_row, end_col, mark.id))
  end
end

--- Advances the running signs by one frame.
function M._tick()
  state.frame = state.frame + 1
  for buf, run in pairs(state.runs) do
    if vim.api.nvim_buf_is_valid(buf) then
      local spun = false
      for _, mark in pairs(run.marks) do
        if mark.state == "running" then
          redraw(buf, mark)
          spun = true
        end
      end
      if spun then
        refresh(buf)
      end
    end
  end
end

--- Starts the spinner while a statement runs, stops it after.
function M._update_timer()
  local running = any_running()
  if running and not state.timer then
    state.timer = vim.uv.new_timer()
    state.timer:start(M.FRAME_MS, M.FRAME_MS, vim.schedule_wrap(function()
      if state.timer then
        M._tick()
      end
    end))
  elseif not running and state.timer then
    state.timer:stop()
    state.timer:close()
    state.timer = nil
  end
end

--- Shows a run's state in `buf`: the first notification of a newer run replaces
--- the signs of the previous one; later ones update the states.
function M.update(buf, params, encoding)
  if buf == 0 then
    buf = vim.api.nvim_get_current_buf()
  end
  if not options.enabled or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  local run = state.runs[buf]
  if run and params.run < run.run then
    return -- an older run's late news
  end
  if not run or run.run ~= params.run then
    clear(buf)
    run = { run = params.run, marks = {} }
    state.runs[buf] = run
    for index, statement in ipairs(params.statements or {}) do
      local range = statement.range
      if type(range) == "table" then
        local row, col = byte_position(buf, range.start, encoding)
        local end_row, end_col = byte_position(buf, range["end"], encoding)
        local ok, id = pcall(
          vim.api.nvim_buf_set_extmark,
          buf,
          ns,
          row,
          col,
          mark_opts(statement.state, end_row, end_col)
        )
        if ok then
          run.marks[index] = {
            id = id,
            state = statement.state,
            text = statement_text(buf, row, col, end_row, end_col),
          }
        end
      end
    end
    watch(buf)
  else
    for index, statement in ipairs(params.statements or {}) do
      local mark = run.marks[index]
      if mark and mark.state ~= statement.state then
        mark.state = statement.state
        redraw(buf, mark)
      end
    end
  end
  refresh(buf)
  M._update_timer()
end

--- Handler of the `querymoon/runState` notification.
function M.handler(err, params, ctx)
  if err or type(params) ~= "table" then
    return
  end
  local client = vim.lsp.get_client_by_id(ctx.client_id)
  if not client then
    return
  end
  for buf in pairs(client.attached_buffers or {}) do
    if vim.api.nvim_buf_is_loaded(buf) and vim.uri_from_bufnr(buf) == params.uri then
      M.update(buf, params, client.offset_encoding)
    end
  end
end

--- The signs in a buffer, for tests: { row, sign text, highlight, state } in row order.
function M._signs(buf)
  if buf == 0 then
    buf = vim.api.nvim_get_current_buf()
  end
  local signs = {}
  local run = state.runs[buf]
  local states = {}
  for _, mark in pairs(run and run.marks or {}) do
    states[mark.id] = mark.state
  end
  for _, m in ipairs(vim.api.nvim_buf_get_extmarks(buf, ns, 0, -1, { details = true })) do
    table.insert(signs, {
      m[2],
      vim.trim(m[4].sign_text or ""),
      m[4].sign_hl_group,
      states[m[1]],
    })
  end
  return signs
end

--- Whether the spinner timer runs, for tests.
function M._spinning()
  return state.timer ~= nil
end

return M
