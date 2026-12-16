local t = require("lazyhand.test")

t.test("routes to a matching promoted harness", function()
  t.mock.introspect({
    workspace = {
      harnesses = {
        { name = "root", path = ".", version = "0.1.0", graph = {} },
        { name = "vuln-triage", path = "harnesses/vuln-triage", version = "0.1.0", graph = { nodes = 4 } },
      },
    },
  })
  t.mock.judge("route", {
    intent = { value = "run", probability = 0.98 },
    matches = { value = true, probability = 0.95 },
  })
  t.mock.harness({ target = "vuln-triage" }, {
    status = "ok",
    output = { findings = 2 },
    run_id = "child-1",
    checks = {},
  })

  local out = t.run({ task = "triage rustsec advisories" })
  t.expect(out.delegated_to):equals("vuln-triage")
  t.expect(out.result.findings):equals(2)
  t.expect(out.draft_created):is_nil()
  t.expect(t.calls.judge):equals(1)
end)

t.test("explores and drafts a reusable harness when no specialist matches", function()
  t.mock.introspect({
    workspace = { harnesses = { { name = "root", path = ".", version = "0.1.0", graph = {} } } },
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
  t.mock.agent("evolve", {
    turns = {
      {
        content = {
          created = true,
          slugs = { "log-scan" },
          parent = "log-scan",
          summary = "drafted _drafts/log-scan",
        },
      },
      {
        content = '{"created":false,"slugs":[],"parent":"","summary":"enough"}',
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
  t.expect(out.next_step):contains("lazyhand harness promote log-scan")
end)

t.test("recovers from delegated mcp.drift via explore and evolve", function()
  t.mock.introspect({
    workspace = {
      harnesses = {
        { name = "root", path = ".", version = "0.1.0", graph = {} },
        { name = "issues", path = "harnesses/issues", version = "0.1.0", graph = { nodes = 3 } },
      },
    },
    run = { run_id = "run-2", steps = {}, usage = {}, grants = {} },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "run", probability = 0.95 },
    matches = { value = true, probability = 0.9 },
  })
  t.mock.harness({ target = "issues" }, {
    status = "failed",
    error = '{"kind":"mcp.drift","server":"github","tool":"list_issues","change":"breaking","reason":"required param state added"}',
    run_id = "child-drift",
    checks = {},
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
  t.mock.agent("evolve", {
    turns = {
      {
        content = {
          created = true,
          slugs = { "issues" },
          parent = "issues",
          summary = "updated issues draft for new schema",
        },
      },
      {
        content = '{"created":false,"slugs":[],"parent":"","summary":"enough"}',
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
  t.expect(out.next_step):contains("lazyhand harness promote issues")
end)

t.test("routes build intent directly to evolve without a keyword prefix", function()
  t.mock.introspect({
    workspace = { harnesses = { { name = "root", path = ".", version = "0.1.0", graph = {} } } },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "build", probability = 0.97 },
    matches = { value = false, probability = 0.99 },
  })
  t.mock.agent("evolve", {
    turns = {
      {
        content = {
          created = true,
          slugs = { "issue-triage" },
          parent = "issue-triage",
          summary = "drafted _drafts/issue-triage",
        },
      },
      {
        content = '{"created":false,"slugs":[],"parent":"","summary":"enough"}',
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
  t.expect(out.next_step):contains("lazyhand harness promote issue-triage")
end)

t.test("repairs a failing draft before succeeding", function()
  t.mock.introspect({
    workspace = { harnesses = { { name = "root", path = ".", version = "0.1.0", graph = {} } } },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "build", probability = 0.95 },
    matches = { value = false, probability = 0.99 },
  })
  t.mock.agent("evolve", {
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
        content = '{"created":false,"slugs":[],"parent":"","summary":"done drafting"}',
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
  t.expect(out.next_step):contains("lazyhand harness promote pr-summary")
end)

t.test("fails visibly when draft validation still fails after two repairs", function()
  t.mock.introspect({
    workspace = { harnesses = { { name = "root", path = ".", version = "0.1.0", graph = {} } } },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "build", probability = 0.95 },
    matches = { value = false, probability = 0.99 },
  })
  t.mock.agent("evolve", {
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
        content = '{"created":false,"slugs":[],"parent":"","summary":"done drafting"}',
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

  local ok, err = pcall(t.run, { task = "we need a workflow that checks releases" })
  t.expect(ok):is_false()
  t.expect(tostring(err)):contains("draft validation failed after 2 repair(s)")
  t.expect(tostring(err)):contains("broken-flow")
end)

t.test("runs tests alongside loadable check errors so one repair fixes both", function()
  t.mock.introspect({
    workspace = { harnesses = { { name = "root", path = ".", version = "0.1.0", graph = {} } } },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "build", probability = 0.96 },
    matches = { value = false, probability = 0.99 },
  })
  t.mock.agent("evolve", {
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
        content = '{"created":false,"slugs":[],"parent":"","summary":"done drafting"}',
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
    workspace = { harnesses = { { name = "root", path = ".", version = "0.1.0", graph = {} } } },
    spec = { lazyhand_version = "0.1.0", capabilities = {}, manifest = {} },
  })
  t.mock.judge("route", {
    intent = { value = "build", probability = 0.96 },
    matches = { value = false, probability = 0.99 },
  })
  t.mock.agent("evolve", {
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
        content = '{"created":false,"slugs":[],"parent":"","summary":"done drafting"}',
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
