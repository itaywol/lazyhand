function workflow.main(inputs)
  --- Collect files
  --- List readable files in the target directory.
  local files = step("collect_files", function()
    local names = fs.list(inputs.dir)
    table.sort(names)
    local out = {}
    for _, name in ipairs(names) do
      local path = inputs.dir .. "/" .. name
      if fs.exists(path) then
        out[#out + 1] = { path = path, text = fs.read(path) }
      end
    end
    return out
  end)

  local notes = {}
  for _, file in ipairs(files) do
    --- Summarize file
    --- Run one focused pass per file.
    local note = step("summarize_file", function()
      local result = agent.run("summarize", {
        inputs = { path = file.path, text = file.text },
        allow = {},
      })
      if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
        error("summarize stopped without a result: " .. tostring(result.stop_reason))
      end
      return result.artifact.summary
    end)
    notes[#notes + 1] = note
  end

  --- Synthesize report
  --- Combine the per-file notes into one summary.
  local summary = step("synthesize_report", function()
    local result = agent.run("synthesize", {
      inputs = { notes = notes },
      allow = {},
    })
    if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
      error("synthesize stopped without a result: " .. tostring(result.stop_reason))
    end
    return result.artifact.summary
  end)
  return { summary = summary, count = #files }
end
