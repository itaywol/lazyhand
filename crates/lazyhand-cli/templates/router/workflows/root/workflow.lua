local function finished(result, label)
  if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
    error(label .. " stopped without a result: " .. tostring(result.stop_reason))
  end
  return result.artifact
end

function workflow.main(inputs)
  --- Classify task
  --- Use a cheap judge to choose a handler.
  local route = step("classify_task", function()
    local verdict = judge { prompt = "route", inputs = { task = inputs.task } }
    return (verdict.route and verdict.route.value) or "other"
  end)

  --- Dispatch handler
  --- Run the matching handler in plain Lua.
  return step("dispatch_handler", function()
    if route == "summarize" then
      local artifact = finished(agent.run("summarize", {
        inputs = { task = inputs.task },
        allow = {},
      }), "summarize")
      return { route = route, result = artifact.result }
    end
    if route == "extract" then
      local artifact = finished(agent.run("extract", {
        inputs = { task = inputs.task },
        allow = {},
      }), "extract")
      return { route = route, result = artifact.result }
    end
    return { route = "other", result = inputs.task }
  end)
end
