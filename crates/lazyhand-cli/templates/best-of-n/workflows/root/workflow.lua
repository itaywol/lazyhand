local function artifact(result, label)
  if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
    error(label .. " stopped without a result: " .. tostring(result.stop_reason))
  end
  return result.artifact
end

function workflow.main(inputs)
  local candidates = {}
  for _, style in ipairs({ "concise", "concrete" }) do
    --- Draft candidate
    --- Produce one candidate with a distinct style.
    candidates[style] = step("draft_candidate", function()
      return artifact(agent.run("candidate", {
        inputs = { task = inputs.task, style = style },
        allow = {},
      }), "candidate").result
    end)
  end

  --- Pick winner
  --- Choose the stronger candidate and explain why.
  local pick = step("pick_winner", function()
    return artifact(agent.run("pick", {
      inputs = {
        task = inputs.task,
        concise = candidates.concise,
        concrete = candidates.concrete,
      },
      allow = {},
    }), "pick")
  end)
  return {
    winner = pick.winner,
    result = candidates[pick.winner],
    rationale = pick.rationale,
  }
end
