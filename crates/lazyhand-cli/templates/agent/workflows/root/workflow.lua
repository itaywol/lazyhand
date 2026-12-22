function workflow.main(inputs)
  --- Run agent
  --- Complete the task with the granted file-read tools.
  return step("run_agent", function()
    local result = agent.run("task", {
      inputs = { task = inputs.task },
      allow = { "fs.read", "fs.list", "fs.exists" },
    })
    if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
      error("agent stopped without a result: " .. tostring(result.stop_reason))
    end
    return { result = result.artifact.result }
  end)
end
