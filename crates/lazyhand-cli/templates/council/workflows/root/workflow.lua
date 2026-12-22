local function artifact(result, label)
  if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
    error(label .. " stopped without a result: " .. tostring(result.stop_reason))
  end
  return result.artifact
end

function workflow.main(inputs)
  local views = {}
  for _, role in ipairs({ "skeptic", "pragmatist", "specialist" }) do
    --- Collect view
    --- Ask one council member for an independent answer.
    views[role] = step("collect_view", function()
      return artifact(agent.run("member", {
        inputs = { task = inputs.task, role = role },
        allow = {},
      }), "member").answer
    end)
  end

  --- Synthesize verdict
  --- Combine the council views into one decision.
  local verdict = step("synthesize_verdict", function()
    return artifact(agent.run("synthesize", {
      inputs = {
        task = inputs.task,
        skeptic = views.skeptic,
        pragmatist = views.pragmatist,
        specialist = views.specialist,
      },
      allow = {},
    }), "synthesize")
  end)
  return { verdict = verdict.verdict, rationale = verdict.rationale }
end
