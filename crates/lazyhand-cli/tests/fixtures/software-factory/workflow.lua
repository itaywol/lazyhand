function workflow.main(inputs)
  local max_retries = math.max(1, math.min(3, tonumber(inputs.max_retries) or 2))
  local feedback = "none"
  local attempts = 0
  local last_summary = ""
  local last_path = "src/app.txt"

  for attempt = 1, max_retries do
    attempts = attempt
    local dev = step("develop_" .. tostring(attempt), function()
      return agent.run("developer", {
        provider = "dev_model",
        inputs = {
          task = inputs.task,
          attempt = tostring(attempt),
          feedback = feedback,
        },
        allow = { "fs.read", "fs.write" },
        max_steps = 4,
      })
    end)
    if dev.stop_reason ~= "finished" or type(dev.artifact) ~= "table" then
      error("developer stopped without a result: " .. tostring(dev.stop_reason))
    end
    last_path = dev.artifact.path or last_path

    local rev = step("review_" .. tostring(attempt), function()
      return agent.run("reviewer", {
        provider = "rev_model",
        inputs = {
          task = inputs.task,
          path = last_path,
          attempt = tostring(attempt),
        },
        allow = { "fs.read" },
        max_steps = 4,
      })
    end)
    if rev.stop_reason ~= "finished" or type(rev.artifact) ~= "table" then
      error("reviewer stopped without a result: " .. tostring(rev.stop_reason))
    end
    last_summary = rev.artifact.summary or ""

    if rev.artifact.approved == true then
      if inputs.verify_file then
        local result = step("verify_file", function()
          return shell.run { program = "test", args = { "-s", "src/app.txt" } }
        end)
        if result.exit_code ~= 0 then
          return { status = "blocked", attempts = attempts, published = false, summary = "Project test failed" }
        end
      end
      local published = false
      if inputs.publish == true then
        local confirm = input.ask {
          prompt = "Publish verified changes for " .. last_path .. "?",
          type = "confirm",
          default = false,
          fallback_default = true,
        }
        if confirm.status == "answered" and confirm.value == true then
          fs.write("src/published.txt", "published:" .. inputs.task .. "\n")
          published = true
        end
      end
      return {
        status = "ok",
        attempts = attempts,
        published = published,
        summary = last_summary,
      }
    end

    local issues = rev.artifact.issues or {}
    feedback = table.concat(issues, "; ")
    if feedback == "" then
      feedback = "reviewer rejected without details"
    end
  end

  return {
    status = "qa_exhausted",
    attempts = attempts,
    published = false,
    summary = "QA retries exhausted: " .. feedback,
  }
end
