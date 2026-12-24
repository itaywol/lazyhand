function workflow.main()
  --- Read state
  --- Load the current state and the previous snapshot.
  local current, previous = step("read_state", function()
    local current = fs.read("workflow://state.txt")
    local previous = fs.exists("workflow://snapshot.txt") and fs.read("workflow://snapshot.txt") or ""
    return current, previous
  end)

  --- Diff state
  --- Skip the model when nothing changed.
  local changed = step("diff_state", function()
    return current ~= previous
  end)
  if not changed then
    return { changed = false, summary = "unchanged" }
  end

  --- Summarize change
  --- Ask the model to describe the detected change.
  local summary = step("summarize_change", function()
    local result = agent.run("summarize", {
      inputs = { previous = previous, current = current },
      allow = {},
    })
    if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
      error("summarize stopped without a result: " .. tostring(result.stop_reason))
    end
    return result.artifact.summary
  end)
  fs.write("workflow://snapshot.txt", current)
  return { changed = true, summary = summary }
end
