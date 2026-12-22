local MAX_ATTEMPTS = 2

local function artifact(result, label)
  if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
    error(label .. " stopped without a result: " .. tostring(result.stop_reason))
  end
  return result.artifact
end

function workflow.main(inputs)
  local draft = ""
  local critique = ""
  for attempt = 1, MAX_ATTEMPTS do
    --- Draft answer
    --- Produce or revise the answer.
    draft = step("draft_answer", function()
      return artifact(agent.run("draft", {
        inputs = { task = inputs.task, critique = critique },
        allow = {},
      }), "draft").result
    end)

    --- Critique answer
    --- Grade the draft against the rubric.
    local review = step("critique_answer", function()
      return artifact(agent.run("critique", {
        inputs = { task = inputs.task, draft = draft },
        allow = {},
      }), "critique")
    end)
    if review.pass then
      return { result = draft, attempts = attempt, passed = true }
    end
    critique = review.critique
  end
  return { result = draft, attempts = MAX_ATTEMPTS, passed = false }
end
