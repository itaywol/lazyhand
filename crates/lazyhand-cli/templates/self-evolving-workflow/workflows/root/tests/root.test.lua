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
