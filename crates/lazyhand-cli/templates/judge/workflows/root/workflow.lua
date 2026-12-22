function workflow.main(inputs)
  --- Judge candidate
  --- Score the candidate against the criteria and return a verdict.
  return step("judge_candidate", function()
    local result = agent.run("judge", {
      inputs = {
        candidate = inputs.candidate,
        criteria = inputs.criteria,
      },
      allow = {},
    })
    if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
      error("judge stopped without a result: " .. tostring(result.stop_reason))
    end
    return {
      verdict = result.artifact.verdict,
      score = result.artifact.score,
      rationale = result.artifact.rationale,
    }
  end)
end
