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
    spec = { lazyhand_version = "0.1.0", workspace = {}, capabilities = {} },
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
        content = {
          created = false,
          slugs = { "done" },
          parent = "",
          summary = "enough",
        },
      },
    },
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
    spec = { lazyhand_version = "0.1.0", workspace = {}, capabilities = {} },
  })
  t.mock.judge("route", {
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
        content = {
          created = false,
          slugs = { "done" },
          parent = "",
          summary = "enough",
        },
      },
    },
  })

  local out = t.run({ task = "list open github issues" })
  t.expect(out.delegated_to):is_nil()
  t.expect(out.result.summary):contains("schema drift")
  t.expect(out.draft_created):equals("issues")
  t.expect(out.next_step):contains("lazyhand harness promote issues")
end)

t.test("drafts a new harness directly", function()
  t.mock.introspect({
    spec = { lazyhand_version = "0.1.0", workspace = {}, capabilities = {} },
  })
  t.mock.agent("evolve", {
    turns = {
      {
        content = {
          created = true,
          slugs = { "pr-summary" },
          parent = "pr-summary",
          summary = "drafted _drafts/pr-summary",
        },
      },
      {
        content = {
          created = false,
          slugs = { "done" },
          parent = "",
          summary = "enough",
        },
      },
    },
  })

  local out = t.run({ task = "draft a harness that summarizes pull requests" })
  t.expect(t.calls.judge):equals(0)
  t.expect(out.draft_created):equals("pr-summary")
  t.expect(out.next_step):contains("lazyhand harness promote pr-summary")
end)
