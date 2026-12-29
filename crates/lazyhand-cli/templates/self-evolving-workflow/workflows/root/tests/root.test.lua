local t = require("lazyhand.test")

local function mock_evolution(script, verdicts)
  t.mock.agent("brainstorm", { turns = { { content = {
    title = "Proposed workflow plan",
    summary = "Draft from the requested task",
    content = "# Plan\n\nBuild the requested workflow.",
  } } } })
  t.mock.agent("criteria", { turns = { { content = {
    contract = "Follow the requested interface",
    typical = "Return a result for a complete input",
    edge = "Do not invent missing facts",
  } } } })
  local turns = {}
  for i, turn in ipairs(script.turns) do
    turns[#turns + 1] = { tool_calls = { { name = "drafts.write", arguments = {
      name = turn.content.parent, path = "workflow.lua", content = "-- revision " .. i,
    } } } }
    turns[#turns + 1] = turn
  end
  t.mock.agent("evolve", { turns = turns })
  t.mock.agent("acceptance", { turns = verdicts or { { content = {
    contract = true, typical = true, edge = true, evidence = "Both cases covered",
  } } } })
end

t.test("routes to a matching promoted workflow", function()
  t.mock.introspect({
    workspace = {
      workflows = {
        { name = "root", path = "workflows/root", version = "0.1.0", graph = {} },
        { name = "specialist", path = "workflows/specialist", version = "0.1.0", graph = { nodes = 4 } },
      },
    },
  })
  t.mock.judge("route", {
    intent = { value = "run", probability = 0.98 },
    matches = { value = true, probability = 0.95 },
  })
  t.mock.workflow({ target = "specialist" }, {
    status = "ok",
    output = { findings = 2 },
    run_id = "child-1",
    checks = {},
  })

  local out = t.run({ task = "triage rustsec advisories" })
  t.expect(out.delegated_to):equals("specialist")
  t.expect(out.result.findings):equals(2)
  t.expect(out.draft_created):is_nil()
  t.expect(t.calls.judge):equals(1)
end)

t.test("skips planning and review for a one-off exploration", function()
  t.mock.introspect({ workspace = { workflows = {} } })
  t.mock.judge("route", { intent = { value = "run" }, matches = { value = false } })
  t.mock.agent("explore", { turns = { { content = {
    summary = "No errors", findings = json.array(), repeatable = false,
  } } } })
  local out = t.run({ task = "explain this log entry" })
  t.expect(out.result.summary):equals("No errors")
  t.expect(out.draft_created):is_nil()
end)

t.test("explores and drafts a reusable workflow when no specialist matches", function()
  t.mock.introspect({
    workspace = { workflows = { { name = "root", path = "workflows/root", version = "0.1.0", graph = {} } } },
    run = { run_id = "run-1", steps = {}, usage = {}, grants = {} },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "run", probability = 0.92 },
    matches = { value = false, probability = 0.99 },
  })
  t.mock.agent("explore", {
    turns = {
      {
        content = {
          summary = "scanned workspace logs",
          findings = { "2 warnings" },
          repeatable = true,
        },
      },
    },
  })
  mock_evolution({
    turns = {
      {
        content = {
          created = true,
          slugs = { "log-scan" },
          parent = "log-scan",
          summary = "drafted _drafts/log-scan",
        },
      },
    },
  })
  t.mock.drafts({
    check = { ok = true, errors = {}, warnings = {} },
    test = { ok = true, passed = 1, failed = 0, cases = {} },
  })

  local out = t.run({ task = "scan build logs for warnings" })
  t.expect(out.delegated_to):is_nil()
  t.expect(out.result.summary):equals("scanned workspace logs")
  t.expect(out.draft_created):equals("log-scan")
  t.expect(out.next_step):contains("lazyhand workflow promote log-scan")
end)

t.test("recovers from delegated mcp.drift via explore and evolve", function()
  t.mock.introspect({
    workspace = {
      workflows = {
        { name = "root", path = "workflows/root", version = "0.1.0", graph = {} },
        { name = "issues", path = "workflows/issues", version = "0.1.0", graph = { nodes = 3 } },
      },
    },
    run = { run_id = "run-2", steps = {}, usage = {}, grants = {} },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "run", probability = 0.95 },
    matches = { value = true, probability = 0.9 },
  })
  t.mock.workflow({ target = "issues" }, {
    raise = true,
    error = "required param state added",
    detail = {
      kind = "mcp.drift",
      server = "github",
      tool = "list_issues",
      change = "breaking",
      reason = "required param state added",
    },
  })
  t.mock.agent("explore", {
    turns = {
      {
        content = {
          summary = "recovered after list_issues schema drift",
          findings = { "state parameter is now required" },
          repeatable = true,
        },
      },
    },
  })
  mock_evolution({
    turns = {
      {
        content = {
          created = true,
          slugs = { "issues" },
          parent = "issues",
          summary = "updated issues draft for new schema",
        },
      },
    },
  })
  t.mock.drafts({
    check = { ok = true, errors = {}, warnings = {} },
    test = { ok = true, passed = 1, failed = 0, cases = {} },
  })

  local out = t.run({ task = "list open github issues" })
  t.expect(out.delegated_to):is_nil()
  t.expect(out.result.summary):contains("schema drift")
  t.expect(out.draft_created):equals("issues")
  t.expect(out.next_step):contains("lazyhand workflow promote issues")
end)

t.test("routes build intent directly to evolve without a keyword prefix", function()
  t.mock.introspect({
    workspace = { workflows = { { name = "root", path = "workflows/root", version = "0.1.0", graph = {} } } },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "build", probability = 0.97 },
    matches = { value = false, probability = 0.99 },
  })
  mock_evolution({
    turns = {
      {
        content = {
          created = true,
          slugs = { "issue-triage" },
          parent = "issue-triage",
          summary = "drafted _drafts/issue-triage",
        },
      },
    },
  })
  t.mock.drafts({
    check = { ok = true, errors = {}, warnings = {} },
    test = { ok = true, passed = 2, failed = 0, cases = {} },
  })

  local out = t.run({ task = "we need a new workflow that triages incoming github issues" })
  t.expect(t.calls.judge):equals(1)
  t.expect(out.draft_created):equals("issue-triage")
  t.expect(out.next_step):contains("lazyhand workflow promote issue-triage")
end)

t.test("repairs a failing draft before succeeding", function()
  t.mock.introspect({
    workspace = { workflows = { { name = "root", path = "workflows/root", version = "0.1.0", graph = {} } } },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "build", probability = 0.95 },
    matches = { value = false, probability = 0.99 },
  })
  mock_evolution({
    turns = {
      {
        content = {
          created = true,
          slugs = { "pr-summary" },
          parent = "pr-summary",
          summary = "initial draft",
        },
      },
      {
        content = {
          created = true,
          slugs = { "pr-summary" },
          parent = "pr-summary",
          summary = "repaired manifest grants",
        },
      },
    },
  })
  t.mock.drafts({
    check = {
      { ok = false, errors = { "when.host must be a list of strings" }, warnings = {} },
      { ok = true, errors = {}, warnings = {} },
    },
    test = {
      { ok = true, passed = 1, failed = 0, cases = {} },
    },
  })

  local out = t.run({ task = "build a workflow that summarizes pull requests" })
  t.expect(out.draft_created):equals("pr-summary")
  t.expect(out.next_step):contains("lazyhand workflow promote pr-summary")
end)

t.test("recovers writes when evolve hits a length limit", function()
  t.mock.introspect({
    workspace = { workflows = { { name = "root", path = "workflows/root", version = "0.1.0", graph = {} } } },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "build", probability = 0.95 },
    matches = { value = false, probability = 0.99 },
  })
  mock_evolution({
    turns = {
      {
        finish = "length",
        content = {
          created = true,
          slugs = { "limited" },
          parent = "limited",
          summary = "cut off",
        },
      },
    },
  })
  t.mock.drafts({
    check = { ok = true, errors = {}, warnings = {} },
    test = { ok = true, passed = 1, failed = 0, cases = {} },
  })

  local out = t.run({ task = "build a workflow that stays within a token limit" })
  t.expect(out.draft_created):equals("limited")
  t.expect(out.result.summary):contains("Validated files recovered after")
  t.expect(out.result.summary):contains("max_tokens")
end)

t.test("fails visibly when draft validation still fails after two repairs", function()
  t.mock.introspect({
    workspace = { workflows = { { name = "root", path = "workflows/root", version = "0.1.0", graph = {} } } },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "build", probability = 0.95 },
    matches = { value = false, probability = 0.99 },
  })
  mock_evolution({
    turns = {
      {
        content = {
          created = true,
          slugs = { "broken-flow" },
          parent = "broken-flow",
          summary = "initial draft",
        },
      },
      {
        content = {
          created = true,
          slugs = { "broken-flow" },
          parent = "broken-flow",
          summary = "repair 1",
        },
      },
      {
        content = {
          created = true,
          slugs = { "broken-flow" },
          parent = "broken-flow",
          summary = "repair 2",
        },
      },
    },
  })
  t.mock.drafts({
    check = { ok = true, errors = {}, warnings = {} },
    test = {
      ok = false,
      passed = 0,
      failed = 1,
      cases = { { file = "tests/broken-flow.test.lua", name = "runs", passed = false, error = "assertion failed" } },
    },
  })

  local err = t.expect(function()
    t.run({ task = "we need a workflow that checks releases" })
  end):fails_with("draft validation failed after 2 repair(s)")
  t.expect(tostring(err)):contains("broken-flow")
end)

t.test("runs tests alongside loadable check errors so one repair fixes both", function()
  t.mock.introspect({
    workspace = { workflows = { { name = "root", path = "workflows/root", version = "0.1.0", graph = {} } } },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "build", probability = 0.96 },
    matches = { value = false, probability = 0.99 },
  })
  mock_evolution({
    turns = {
      {
        content = {
          created = true,
          slugs = { "triage" },
          parent = "triage",
          summary = "initial draft",
        },
      },
      {
        content = {
          created = true,
          slugs = { "triage" },
          parent = "triage",
          summary = "fixed both check and test",
        },
      },
    },
  })
  t.mock.drafts({
    check = {
      { ok = false, loadable = true, errors = { "prompt.no_output" }, warnings = {} },
      { ok = true, loadable = true, errors = {}, warnings = {} },
    },
    test = {
      {
        ok = false,
        passed = 0,
        failed = 1,
        cases = { { file = "tests/triage.test.lua", name = "runs", passed = false, error = "wrong label" } },
      },
      { ok = true, passed = 1, failed = 0, cases = {} },
    },
  })

  local out = t.run({ task = "build a workflow that triages issues" })
  t.expect(out.draft_created):equals("triage")
end)

t.test("grants one test-repair round after two unloadable check repairs", function()
  t.mock.introspect({
    workspace = { workflows = { { name = "root", path = "workflows/root", version = "0.1.0", graph = {} } } },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "build", probability = 0.96 },
    matches = { value = false, probability = 0.99 },
  })
  mock_evolution({
    turns = {
      {
        content = {
          created = true,
          slugs = { "triage" },
          parent = "triage",
          summary = "initial draft",
        },
      },
      {
        content = {
          created = true,
          slugs = { "triage" },
          parent = "triage",
          summary = "check repair 1",
        },
      },
      {
        content = {
          created = true,
          slugs = { "triage" },
          parent = "triage",
          summary = "check repair 2",
        },
      },
      {
        content = {
          created = true,
          slugs = { "triage" },
          parent = "triage",
          summary = "test repair",
        },
      },
    },
  })
  t.mock.drafts({
    check = {
      { ok = false, loadable = false, errors = { "front matter missing" }, warnings = {} },
      { ok = false, loadable = false, errors = { "bad inputs mapping" }, warnings = {} },
      { ok = true, loadable = true, errors = {}, warnings = {} },
      { ok = true, loadable = true, errors = {}, warnings = {} },
    },
    test = {
      {
        ok = false,
        passed = 0,
        failed = 1,
        cases = { { file = "tests/triage.test.lua", name = "runs", passed = false, error = "expected true" } },
      },
      { ok = true, passed = 1, failed = 0, cases = {} },
    },
  })

  local out = t.run({ task = "we need a new workflow that triages issues" })
  t.expect(out.draft_created):equals("triage")
end)

local function review_report(verdicts)
  t.mock.introspect({ workspace = { workflows = {} } })
  t.mock.judge("route", { intent = { value = "build" }, matches = { value = false } })
  local draft = { content = {
    created = true, slugs = { "report" }, parent = "report", summary = "drafted",
  } }
  mock_evolution({ turns = { draft, draft, draft } }, verdicts)
  t.mock.drafts({
    check = { ok = true },
    test = { ok = true, passed = 1, failed = 0 },
  })
  return t.run({ task = "build a workflow summarizing customer feedback" })
end

local rejected = { content = {
  contract = true, typical = true, edge = false, evidence = "Invents missing ratings",
} }

t.test("repairs a semantic failure against the original criteria and reviews new writes", function()
  local out = review_report({ rejected, { content = {
    contract = true, typical = true, edge = true, evidence = "Missing ratings marked unknown",
  } } })
  t.expect(out.draft_created):equals("report")
  local order = {}
  local reviews = 0
  for _, span in ipairs(t.spans("lazyhand.agent")) do
    local name = span.attributes["prompt.name"]
    local context = span.attributes.context
    order[#order + 1] = name
    if name ~= "evolve" and name ~= "brainstorm" then
      t.expect(#span.attributes.allow):equals(0)
    end
    if name ~= "criteria" and name ~= "brainstorm" then
      t.expect(context.criteria.edge):equals("Do not invent missing facts")
    end
    if name == "acceptance" then
      reviews = reviews + 1
      t.expect(context.files.report["workflow.lua"]):equals("-- revision " .. reviews)
    elseif name == "evolve" and context.repair then
      t.expect(context.repair.failures[1].acceptance.evidence):equals("Invents missing ratings")
      t.expect(context.repair.files["_drafts/report/workflow.lua"]):equals("-- revision 1")
    end
  end
  t.expect(table.concat(order, ",")):equals("brainstorm,criteria,evolve,acceptance,evolve,acceptance")
end)

t.test("fails visibly when semantic repairs are exhausted", function()
  local err = t.expect(function()
    review_report({ rejected, rejected, rejected })
  end):fails_with("after 2 repair(s)")
  t.expect(tostring(err)):contains("Invents missing ratings")
end)

t.test("does not accept malformed review results", function()
  local invalid = { content = { contract = true, typical = true, edge = true } }
  t.expect(function()
    review_report({ invalid, invalid })
  end):fails_with("acceptance stopped without a result: invalid_output")
end)

local function authoring_policy(extra, scope, answers)
  local policy = {
    authoring = true,
    providers = { default = "ollama", allow = { "ollama", "openai" } },
    roles = { triage = "openai" },
    provider_inventory = {
      ollama = { model = "gpt-oss:20b", kind = "ollama" },
      openai = { model = "gpt-4o-mini", kind = "openai_compat" },
    },
    limits = { max_agent_steps = 12, max_agent_tokens = 24576 },
  }
  for key, value in pairs(extra or {}) do policy[key] = value end
  t.mock.introspect({
    workspace = { workflows = {} },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
    policy = policy,
  })
  t.mock.agent("scope", { turns = { { content = {
    recommendation = "Start from a ticket or free text and validate the need.",
    alternative = "Start with a manual intake.",
    integrations = "GitHub for repository scope, Linear for tickets.",
    question = "Should implementation include tests?",
    inspect_project = scope and scope.inspect_project or false,
    lookups = scope and scope.lookups or json.array(),
  } } } })
  t.mock.input(answers or { "Include development", "revise" })
end

local function staged_turns(slug, writes)
  local turns = {}
  for _, batch in ipairs(writes) do
    for _, file in ipairs(batch) do
      turns[#turns + 1] = { tool_calls = { { name = "drafts.write", arguments = {
        name = slug, path = file.path, content = file.content,
      } } } }
    end
    turns[#turns + 1] = { content = {
      created = true, slugs = { slug }, parent = slug, summary = "staged " .. slug,
    } }
  end
  return turns
end

t.test("explicit authoring bypasses routing and stages a complete draft", function()
  authoring_policy()
  t.mock.agent("brainstorm", { turns = { { content = {
    title = "Proposed workflow plan",
    summary = "Draft from the requested task",
    content = "# Plan\n\nTriage issues with a review role.",
  } } } })
  t.mock.agent("criteria", { turns = { { content = {
    contract = "Follow the requested interface",
    typical = "Return a result for a complete input",
    edge = "Do not invent missing facts",
  } } } })
  t.mock.agent("evolve", { turns = staged_turns("issue-triage", {
    {
      { path = "manifest.yaml", content = "name: issue-triage\n" },
      { path = "workflow.lua", content = "-- core\n" },
    },
    { { path = "prompts/triage.md", content = "triage prompt\n" } },
    { { path = "tests/issue-triage.test.lua", content = "-- tests\n" } },
  }) })
  t.mock.agent("acceptance", { turns = { { content = {
    contract = true, typical = true, edge = true, evidence = "Complete staged set",
  } } } })
  t.mock.drafts({
    check = { ok = true, errors = {}, warnings = {} },
    test = { ok = true, passed = 1, failed = 0, cases = {} },
  })

  local out = t.run({ task = "design a workflow that triages incoming issues" })
  t.expect(t.calls.judge):equals(0)
  t.expect(out.draft_created):equals("issue-triage")
  t.expect(out.next_step):contains("lazyhand workflow promote issue-triage")
  local stages = {}
  local saw_roles = false
  for _, span in ipairs(t.spans("lazyhand.agent")) do
    local name = span.attributes["prompt.name"]
    local context = span.attributes.context
    if name == "evolve" then
      stages[#stages + 1] = context.stage
      t.expect(context.roles.triage):equals("openai")
      t.expect(context.provider_inventory.openai.kind):equals("openai_compat")
      saw_roles = true
    end
    if name == "acceptance" then
      t.expect(context.files["issue-triage"]["manifest.yaml"]):equals("name: issue-triage\n")
      t.expect(context.files["issue-triage"]["prompts/triage.md"]):equals("triage prompt\n")
      t.expect(context.files["issue-triage"]["tests/issue-triage.test.lua"]):equals("-- tests\n")
    end
  end
  t.expect(saw_roles):is_true()
  t.expect(table.concat(stages, ",")):equals("core,prompts,tests")
end)

t.test("rejected plan writes no draft files", function()
  authoring_policy()
  t.mock.agent("brainstorm", { turns = { { content = {
    title = "Proposed workflow plan",
    summary = "Draft from the requested task",
    content = "# Plan\n\nBuild the requested workflow.",
  } } } })
  t.mock.plan({ { decision = "deny", content = "# Plan\n\nBuild the requested workflow.", feedback = "" } })

  local out = t.run({ task = "design a workflow that triages incoming issues" })
  t.expect(out.draft_created):is_nil()
  t.expect(out.next_step):contains("Plan was not accepted")
  for _, span in ipairs(t.spans("lazyhand.agent")) do
    t.expect(span.attributes["prompt.name"]):not_equals("evolve")
    t.expect(span.attributes["prompt.name"]):not_equals("criteria")
  end
end)

t.test("plan revisions keep the original task and cumulative feedback", function()
  authoring_policy()
  t.mock.agent("brainstorm", { turns = {
    { content = {
      title = "Proposed workflow plan",
      summary = "First plan",
      content = "# Plan\n\nFirst draft.",
    } },
    { content = {
      title = "Proposed workflow plan",
      summary = "Revised plan",
      content = "# Plan\n\nAdd a review step.",
    } },
  } })
  t.mock.plan({
    { decision = "deny", content = "# Plan\n\nFirst draft.", feedback = "add a review step" },
    { decision = "accept", content = "# Plan\n\nAdd a review step." },
  })
  t.mock.agent("criteria", { turns = { { content = {
    contract = "Follow the requested interface",
    typical = "Return a result for a complete input",
    edge = "Do not invent missing facts",
  } } } })
  t.mock.agent("evolve", { turns = staged_turns("issue-triage", {
    {
      { path = "manifest.yaml", content = "name: issue-triage\n" },
      { path = "workflow.lua", content = "-- core\n" },
    },
    { { path = "prompts/triage.md", content = "triage prompt\n" } },
    { { path = "tests/issue-triage.test.lua", content = "-- tests\n" } },
  }) })
  t.mock.agent("acceptance", { turns = { { content = {
    contract = true, typical = true, edge = true, evidence = "Revised plan covered",
  } } } })
  t.mock.drafts({
    check = { ok = true, errors = {}, warnings = {} },
    test = { ok = true, passed = 1, failed = 0, cases = {} },
  })

  local out = t.run({ task = "design a workflow that triages incoming issues" })
  t.expect(out.draft_created):equals("issue-triage")
  local brainstorms = 0
  for _, span in ipairs(t.spans("lazyhand.agent")) do
    if span.attributes["prompt.name"] == "brainstorm" then
      brainstorms = brainstorms + 1
      t.expect(span.attributes.context.original):equals("design a workflow that triages incoming issues")
      if brainstorms == 2 then
        t.expect(span.attributes.context.feedback[1]):equals("add a review step")
        t.expect(span.attributes.context.previous_plan):contains("First draft")
      end
    end
  end
  t.expect(brainstorms):equals(2)
end)

local function planning_turns(n)
  local turns, reviews = {}, {}
  for i = 1, n do
    local content = "# Plan " .. i
    turns[i] = { content = { title = "Proposal", summary = "Scope", content = content } }
    reviews[i] = { decision = "deny", content = content, feedback = "Comment " .. i }
  end
  t.mock.agent("brainstorm", { turns = turns })
  t.mock.plan(reviews)
end

t.test("third review can request another revision and pause without losing comments", function()
  authoring_policy(nil, nil, { "Make it portable", "revise", "revise", "revise", "pause" })
  planning_turns(4)
  local out = t.run({ task = "Create a portable workflow" })
  t.expect(out.draft_created):is_nil()
  t.expect(out.result.status):equals("paused")
  t.expect(out.result.feedback_log[4]):equals("Comment 4")
  t.expect(out.result.content):equals("# Plan 4")
  t.expect(out.result.vision):equals("Make it portable")
  local spans = t.spans("lazyhand.agent")
  t.expect(#spans):equals(5)
  t.expect(spans[5].attributes.context.previous_plan):equals("# Plan 3")
  t.expect(spans[5].attributes.context.feedback[3]):equals("Comment 3")
end)

t.test("continuation uses prior feedback, asks again and does not restore approval", function()
  authoring_policy({ planning_notes = {
    original = "Build it", content = "Earlier plan", vision = "Develop and verify",
    discussion = "Prior question", feedback_log = { "Check GitHub repositories first" },
  } }, nil, { "Use two roles", "cancel" })
  planning_turns(1)
  local out = t.run({ task = "Build it" })
  local spans = t.spans("lazyhand.agent")
  t.expect(spans[1].attributes["prompt.name"]):equals("scope")
  t.expect(spans[1].attributes.context.feedback[1]):equals("Check GitHub repositories first")
  local context = spans[2].attributes.context
  t.expect(context.previous_plan):equals("Earlier plan")
  t.expect(context.discussion):contains("Prior question")
  t.expect(context.discussion):contains("Use two roles")
  t.expect(out.result.decision):equals("deny")
  t.expect(out.result.status):is_nil()
  t.expect(out.draft_created):is_nil()
end)

t.test("discovery declines reads and filters unconfigured and non-discovery tools", function()
  local policy = {
    run_dir = "/sample",
    mcp_inventory = {
      github = { configured = true, declared = true, transport_allowed = true,
        tools = { "search_repositories", "delete_repository", "*" } },
      linear = { configured = false, declared = true, transport_allowed = false, tools = { "get_issue" } },
    },
  }
  authoring_policy(policy, {
    inspect_project = true,
    lookups = {
      { server = "github", tool = "delete_repository", arguments = '{"repo":"x"}' },
      { server = "github", tool = "search_repositories", arguments = '{"query":"org:example"}' },
    },
  }, { "Include development", false, false, "pause" })
  planning_turns(1)
  local out = t.run({ task = "Develop a feature" })
  local spans = t.spans("lazyhand.agent")
  local eligible = spans[1].attributes.context.discovery_tools
  t.expect(eligible["github.search_repositories"]):equals("query")
  t.expect(eligible["github.delete_repository"]):is_nil()
  t.expect(eligible["linear.get_issue"]):is_nil()
  t.expect(#spans[1].attributes.allow):equals(0)
  local discovery = spans[2].attributes.context.discovery
  t.expect(discovery.project):equals("Not shared")
  t.expect(discovery.lookups[1].result):equals("Unavailable for discovery")
  t.expect(discovery.lookups[2].result):equals("Not shared")
  t.expect(t.calls.mcp):equals(0)
  t.expect(out.result.status):equals("paused")
end)

t.test("reviews large prompt batches before the final workflow contract", function()
  authoring_policy()
  t.mock.agent("brainstorm", { turns = { { content = {
    title = "Workflow", summary = "Scope", content = "Use independent review roles",
  } } } })
  t.mock.agent("criteria", { turns = { { content = {
    contract = "Respect role bindings", typical = "Accept", edge = "Reject",
  } } } })
  local content = string.rep("a", 8400)
  local turns = staged_turns("factory", {
    { { path = "manifest.yaml", content = "name: factory" }, { path = "workflow.lua", content = "-- entry" } },
    { { path = "prompts/a.md", content = content }, { path = "prompts/b.md", content = content } },
    { { path = "prompts/c.md", content = content }, { path = "prompts/d.md", content = content } },
    { { path = "tests/factory.test.lua", content = "-- cases" } },
  })
  turns[6].content.more_prompts = true
  t.mock.agent("evolve", { turns = turns })
  local verdict = { content = { contract = true, typical = true, edge = true, evidence = "Reviewed" } }
  t.mock.agent("acceptance", { turns = { verdict, verdict, verdict } })
  t.mock.drafts({
    check = { ok = true, errors = {}, warnings = {} },
    test = { ok = true, passed = 1, failed = 0, cases = {} },
  })
  local out = t.run({ task = "Build a factory" })
  t.expect(out.draft_created):equals("factory")
  local reviews = 0
  for _, span in ipairs(t.spans("lazyhand.agent")) do
    if span.attributes["prompt.name"] == "acceptance" then
      reviews = reviews + 1
      if reviews == 3 then
        t.expect(#span.attributes.context.components):equals(2)
        t.expect(#span.attributes.context.prompts):equals(4)
      end
    end
  end
  t.expect(reviews):equals(3)
end)

t.test("editing reviews the complete seed and pins generated roles", function()
  authoring_policy({
    existing_workflow = {
      name = "issue-triage",
      files = {
        ["manifest.yaml"] = "name: issue-triage\n",
        ["workflow.lua"] = "-- seed lua\n",
        ["prompts/triage.md"] = "seed prompt\n",
        ["tests/issue-triage.test.lua"] = "-- seed tests\n",
      },
    },
  })
  t.mock.agent("brainstorm", { turns = { { content = {
    title = "Proposed workflow plan",
    summary = "Revise the existing workflow",
    content = "# Plan\n\nAdd a review stage.",
  } } } })
  t.mock.agent("criteria", { turns = { { content = {
    contract = "Follow the requested interface",
    typical = "Return a result for a complete input",
    edge = "Do not invent missing facts",
  } } } })
  t.mock.agent("evolve", { turns = staged_turns("issue-triage", {
    { { path = "workflow.lua", content = "-- revised lua\n" } },
    { { path = "prompts/review.md", content = "review prompt\n" } },
    { { path = "tests/issue-triage.test.lua", content = "-- revised tests\n" } },
  }) })
  t.mock.agent("acceptance", { turns = { { content = {
    contract = true, typical = true, edge = true, evidence = "Seed files retained",
  } } } })
  t.mock.drafts({
    check = { ok = true, errors = {}, warnings = {}, files = {
      ["manifest.yaml"] = "name: issue-triage\n",
      ["workflow.lua"] = "-- revised lua\n",
      ["prompts/triage.md"] = "seed prompt\n",
      ["prompts/review.md"] = "user edited this prompt on disk\n",
      ["tests/issue-triage.test.lua"] = "-- revised tests\n",
    } },
    test = { ok = true, passed = 1, failed = 0, cases = {} },
  })

  local out = t.run({ task = "add a review stage to the triage workflow" })
  t.expect(out.draft_created):equals("issue-triage")
  for _, span in ipairs(t.spans("lazyhand.agent")) do
    if span.attributes["prompt.name"] == "acceptance" then
      local files = span.attributes.context.files["issue-triage"]
      t.expect(files["manifest.yaml"]):equals("name: issue-triage\n")
      t.expect(files["prompts/triage.md"]):equals("seed prompt\n")
      t.expect(files["workflow.lua"]):equals("-- revised lua\n")
      t.expect(files["prompts/review.md"]):equals("user edited this prompt on disk\n")
      t.expect(span.attributes.context.seed.name):equals("issue-triage")
      t.expect(span.attributes.context.roles.triage):equals("openai")
    end
  end
end)

t.test("explore drafting still requires an accepted plan", function()
  t.mock.introspect({
    workspace = { workflows = { { name = "root", path = "workflows/root", version = "0.1.0", graph = {} } } },
    run = { run_id = "run-1", steps = {}, usage = {}, grants = {} },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "run", probability = 0.92 },
    matches = { value = false, probability = 0.99 },
  })
  t.mock.agent("explore", {
    turns = {
      {
        content = {
          summary = "scanned workspace logs",
          findings = { "2 warnings" },
          repeatable = true,
        },
      },
    },
  })
  t.mock.agent("brainstorm", { turns = { { content = {
    title = "Proposed workflow plan",
    summary = "Draft from the requested task",
    content = "# Plan\n\nBuild the requested workflow.",
  } } } })
  t.mock.plan({ { decision = "deny", content = "# Plan\n\nBuild the requested workflow." } })

  local out = t.run({ task = "scan build logs for warnings" })
  t.expect(out.draft_created):is_nil()
  t.expect(out.next_step):contains("Plan was not accepted")
end)
