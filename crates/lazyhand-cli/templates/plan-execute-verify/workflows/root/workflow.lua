local function artifact(result, label)
  if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
    error(label .. " stopped without a result: " .. tostring(result.stop_reason))
  end
  return result.artifact
end

function workflow.main(inputs)
  --- Make plan
  --- Produce a short plan for the goal.
  local plan = step("make_plan", function()
    return artifact(agent.run("plan", {
      inputs = { task = inputs.task },
      allow = {},
    }), "plan").plan
  end)

  --- Execute plan
  --- Carry out the plan with a scoped agent.
  local result = step("execute_plan", function()
    return artifact(agent.run("execute", {
      inputs = { task = inputs.task, plan = plan },
      allow = {},
    }), "execute").result
  end)

  --- Verify result
  --- Check the result against the original goal.
  local verified = step("verify_result", function()
    return artifact(agent.run("verify", {
      inputs = { task = inputs.task, result = result },
      allow = {},
    }), "verify").pass
  end)
  if not verified then
    error("verification failed")
  end
  return { plan = plan, result = result, verified = verified }
end
