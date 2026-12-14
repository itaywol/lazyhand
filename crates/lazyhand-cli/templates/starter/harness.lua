local function non_empty(value)
  return type(value) == "string" and value ~= ""
end

local function is_draft_request(task)
  local lower = string.lower(task)
  return lower:match("^%s*draft%f[%W]") ~= nil
    or lower:match("^%s*scaffold%f[%W]") ~= nil
    or lower:match("create%s+a?%s*harness%f[%W]") ~= nil
    or lower:match("new%s+harness%f[%W]") ~= nil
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

local function evolve_job(task, mode, outcome, drift, run)
  local drafted = {}
  local artifact = nil
  while true do
    local context = { drafted = drafted }
    if outcome ~= nil then context.outcome = outcome end
    if drift ~= nil then context.drift = drift end
    if run ~= nil then context.run = run end
    local evolved = agent.run("evolve", {
      inputs = { task = task, mode = mode },
      context = context,
      allow = { "drafts.write", "fs.read", "introspect.spec" },
      max_steps = 10,
    })
    artifact = evolved.artifact
    if evolved.stop_reason ~= "finished" or type(artifact) ~= "table" or not artifact.created then
      break
    end
    if not push_slugs(artifact, drafted) then
      break
    end
  end
  return drafted[#drafted], artifact
end

function harness.main(inputs)
  local mode = inputs.mode or "auto"
  local drift = nil

  if mode == "draft" or (mode == "auto" and is_draft_request(inputs.task)) then
    local parent, artifact = evolve_job(inputs.task, "draft", nil, nil, nil)
    return {
      result = artifact,
      draft_created = parent,
      next_step = parent
        and ("Review _drafts/" .. parent .. " and run `lazyhand harness promote " .. parent .. "`.")
        or "No draft was written. Describe the workflow you want to automate and try again.",
    }
  end

  local workspace = introspect.workspace()
  local target = nil
  local best_prob = -1
  for _, item in ipairs(promoted_candidates(workspace)) do
    local verdict = judge {
      prompt = "route",
      inputs = {
        task = inputs.task,
        harness = item.name,
        summary = json.encode(item.graph or {}),
      },
    }
    if verdict.matches and verdict.matches.value then
      local prob = verdict.matches.probability or 1
      if prob > best_prob then
        target = item.name
        best_prob = prob
      end
    end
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
    max_steps = 8,
  })

  if explored.stop_reason ~= "finished" or inputs.evolve == false then
    return {
      result = explored.artifact,
      next_step = "Approve extra capabilities in a terminal, or run `lazyhand trace last`.",
    }
  end

  local trace = introspect.run()
  local parent, _artifact = evolve_job(inputs.task, "evolve", explored.artifact, drift, {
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
      or "Done. Pass mode=draft or ask to draft a harness to scaffold a reusable workflow.",
  }
end
