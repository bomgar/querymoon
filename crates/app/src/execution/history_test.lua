local cwd = vim.fn.getcwd()
vim.opt.runtimepath:prepend(cwd .. '/runtime')
require('querymoon')._attach({socket=cwd .. '/lsp.sock', working_dir=cwd, keymaps={history='<F8>'}})
vim.cmd.edit('connections/db/sql/q.sql')
vim.bo.filetype = 'sql'
assert(vim.wait(5000, function() return vim.b.querymoon_connection == 'db' end))
assert(vim.fn.maparg('<F8>', 'n') == '<Plug>(querymoon-history)')
local done = 0
local client = vim.lsp.get_clients({name='querymoon'})[1]
client.handlers['querymoon/runState'] = function(_, params)
  if params.statements[1].state == 'ok' then done = params.run end
end
-- The same SQL counts as one entry whatever the line endings of the buffer.
for _, format in ipairs({'unix', 'dos'}) do
  vim.bo.fileformat = format
  vim.cmd.write()
  vim.cmd.edit({bang=true}) -- Send the whole text again with these line endings.
  local before = done
  vim.cmd.QuerymoonRunFile()
  assert(vim.wait(5000, function() return done > before end))
end
-- The oldest entry has a \r at the end of a line in a string.
local stored = "-- stored\nselect 'a\r\nb' as old;"
local picked = 0
vim.ui.select = function(items, opts, choose)
  assert(opts.kind == 'querymoon_history')
  local line = opts.format_item(items[1])
  assert(line:find('needle') and line:find('ok') and not line:find('\n'))
  local buf = opts.preview_item(items[1]).buf
  local text = table.concat(vim.api.nvim_buf_get_lines(buf,0,-1,false),'\n')
  assert(vim.bo[buf].syntax == 'sql' and text:find('Rows: 1') and text:find('q.sql'))
  assert(text:sub(-#items[1].sql) == items[1].sql)
  vim.api.nvim_buf_delete(buf, {force=true})
  assert(items[#items].sql == stored)
  buf = opts.preview_item(items[#items]).buf
  local old = table.concat(vim.api.nvim_buf_get_lines(buf,0,-1,false),'\n')
  assert(old:sub(-#stored - 1) == '\n' .. stored, vim.inspect(old))
  vim.api.nvim_buf_delete(buf, {force=true})
  if #items == 2 then
    assert(items[1].count == 2 and text:find('Executions: 2'))
    choose(nil)
  else
    choose(items[1])
  end
  picked = #items
end
vim.api.nvim_buf_set_lines(0,0,-1,false,{'αβ'})
vim.api.nvim_win_set_cursor(0,{1,2})
vim.cmd.QuerymoonHistory()
assert(vim.wait(5000, function() return picked == 2 end))
assert(vim.api.nvim_get_current_line() == 'αβ' and vim.api.nvim_win_get_cursor(0)[2] == 2)
vim.cmd('QuerymoonHistory!')
assert(vim.wait(5000, function() return picked == 3 end))
assert(table.concat(vim.api.nvim_buf_get_lines(0,0,-1,false),'|') == 'α-- comment|select  1|  as needle;β')
vim.cmd.undo()
assert(vim.api.nvim_get_current_line() == 'αβ')
-- An enabled Snacks picker takes precedence even with a separate vim.ui.select.
local snacks = {config={picker={enabled=true}}, picker={}}
package.loaded.snacks = snacks
snacks.picker.select = function(items, opts, choose)
  assert(opts.snacks.source == 'querymoon_history' and opts.snacks.layout == nil)
  assert(opts.format_item(items[1]):find('needle'))
  local preview = {}
  function preview:reset() self.lines = {} end
  function preview:set_lines(lines) vim.list_extend(self.lines, lines) end
  function preview:highlight(options) self.ft = options.ft end
  opts.snacks.preview({preview=preview, item={item=items[1]}})
  local text = table.concat(preview.lines, '\n')
  assert(preview.ft == 'sql' and text:find('Executions: 2'))
  assert(text:sub(-#items[1].sql) == items[1].sql)
  opts.snacks.preview({preview=preview, item={item=items[#items]}})
  text = table.concat(preview.lines, '\n')
  assert(text:sub(-#stored - 1) == '\n' .. stored, vim.inspect(text))
  choose(items[#items])
end
vim.api.nvim_win_set_cursor(0,{1,2})
vim.cmd.QuerymoonHistory()
assert(vim.wait(5000, function() return vim.api.nvim_buf_get_lines(0,0,1,false)[1] == 'α-- stored' end))
local inserted = table.concat(vim.api.nvim_buf_get_lines(0,0,-1,false),'\n')
assert(inserted == 'α' .. stored .. 'β', vim.inspect(inserted))
vim.cmd.undo()
assert(vim.api.nvim_get_current_line() == 'αβ')
snacks.config.picker.enabled = false
vim.fn.confirm = function() return 2 end
vim.cmd.QuerymoonHistoryClear()
picked = 0
vim.cmd.QuerymoonHistory()
assert(vim.wait(5000, function() return picked == 2 end))
vim.fn.confirm = function() return 1 end
local cleared = false
vim.notify = function(msg) cleared = msg:find('history cleared') end
vim.cmd.QuerymoonHistoryClear()
assert(vim.wait(5000, function() return cleared end))

-- What history keeps after running these lines.
local function recorded(lines, run)
  vim.api.nvim_buf_set_lines(0,0,-1,false,lines)
  local before, sql = done, nil
  run()
  assert(vim.wait(5000, function() return done > before end))
  vim.ui.select = function(items) sql = items[1].sql end
  vim.cmd.QuerymoonHistory()
  assert(vim.wait(5000, function() return sql end))
  return sql
end
local function run_action()
  vim.lsp.buf.code_action({apply=true, filter=function(action) return action.title == 'Run file' end})
end
-- Without a final newline the text looks the same as from a dos buffer.
vim.bo.fileformat, vim.bo.fixendofline, vim.bo.endofline = 'unix', false, false
assert(recorded({"select 'a\r", "b' as key;"}, vim.cmd.QuerymoonRunFile) == "select 'a\r\nb' as key;")
assert(recorded({"select 'a\r", "b' as action;"}, run_action) == "select 'a\r\nb' as action;")
-- Changing only 'fileformat' does not send the text again.
for i, formats in ipairs({{'dos', 'unix'}, {'unix', 'dos'}}) do
  vim.bo.fileformat = formats[1]
  local name = 'as switched' .. i .. ';'
  local sql = recorded({"select 'a\r", "b'", name}, function()
    vim.wait(500) -- The edit is sent with the old line endings.
    vim.bo.fileformat = formats[2]
    vim.cmd.QuerymoonRunFile()
  end)
  assert(sql == "select 'a\r\nb'\n" .. name, vim.inspect(sql))
end
cleared = false
vim.cmd.QuerymoonHistoryClear()
assert(vim.wait(5000, function() return cleared end))
