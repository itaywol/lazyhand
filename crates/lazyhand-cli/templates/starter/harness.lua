local MAX_REPAIR_ROUNDS = 2
local MAX_TOTAL_REPAIRS = 3
local EVOLVE_MAX_STEPS = 10
local EVOLVE_MAX_TOKENS = 20480
local REPAIR_MAX_STEPS = 8
local REPAIR_MAX_TOKENS = 16384

local function non_empty(value)
  return type(value) == "string" and value ~= ""
end

local function parse_drift(err_text)
  if type(err_text) ~= "string" then return nil end
  local raw = err_text:match("(%b{})")
  if raw then
    local ok, decoded = pcall(json.decode, raw)
    if ok and type(decoded) == "table" and decoded.kind == "mcp.drift" then
      return decoded
    end
  end
  if string.find(err_text, "mcp.drift", 1, true) then
    return { kind = "mcp.drift", reason = err_text }
  end
  return nil
end

local function promoted_candidates(workspace)
  local out = {}
  for _, item in ipairs((workspace and workspace.harnesses) or {}) do
    if item.name and item.name ~= "root" and not item.error then
      out[#out + 1] = item
    end
  end
  return out
end

local function push_slugs(artifact, drafted)
  if type(artifact) ~= "table" or type(artifact.slugs) ~= "table" then
    return false
  end
  local added = false
  for _, slug in ipairs(artifact.slugs) do
    if non_empty(slug) then
      drafted[#drafted + 1] = slug
      added = true
    end
  end
  return added
end

local function unique_slugs(list)
  local seen = {}
  local out = {}
  for _, slug in ipairs(list) do
    if non_empty(slug) and not seen[slug] then
      seen[slug] = true
      out[#out + 1] = slug
    end
  end
  return out
end

local function compact_failure(slug, chk, tst)
  local item = { slug = slug }
  if chk and not chk.ok and type(chk.errors) == "table" and #chk.errors > 0 then
    item.check_errors = chk.errors
  end
  if tst and not tst.ok then
    if non_empty(tst.error) then
      item.test_error = tst.error
    end
    local failed_tests = {}
    for _, case in ipairs(tst.cases or {}) do
      if not case.passed then
        failed_tests[#failed_tests + 1] = {
          name = case.name,
          error = case.error,
        }
      end
    end
    if #failed_tests > 0 then
      item.failed_tests = failed_tests
    end
  end
  return item
end

local function validate_drafts(slugs)
  local failures = {}
  local any_tests_ran = false
  for _, slug in ipairs(slugs) do
    local chk = drafts.check(slug)
    local tst = nil
    local ok = false
    if chk.loadable ~= false then
      tst = drafts.test(slug)
      any_tests_ran = true
      ok = chk.ok == true and tst.ok == true
    end
    check.record("draft." .. slug, ok, {
      check_ok = chk.ok == true,
      loadable = chk.loadable ~= false,
      test_ok = tst ~= nil and tst.ok == true,
      check_errors = chk.errors,
      test_error = tst and tst.error or nil,
      test_failed = tst and tst.failed or nil,
    })
    if not ok then
      failures[#failures + 1] = compact_failure(slug, chk, tst)
    end
  end
  return #failures == 0, failures, any_tests_ran
end

local function format_validation_error(failures, repair_rounds)
  local parts = {}
  for _, item in ipairs(failures) do
    local detail = {}
    for _, err in ipairs(item.check_errors or {}) do
      detail[#detail + 1] = "check: " .. tostring(err)
    end
    if non_empty(item.test_error) then
      detail[#detail + 1] = "test: " .. item.test_error
    end
    for _, case in ipairs(item.failed_tests or {}) do
      detail[#detail + 1] = "test `" .. tostring(case.name) .. "`: " .. tostring(case.error)
    end
    parts[#parts + 1] = item.slug .. " (" .. table.concat(detail, "; ") .. ")"
  end
  return "draft validation failed after "
    .. tostring(repair_rounds)
    .. " repair(s): "
    .. table.concat(parts, " | ")
end

local function evolve_job(task, outcome, drift, run)
  local reference = introspect.spec()
  local drafted = {}
  local parent = nil
  local context = {
    drafted = drafted,
    reference = reference,
  }
  if outcome ~= nil then context.outcome = outcome end
  if drift ~= nil then context.drift = drift end
  if run ~= nil then context.run = run end
  local evolved = agent.run("evolve", {
    inputs = { task = task },
    context = context,
    allow = { "drafts.write", "fs.read", "introspect.spec" },
    max_steps = EVOLVE_MAX_STEPS,
    max_tokens = EVOLVE_MAX_TOKENS,
  })
  local artifact = evolved.artifact
  if evolved.stop_reason == "finished" and type(artifact) == "table" and artifact.created then
    if non_empty(artifact.parent) then
      parent = artifact.parent
    end
    push_slugs(artifact, drafted)
  end

  if non_empty(parent) then
    drafted[#drafted + 1] = parent
  end
  local slugs = unique_slugs(drafted)
  if #slugs == 0 then
    log.info("evolve.complete", {
      drafted = 0,
      repair_rounds = 0,
      valid = true,
    })
    return parent, artifact
  end

  local repair_rounds = 0
  local test_repair_rounds = 0
  while true do
    local ok, failures, any_tests_ran = step("validate_drafts", function()
      return validate_drafts(slugs)
    end)
    if ok then
      log.info("evolve.complete", {
        slugs = slugs,
        parent = parent,
        repair_rounds = repair_rounds,
        test_repair_rounds = test_repair_rounds,
        valid = true,
      })
      return parent, artifact
    end
    local can_repair = repair_rounds < MAX_REPAIR_ROUNDS
      or (repair_rounds < MAX_TOTAL_REPAIRS and test_repair_rounds == 0 and any_tests_ran)
    if not can_repair then
      log.error("evolve.failed", {
        slugs = slugs,
        parent = parent,
        repair_rounds = repair_rounds,
        test_repair_rounds = test_repair_rounds,
        failures = failures,
      })
      error(format_validation_error(failures, repair_rounds))
    end
    repair_rounds = repair_rounds + 1
    if any_tests_ran then
      test_repair_rounds = test_repair_rounds + 1
    end
    local effective_max = (test_repair_rounds == 0 and MAX_TOTAL_REPAIRS)
      or math.max(MAX_REPAIR_ROUNDS, repair_rounds)
    log.warn("evolve.repair", {
      round = repair_rounds,
      max_rounds = effective_max,
      test_repair_rounds = test_repair_rounds,
      failures = failures,
    })
    local repaired = agent.run("evolve", {
      inputs = { task = task },
      context = {
        drafted = slugs,
        reference = reference,
        repair = {
          round = repair_rounds,
          max_rounds = effective_max,
          failures = failures,
        },
      },
      allow = { "drafts.write", "fs.read", "introspect.spec" },
      max_steps = REPAIR_MAX_STEPS,
      max_tokens = REPAIR_MAX_TOKENS,
    })
    artifact = repaired.artifact
    if type(artifact) == "table" then
      if non_empty(artifact.parent) then
        parent = artifact.parent
      end
      push_slugs(artifact, slugs)
      slugs = unique_slugs(slugs)
    end
  end
end

function harness.main(inputs)
  local drift = nil
  local workspace = introspect.workspace()
  local candidates = promoted_candidates(workspace)
  local intent = "run"
  local target = nil
  local best_prob = -1

  if #candidates == 0 then
    local verdict = judge {
      prompt = "route",
      inputs = {
        task = inputs.task,
        harness = "none",
        summary = "{}",
      },
    }
    if verdict.intent and verdict.intent.value == "build" then
      intent = "build"
    end
  else
    for _, item in ipairs(candidates) do
      local verdict = judge {
        prompt = "route",
        inputs = {
          task = inputs.task,
          harness = item.name,
          summary = json.encode(item.graph or {}),
        },
      }
      if verdict.intent and verdict.intent.value == "build" then
        intent = "build"
        target = nil
        break
      end
      if verdict.matches and verdict.matches.value then
        local prob = verdict.matches.probability or 1
        if prob > best_prob then
          target = item.name
          best_prob = prob
        end
      end
    end
  end

  if intent == "build" then
    local parent, artifact = evolve_job(inputs.task, nil, nil, nil)
    return {
      result = artifact,
      draft_created = parent,
      next_step = parent
        and ("Review _drafts/" .. parent .. " and run `lazyhand harness promote " .. parent .. "`.")
        or "No draft was written. Describe the workflow you want to automate and try again.",
    }
  end

  if target then
    local ok, child = pcall(harness.run, target, { task = inputs.task })
    if ok and type(child) == "table" and child.status == "ok" then
      return {
        result = child.output,
        delegated_to = target,
        next_step = "Delegated to harness `" .. target .. "`.",
      }
    end
    local err_text = not ok and tostring(child) or (child and child.error) or "sub-harness failed"
    drift = parse_drift(err_text)
    if not drift then
      return {
        result = { status = (ok and child and child.status) or "failed", error = err_text },
        delegated_to = target,
        next_step = "Inspect harness `" .. target .. "` or run `lazyhand trace last`.",
      }
    end
    log.warn("mcp.drift caught from delegated harness; falling back to explore", {
      target = target,
      reason = drift.reason,
    })
  end

  local explored = agent.run("explore", {
    inputs = { task = inputs.task },
    context = drift and { drift = drift } or nil,
    allow = { "fs.read", "fs.list", "fs.exists", "introspect.workspace" },
  })

  if explored.stop_reason ~= "finished" or inputs.evolve == false then
    return {
      result = explored.artifact,
      next_step = "Approve extra capabilities in a terminal, or run `lazyhand trace last`.",
    }
  end

  local trace = introspect.run()
  local parent, _artifact = evolve_job(inputs.task, explored.artifact, drift, {
    run_id = trace.run_id,
    steps = trace.steps,
    usage = trace.usage,
    grants = trace.grants,
  })
  return {
    result = explored.artifact,
    draft_created = parent,
    next_step = parent
      and ("Review _drafts/" .. parent .. " and run `lazyhand harness promote " .. parent .. "`.")
      or "Done. Ask to draft a harness to scaffold a reusable workflow.",
  }
end
