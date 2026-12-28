local MAX_REPAIR_ROUNDS = 2
local MAX_TOTAL_REPAIRS = 3
local MAX_PLAN_ROUNDS = 3
local EVOLVE_MAX_STEPS = 10
local EVOLVE_MAX_TOKENS = 20480
local REPAIR_MAX_STEPS = 8
local REPAIR_MAX_TOKENS = 16384
local REPAIR_FILE_BYTES = 12288
local REVIEW_FILE_BYTES = 32768
local PROMPT_BATCH = 4
local MAX_PROMPT_BATCHES = 8
local MAX_REVIEW_BATCHES = 12
local AUTHORING_STAGES = { "core", "prompts", "tests" }

local function non_empty(value)
  return type(value) == "string" and value ~= ""
end

local function promoted_candidates(workspace)
  local out = {}
  for _, item in ipairs((workspace and workspace.workflows) or {}) do
    if item.name and item.name ~= "root" and not item.error then
      out[#out + 1] = item
    end
  end
  return out
end

local function add_slug(state, slug)
  if non_empty(slug) and not state.files[slug] then
    state.slugs[#state.slugs + 1] = slug
    state.files[slug] = {}
  end
end

local function budget(policy, steps, tokens)
  local limits = (policy and policy.limits) or {}
  local max_steps = limits.max_agent_steps
  local max_tokens = limits.max_agent_tokens
  if type(max_steps) == "number" and steps > max_steps then steps = max_steps end
  if type(max_tokens) == "number" and tokens > max_tokens then tokens = max_tokens end
  return steps, tokens
end

local function assess(prompt, task, context)
  local steps, tokens = budget(context and context.policy, 2, 16384)
  local result = agent.run(prompt, {
    inputs = { task = task },
    context = context,
    allow = {},
    max_steps = steps,
    max_tokens = tokens,
  })
  if result.stop_reason ~= "finished" or type(result.artifact) ~= "table" then
    error(prompt .. " stopped without a result: " .. tostring(result.stop_reason))
  end
  return result.artifact
end

local function seed_state(state, existing)
  if type(existing) ~= "table" or not non_empty(existing.name) then return end
  add_slug(state, existing.name)
  state.parent = existing.name
  if type(existing.files) == "table" then
    for path, content in pairs(existing.files) do
      if type(path) == "string" and type(content) == "string" then
        state.files[existing.name][path] = content
      end
    end
  end
end

local function has_files(state)
  for _, slug in ipairs(state.slugs) do
    if next(state.files[slug]) then return true end
  end
  return false
end

local function draft_pass(state, task, context)
  context.criteria = state.criteria
  local repair = context.repair ~= nil
  local steps, tokens = budget(context.policy, repair and REPAIR_MAX_STEPS or EVOLVE_MAX_STEPS, repair and REPAIR_MAX_TOKENS or EVOLVE_MAX_TOKENS)
  local ok, result = pcall(agent.run, "evolve", {
    inputs = { task = task },
    context = context,
    allow = { "drafts.write", "fs.read", "introspect.spec" },
    max_steps = steps,
    max_tokens = tokens,
  })
  if not ok and (type(result) ~= "table" or result.kind ~= "limit") then
    error(result)
  end
  local wrote = false
  for _, call in ipairs(result.steps or {}) do
    if call.tool == "drafts.write" and call.ok then
      local args = call.arguments
      add_slug(state, args.name)
      state.files[args.name][args.path] = args.content
      wrote = true
    end
  end
  if not ok or result.stop_reason == "invalid_output" then
    if not wrote then
      if not ok then error(result) end
      error("evolve stopped without a result: invalid_output")
    end
    local interruption = ok and result.stop_reason or result.message
    if type(result) == "table" and result.validation_error then
      interruption = tostring(interruption) .. ": " .. result.validation_error
    end
    state.interruption = interruption
    state.artifact = nil
    log.warn("evolve.interrupted", { error = state.interruption, span_id = result.span_id })
    return
  end
  if result.stop_reason ~= "finished" then
    error("evolve stopped without a result: " .. tostring(result.stop_reason))
  end
  local artifact = result.artifact
  if artifact.created then
    if not wrote and (repair or not context.stage or not has_files(state)) then
      error("evolve reported a draft without writing files")
    end
    for _, slug in ipairs(artifact.slugs) do add_slug(state, slug) end
    add_slug(state, artifact.parent)
    if non_empty(artifact.parent) then state.parent = artifact.parent end
  elseif wrote or repair then
    error("evolve reported no draft after writing or repairing files")
  end
  state.artifact = artifact
end

local function prompt_paths(state)
  local paths = {}
  for _, slug in ipairs(state.slugs) do
    for path, _ in pairs(state.files[slug]) do
      if path:sub(1, 8) == "prompts/" then
        paths[#paths + 1] = slug .. "/" .. path
      end
    end
  end
  table.sort(paths)
  return paths
end

local function review_parts(state, task)
  local parts, batch, used = {}, {}, 0
  local function flush()
    if used == 0 then return end
    if #parts >= MAX_REVIEW_BATCHES then error("draft exceeds the review budget") end
    local verdict = assess("acceptance", task, {
      criteria = state.criteria, plan = state.plan, roles = state.roles,
      component = true, files = batch,
    })
    parts[#parts + 1] = verdict
    batch, used = {}, 0
  end
  for _, slug in ipairs(state.slugs) do
    local paths = {}
    for path in pairs(state.files[slug]) do paths[#paths + 1] = path end
    table.sort(paths)
    for _, path in ipairs(paths) do
      local content = state.files[slug][path]
      local size = #json.encode(content) + #slug + #path + 16
      if size > REVIEW_FILE_BYTES then error("split oversized file: " .. slug .. "/" .. path) end
      if used + size > REVIEW_FILE_BYTES then flush() end
      batch[slug] = batch[slug] or {}
      batch[slug][path] = content
      used = used + size
    end
  end
  flush()
  return parts
end

local function review_drafts(state, task, parent)
  for _, slug in ipairs(state.slugs) do
    if not next(state.files[slug]) then
      error("no writes to review for draft " .. slug)
    end
  end
  local files, parts = state.files, nil
  if #json.encode(files) > REVIEW_FILE_BYTES then
    parts = review_parts(state, task)
    for _, part in ipairs(parts) do
      if not (part.contract and part.typical and part.edge) then
        check.record("draft.acceptance", false, part, "warn")
        return { slug = parent, acceptance = part }
      end
    end
    local entry = files[parent]
    files = { [parent] = { ["manifest.yaml"] = entry["manifest.yaml"], ["workflow.lua"] = entry["workflow.lua"] } }
  end
  local review = assess("acceptance", task, {
    criteria = state.criteria,
    parent = parent,
    files = files,
    components = parts,
    prompts = prompt_paths(state),
    seed = type(state.seed) == "table" and { name = state.seed.name } or nil,
    plan = state.plan,
    roles = state.roles,
  })
  local passed = review.contract and review.typical and review.edge
  check.record("draft.acceptance", passed, review, passed and "info" or "warn")
  if not passed then
    return { slug = parent, acceptance = review }
  end
end

local function repair_files(state, failures)
  local files = {}
  local remaining = REPAIR_FILE_BYTES
  local function include(slug)
    for path, content in pairs(state.files[slug]) do
      if #content <= remaining then
        files["_drafts/" .. slug .. "/" .. path] = content
        remaining = remaining - #content
      end
    end
  end
  if failures[1].acceptance then
    for _, slug in ipairs(state.slugs) do include(slug) end
  else
    for _, failure in ipairs(failures) do include(failure.slug) end
  end
  return files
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

local function validate_drafts(state)
  local failures = {}
  local any_tests_ran = false
  for _, slug in ipairs(state.slugs) do
    local chk = drafts.check(slug)
    if type(chk.files) == "table" then
      state.files[slug] = chk.files
    end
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
    if item.acceptance then
      detail[#detail + 1] = "acceptance: " .. item.acceptance.evidence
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

local function authoring_context(policy, extra)
  local context = extra or {}
  context.policy = { limits = policy.limits, providers = policy.providers, mcp = policy.mcp }
  context.roles = (policy and policy.roles) or {}
  context.provider_inventory = (policy and policy.provider_inventory) or {}
  context.existing_workflow = policy and policy.existing_workflow or nil
  return context
end

local function require_plan(draft)
  if type(draft) ~= "table" or not non_empty(draft.title) or not non_empty(draft.summary) or not non_empty(draft.content) then
    error("brainstorm returned an incomplete plan")
  end
end

local function collaborate(original, policy)
  local spec = introspect.spec()
  local workspace = introspect.workspace()
  local vision = input.ask {
    prompt = "What should this workflow do, and which integrations, roles, and checkpoints matter?",
    default = original,
    fallback_default = true,
  }
  local feedback = {}
  local previous
  local asked = tostring(vision.value or original)
  local rounds = 0
  while rounds < MAX_PLAN_ROUNDS do
    rounds = rounds + 1
    local drafted = agent.run("brainstorm", {
      inputs = {
        task = original,
        spec = json.encode(spec),
        workspace = json.encode(workspace or {}),
        providers = json.encode((policy and policy.providers) or {}),
        mcp = json.encode((policy and policy.mcp) or {}),
      },
      context = authoring_context(policy, {
        original = original,
        vision = asked,
        feedback = feedback,
        previous_plan = previous,
      }),
      allow = { "introspect.spec", "introspect.workspace" },
    })
    if drafted.stop_reason ~= "finished" or type(drafted.artifact) ~= "table" then
      error("brainstorm stopped without a plan")
    end
    require_plan(drafted.artifact)
    local draft = drafted.artifact
    local review = input.plan {
      title = draft.title,
      summary = draft.summary,
      content = draft.content,
      path_hint = "plans/workflow-plan.md",
    }
    if review.decision == "accept" then
      if not non_empty(review.content) then error("accepted plan is empty") end
      review.feedback_log = feedback
      review.original = original
      return review
    end
    if not non_empty(review.feedback) then
      review.feedback_log = feedback
      review.original = original
      return review
    end
    previous = review.content
    feedback[#feedback + 1] = review.feedback
  end
  return { decision = "deny", content = "", feedback = "plan review rounds exhausted", original = original, feedback_log = feedback }
end

local function generate(state, task, context, staged)
  if not staged then
    draft_pass(state, task, context)
    return
  end
  for _, stage in ipairs(AUTHORING_STAGES) do
    context.stage = stage
    if stage ~= "core" and state.parent then
      local core = state.files[state.parent]
      context.core = { manifest = core["manifest.yaml"], lua = core["workflow.lua"] }
      context.prompts_written = prompt_paths(state)
    end
    if stage == "prompts" then
      context.prompt_batch = PROMPT_BATCH
    end
    draft_pass(state, task, context)
    if stage == "prompts" then
      local offset = PROMPT_BATCH
      while state.artifact and state.artifact.more_prompts do
        if offset >= MAX_PROMPT_BATCHES * PROMPT_BATCH then
          error("prompt generation exceeded the batch budget")
        end
        context.prompts_written = prompt_paths(state)
        context.prompt_offset = offset
        draft_pass(state, task, context)
        offset = offset + PROMPT_BATCH
      end
      context.prompt_offset = nil
      context.prompt_batch = nil
    end
  end
  context.stage = nil
end

local function evolve_job(task, outcome, drift, run, plan, staged)
  local policy = introspect.policy()
  local reference = introspect.spec()
  reference.prompt = introspect.spec("prompt").prompt
  reference.provider = (policy.providers and policy.providers.default) or ""
  local state = {
    slugs = {},
    files = {},
    criteria = assess("criteria", task, authoring_context(policy, { plan = plan })),
    plan = plan,
    roles = policy.roles,
    seed = policy.existing_workflow,
  }
  seed_state(state, policy.existing_workflow)
  local context = authoring_context(policy, {
    drafted = state.slugs,
    reference = reference,
    plan = plan,
  })
  if outcome ~= nil then context.outcome = outcome end
  if drift ~= nil then context.drift = drift end
  if run ~= nil then context.run = run end
  generate(state, task, context, staged)
  local slugs = state.slugs
  if #slugs == 0 then
    if state.artifact and state.artifact.created then error("evolve did not identify its draft") end
    log.info("evolve.complete", {
      drafted = 0,
      repair_rounds = 0,
      valid = true,
    })
    return nil, state.artifact
  end

  local repair_rounds = 0
  local test_repair_rounds = 0
  local acceptance_repair_rounds = 0
  while true do
    --- Validate drafts
    --- Check each draft and run its mocked tests.
    --- @group Drafting
    local ok, failures, any_tests_ran = step("validate_drafts", function()
      return validate_drafts(state)
    end)
    if ok then
      local parent = state.parent or (#slugs == 1 and slugs[1])
      if not parent then error("validated multiple drafts but evolve did not identify a parent") end
      --- Review drafts
      --- Compare the workflow with the task and its acceptance criteria.
      --- @group Drafting
      local failure = step("review_drafts", function()
        return review_drafts(state, task, parent)
      end)
      if not failure then
        log.info("evolve.complete", {
          slugs = slugs,
          parent = parent,
          repair_rounds = repair_rounds,
          test_repair_rounds = test_repair_rounds,
          acceptance_repair_rounds = acceptance_repair_rounds,
          valid = true,
        })
        return parent, state.artifact or {
          created = true, slugs = slugs, parent = parent,
          summary = "Validated files recovered after: " .. tostring(state.interruption),
        }
      end
      failures = { failure }
    end
    local checks_only = test_repair_rounds == 0 and acceptance_repair_rounds == 0
    local can_repair = repair_rounds < MAX_REPAIR_ROUNDS
      or (repair_rounds < MAX_TOTAL_REPAIRS and checks_only and any_tests_ran)
    if not can_repair then
      log.error("evolve.failed", {
        slugs = slugs,
        parent = state.parent,
        repair_rounds = repair_rounds,
        test_repair_rounds = test_repair_rounds,
        acceptance_repair_rounds = acceptance_repair_rounds,
        failures = failures,
      })
      error(format_validation_error(failures, repair_rounds))
    end
    repair_rounds = repair_rounds + 1
    if failures[1].acceptance then
      acceptance_repair_rounds = acceptance_repair_rounds + 1
    elseif any_tests_ran then
      test_repair_rounds = test_repair_rounds + 1
    end
    local effective_max = (checks_only and not any_tests_ran and MAX_TOTAL_REPAIRS)
      or math.max(MAX_REPAIR_ROUNDS, repair_rounds)
    log.warn("evolve.repair", {
      round = repair_rounds,
      max_rounds = effective_max,
      test_repair_rounds = test_repair_rounds,
      acceptance_repair_rounds = acceptance_repair_rounds,
      failures = failures,
    })
    draft_pass(state, task, authoring_context(policy, {
      drafted = slugs,
      reference = reference,
      plan = plan,
      repair = {
        round = repair_rounds,
        max_rounds = effective_max,
        failures = failures,
        files = repair_files(state, failures),
      },
    }))
  end
end

local function draft_after_plan(task, outcome, drift, run, staged)
  local policy = introspect.policy()
  --- Collaborate on the workflow plan
  --- @group Planning
  local plan = step("plan_workflow", function()
    return collaborate(task, policy)
  end)
  if plan.decision ~= "accept" then
    return {
      result = plan,
      next_step = "Plan was not accepted. Describe the workflow you want and try again.",
    }
  end
  --- Draft requested workflow
  --- @group Drafting
  local parent, artifact = step("draft_workflow", function()
    return evolve_job(task, outcome, drift, run, plan.content, staged)
  end)
  return {
    result = artifact,
    draft_created = parent,
    next_step = parent
      and ("Review _drafts/" .. parent .. " and run `lazyhand workflow promote " .. parent .. "`.")
      or "No draft was written. Describe the workflow you want to automate and try again.",
  }
end

function workflow.main(inputs)
  local policy = introspect.policy()
  if policy.authoring then
    return draft_after_plan(inputs.task, nil, nil, nil, true)
  end

  local drift = nil
  --- Route task
  --- Decide whether to build a workflow or run an existing one.
  --- @group Routing
  local intent, target = step("route_task", function()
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
          workflow = "none",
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
            workflow = item.name,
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
    return intent, target
  end)

  if intent == "build" then
    return draft_after_plan(inputs.task, nil, nil, nil, false)
  end

  if target then
    --- Run matching workflow
    --- @group Execution
    local ok, child = step("run_workflow", function()
      return pcall(workflow.run, target, { task = inputs.task })
    end)
    if ok and type(child) == "table" and child.status == "ok" then
      return {
        result = child.output,
        delegated_to = target,
        next_step = "Delegated to workflow `" .. target .. "`.",
      }
    end
    if not ok and type(child) == "table" and type(child.detail) == "table" and child.detail.kind == "mcp.drift" then
      drift = child.detail
    end
    if not drift then
      local err_text = not ok and tostring(child) or (child and child.error) or "sub-workflow failed"
      return {
        result = { status = (ok and child and child.status) or "failed", error = err_text },
        delegated_to = target,
        next_step = "Inspect workflow `" .. target .. "` or run `lazyhand trace last`.",
      }
    end
    log.warn("mcp.drift caught from delegated workflow; falling back to explore", {
      target = target,
      reason = drift.reason,
    })
  end

  --- Explore task
  --- Inspect the workspace and identify reusable work.
  --- @group Execution
  local explored = step("explore_task", function()
    return agent.run("explore", {
      inputs = { task = inputs.task },
      context = drift and { drift = drift } or nil,
      allow = { "fs.read", "fs.list", "fs.exists", "introspect.workspace" },
    })
  end)

  if explored.stop_reason ~= "finished" then
    return {
      result = explored.artifact,
      next_step = "Approve extra capabilities in a terminal, or run `lazyhand trace last`.",
    }
  end

  if not drift and not explored.artifact.repeatable then
    return { result = explored.artifact, next_step = "Done. No reusable workflow identified." }
  end

  local trace = introspect.run()
  local drafted = draft_after_plan(inputs.task, explored.artifact, drift, {
    run_id = trace.run_id,
    steps = trace.steps,
    agent_steps = trace.agent_steps,
    usage = trace.usage,
    grants = trace.grants,
  }, false)
  if drafted.draft_created then
    drafted.result = explored.artifact
  end
  return drafted
end
