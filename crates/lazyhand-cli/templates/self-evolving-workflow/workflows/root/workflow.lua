local MAX_REPAIR_ROUNDS = 2
local MAX_TOTAL_REPAIRS = 3
local PLAN_ROUNDS_BEFORE_CONFIRM = 3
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

local function budget(limits, steps, tokens)
  limits = limits or {}
  local max_steps = limits.max_agent_steps
  local max_tokens = limits.max_agent_tokens
  if type(max_steps) == "number" and steps > max_steps then steps = max_steps end
  if type(max_tokens) == "number" and tokens > max_tokens then tokens = max_tokens end
  return steps, tokens
end

local function assess(prompt, task, context)
  local steps, tokens = budget(context.author_limits, 2, 16384)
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
  local steps, tokens = budget(context.author_limits, repair and REPAIR_MAX_STEPS or EVOLVE_MAX_STEPS, repair and REPAIR_MAX_TOKENS or EVOLVE_MAX_TOKENS)
  local ok, result = pcall(agent.run, "evolve", {
    inputs = { task = task },
    context = context,
    allow = { "drafts.write", "introspect.spec" },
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
  context.author_limits = policy.limits
  context.roles = policy.roles or {}
  context.provider_inventory = policy.provider_inventory or {}
  context.mcp_inventory = policy.mcp_inventory or {}
  context.existing_workflow = policy.existing_workflow
  return context
end

local function project_map(policy, workspace)
  if not non_empty(policy.run_dir) then return "No project selected" end
  if policy.run_dir == workspace.root then
    return "The target is the author's workspace. Confirm the intended checkout before assuming it is the project."
  end
  local answer = input.ask {
    prompt = "Share a directory map of " .. policy.run_dir .. " with the planning model?\n"
      .. "Names only: top level, src, crates, packages, tests and GitHub workflows. No file contents.",
    type = "confirm", default = false,
  }
  if answer.value ~= true then return "Not shared" end
  local result = {}
  local function list(path)
    local ok, names = pcall(fs.list, path)
    if not ok then result[path] = "Unavailable"; return end
    local visible = {}
    for _, name in ipairs(names) do
      if #visible >= 32 then break end
      if #name <= 80 and name:match("^[%w][%w_.%-]*$") then visible[#visible + 1] = name end
    end
    result[path] = visible
  end
  list("./")
  for _, dir in ipairs({ "src", "crates", "packages", "tests", ".github/workflows" }) do
    local ok, exists = pcall(fs.exists, "./" .. dir)
    if ok and exists then list("./" .. dir) end
  end
  return result
end

local DISCOVERY_SCOPE = {
  ["github.search_repositories"] = "query", ["github.list_repositories"] = "owner",
  ["github.get_repository"] = "repo", ["github.list_directory"] = "repo",
  ["github.list_workflows"] = "repo", ["linear.get_issue"] = "id",
}

local function discovery_tools(inventory)
  local available = {}
  for server, info in pairs(inventory or {}) do
    if info.configured and info.declared and info.transport_allowed then
      for _, tool in ipairs(info.tools or {}) do
        local key = server .. "." .. tool
        if DISCOVERY_SCOPE[key] then available[key] = DISCOVERY_SCOPE[key] end
      end
    end
  end
  return available
end

local function lookup(request, available)
  local key = request.server .. "." .. request.tool
  local field = available[key]
  if not field or #request.arguments > 400 then return "Unavailable for discovery" end
  local valid, args = pcall(json.decode, request.arguments)
  if not valid or type(args) ~= "table" or not non_empty(args[field]) then return "Missing scope" end
  local answer = input.ask {
    prompt = "Call " .. key .. " once and share the result with the planning model?\n"
      .. json.encode(args) .. "\nOnly allow if you trust this server and the exact read operation.",
    type = "confirm", default = false,
  }
  if answer.value ~= true then return "Not shared" end
  local ok, result = pcall(mcp.call, request.server, request.tool, args)
  if not ok then return "Lookup failed or was denied" end
  local encoded = json.encode(result)
  if #encoded <= 4096 then return result end
  return encoded:sub(1, 4096):gsub("[\194-\244][\128-\191]*$", "") .. "… (partial)"
end

local function explore_scope(original, policy, workspace, notes)
  local available = discovery_tools(policy.mcp_inventory)
  local own_workspace = non_empty(policy.run_dir) and policy.run_dir == workspace.root
  local scope = assess("scope", original, {
    author_limits = policy.limits, roles = policy.roles,
    mcp_inventory = policy.mcp_inventory or {}, discovery_tools = available,
    vision = notes.vision, discussion = notes.discussion, feedback = notes.feedback_log,
    previous_plan = notes.content, project_is_author_workspace = own_workspace,
    revising = type(policy.existing_workflow) == "table" and policy.existing_workflow.name or nil,
  })
  if not non_empty(scope.recommendation) or not non_empty(scope.alternative) or not non_empty(scope.question) then
    error("scope returned no recommendation, alternative or question")
  end
  local suggestion = table.concat({
    scope.recommendation, "Alternative: " .. scope.alternative,
    "Integrations: " .. scope.integrations, scope.question,
  }, "\n")
  local access = ""
  if scope.inspect_project and own_workspace then
    access = "Run in points to the author's workspace. For local discovery, start with a project checkout.\n"
  end
  if not next(available) then access = access .. "No MCP lookups enabled for this discussion.\n" end
  local answer = input.ask {
    prompt = access .. suggestion .. "\nWhat should this workflow do differently? Submit an empty answer to use the recommendation.",
    default = "Use the recommendation",
  }
  if answer.status ~= "answered" then return nil end
  if not non_empty(notes.vision) then notes.vision = answer.value end
  notes.discussion = (notes.discussion or "") .. suggestion .. "\nUser: " .. answer.value .. "\n"
  local discovery = { lookups = {} }
  if scope.inspect_project then discovery.project = project_map(policy, workspace) end
  for i, request in ipairs(scope.lookups) do
    if i > 2 then break end
    discovery.lookups[i] = { server = request.server, tool = request.tool, result = lookup(request, available) }
  end
  return discovery
end

local function collaborate(original, policy)
  local spec = introspect.spec()
  local workspace = introspect.workspace()
  local notes = type(policy.planning_notes) == "table" and policy.planning_notes
    or { original = original, feedback_log = {} }
  notes.decision = "deny"
  local discovery, explore = {}, policy.authoring
  if not policy.authoring then
    local vision = input.ask { prompt = "Which integrations, roles and checkpoints matter?", default = original, fallback_default = true }
    notes.vision = vision.value or original
  end
  while true do
    if explore then
      discovery = explore_scope(original, policy, workspace, notes)
      if not discovery then return notes end
    end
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
        vision = notes.vision,
        discussion = notes.discussion,
        feedback = notes.feedback_log,
        previous_plan = notes.content,
        discovery = discovery,
      }),
      allow = { "introspect.spec", "introspect.workspace" },
    })
    if drafted.stop_reason ~= "finished" or type(drafted.artifact) ~= "table" then
      error("brainstorm stopped without a plan")
    end
    local draft = drafted.artifact
    if not non_empty(draft.title) or not non_empty(draft.summary) or not non_empty(draft.content) then
      error("brainstorm returned an incomplete plan")
    end
    local review = input.plan {
      title = draft.title,
      summary = draft.summary,
      content = draft.content,
      path_hint = "plans/workflow-plan.md",
    }
    if review.decision == "accept" then
      if not non_empty(review.content) then error("accepted plan is empty") end
      return review
    end
    notes.content = review.content
    if not non_empty(review.feedback) then return notes end
    local feedback = notes.feedback_log
    feedback[#feedback + 1] = review.feedback
    explore = false
    if policy.authoring or #feedback >= PLAN_ROUNDS_BEFORE_CONFIRM then
      local choice = input.ask {
        prompt = policy.authoring
          and "Use your feedback for another model turn? Revise the plan, explore scope again, pause without drafting, or cancel."
          or "Use your feedback for another model turn?",
        type = "choice",
        options = policy.authoring and { "revise", "explore", "pause", "cancel" } or { "revise", "cancel" },
        default = #feedback < PLAN_ROUNDS_BEFORE_CONFIRM and "revise" or nil,
      }
      explore = policy.authoring and choice.value == "explore"
      if not explore and choice.value ~= "revise" then
        if policy.authoring and choice.value ~= "cancel" then notes.status = "paused" end
        return notes
      end
    end
  end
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
      planning_paused = plan.status == "paused",
      next_step = plan.status == "paused"
        and "Planning paused. Open this author’s history (h) and choose Continue planning. No draft was written."
        or "Plan was not accepted. Describe the workflow you want and try again.",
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
