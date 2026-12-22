function workflow.main(inputs)
  --- Draft write
  --- Propose the file contents without writing yet.
  local draft = step("draft_write", function()
    local result = agent.run("draft", {
      inputs = { task = inputs.task },
      allow = {},
    })
    if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
      error("draft stopped without a result: " .. tostring(result.stop_reason))
    end
    return result.artifact
  end)

  --- Write approved file
  --- fs.write asks through the native approval channel.
  local wrote = step("write_file", function()
    return fs.write("work/result.txt", draft.content)
  end)
  return { path = "work/result.txt", wrote = wrote }
end
