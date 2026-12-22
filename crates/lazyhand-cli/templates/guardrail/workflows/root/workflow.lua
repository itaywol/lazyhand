local function artifact(result, label)
  if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
    error(label .. " stopped without a result: " .. tostring(result.stop_reason))
  end
  return result.artifact
end

function workflow.main(inputs)
  local proposal = ""
  for _ = 1, 2 do
    --- Propose answer
    --- Draft the candidate answer.
    proposal = step("propose_answer", function()
      return artifact(agent.run("propose", {
        inputs = { task = inputs.task, previous = proposal },
        allow = {},
      }), "propose").result
    end)

    --- Check policy
    --- Approve, request a revision, or halt.
    local decision = step("check_policy", function()
      local verdict = judge {
        prompt = "policy",
        inputs = { task = inputs.task, proposal = proposal },
      }
      return (verdict.decision and verdict.decision.value) or "halt"
    end)
    if decision == "approve" then
      return { status = "approved", result = proposal }
    end
    if decision == "halt" then
      return { status = "halted", result = proposal }
    end
  end
  return { status = "halted", result = proposal }
end
