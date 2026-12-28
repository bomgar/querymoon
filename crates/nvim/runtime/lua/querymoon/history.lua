-- Recall SQL in the originating buffer. Only the server knows its connection.
local api = vim.api

local function label(item)
  return os.date("%Y-%m-%d %H:%M:%S", item.timestamp) .. "  " .. item.outcome
end

-- Older entries can have the \r\n line endings of a fileformat=dos buffer (#265).
local function sql_lines(sql)
  return vim.split(sql:gsub("\r\n", "\n"), "\n", { plain = true })
end

local function preview_lines(item)
  local lines = {
    ("-- %s  %d ms  Executions: %d"):format(label(item), item.duration, item.count),
  }
  if item.rows then
    table.insert(lines, "-- Rows: " .. item.rows)
  end
  for _, field in ipairs({ "database", "source" }) do
    if item[field] then
      table.insert(lines, "-- " .. field .. ": " .. item[field]:gsub("[\r\n]", " "))
    end
  end
  table.insert(lines, "")
  vim.list_extend(lines, sql_lines(item.sql))
  return lines
end

local function preview(item)
  local buf = api.nvim_create_buf(false, true)
  vim.bo[buf].bufhidden = "wipe"
  api.nvim_buf_set_lines(buf, 0, -1, false, preview_lines(item))
  vim.bo[buf].filetype = "sql"
  vim.bo[buf].syntax = "sql"
  vim.bo[buf].modifiable = false
  return { buf = buf }
end

local function pick(items, choose)
  local opts = {
    prompt = "Insert SQL from query history",
    kind = "querymoon_history",
    format_item = function(item)
      return label(item) .. "  " .. item.sql:gsub("%s+", " ")
    end,
  }
  local snacks = package.loaded.snacks
  if snacks and snacks.config.picker.enabled then
    -- Snacks ignores preview_item and hides the select preview by default (#243).
    opts.snacks = {
      source = opts.kind, -- Inherit the normal picker layout instead of the select preset.
      preview = function(ctx)
        ctx.preview:reset()
        ctx.preview:set_lines(preview_lines(ctx.item.item))
        ctx.preview:highlight({ ft = "sql" })
      end,
    }
    return snacks.picker.select(items, opts, choose)
  end
  opts.preview_item = preview
  return vim.ui.select(items, opts, choose)
end

return function(client, buf, action)
  local uri = vim.uri_from_bufnr(buf)
  local cursor = api.nvim_win_get_cursor(0)
  local tick = api.nvim_buf_get_changedtick(buf)
  if action == "clear" and vim.fn.confirm("Clear query history for this connection?", "&Clear\n&Cancel", 2) ~= 1 then
    return
  end
  client:request("querymoon/history", { uri = uri, action = action }, function(err, items)
    if err then
      vim.notify("querymoon: " .. err.message, vim.log.levels.WARN)
    elseif action == "clear" then
      vim.notify("querymoon: query history cleared")
    elseif #items == 0 then
      vim.notify("querymoon: no query history for this connection")
    else
      pick(items, function(choice)
        if not choice then
          return
        end
        if not api.nvim_buf_is_loaded(buf) or vim.uri_from_bufnr(buf) ~= uri
          or api.nvim_buf_get_changedtick(buf) ~= tick or not vim.bo[buf].modifiable then
          vim.notify("querymoon: original buffer changed or unavailable", vim.log.levels.WARN)
          return
        end
        local row, col = cursor[1] - 1, cursor[2]
        api.nvim_buf_call(buf, function()
          -- Close any pending undo block, including edits made by a picker (see :help undo-break).
          vim.go.undolevels = vim.go.undolevels
          api.nvim_buf_set_text(buf, row, col, row, col, sql_lines(choice.sql))
        end)
      end)
    end
  end, buf)
end
