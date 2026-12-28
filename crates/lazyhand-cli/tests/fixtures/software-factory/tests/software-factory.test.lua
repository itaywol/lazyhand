local t = require("lazyhand.test")

t.test("repairs after one reviewer rejection and succeeds without publishing", function()
  t.mock.agent("developer", {
    turns = {
      { content = { summary = "first draft", path = "src/app.txt" } },
      { content = { summary = "repaired draft", path = "src/app.txt" } },
    },
  })
  t.mock.agent("reviewer", {
    turns = {
      { content = { approved = false, issues = { "missing banner" }, summary = "needs banner" } },
      { content = { approved = true, issues = json.array(), summary = "approved" } },
    },
  })

  local out = t.run({ task = "add banner", publish = false, max_retries = 2 })
  t.expect(out.status):equals("ok")
  t.expect(out.attempts):equals(2)
  t.expect(out.published):equals(false)
end)

t.test("stops after bounded QA retries when reviewer keeps rejecting", function()
  t.mock.agent("developer", {
    turns = {
      { content = { summary = "attempt 1", path = "src/app.txt" } },
      { content = { summary = "attempt 2", path = "src/app.txt" } },
    },
  })
  t.mock.agent("reviewer", {
    turns = {
      { content = { approved = false, issues = { "still broken" }, summary = "reject 1" } },
      { content = { approved = false, issues = { "still broken" }, summary = "reject 2" } },
    },
  })

  local out = t.run({ task = "fix bug", publish = false, max_retries = 2 })
  t.expect(out.status):equals("qa_exhausted")
  t.expect(out.attempts):equals(2)
  t.expect(out.published):equals(false)
end)

t.test("does not publish when confirmation is denied", function()
  t.mock.agent("developer", {
    turns = {
      { content = { summary = "clean change", path = "src/app.txt" } },
    },
  })
  t.mock.agent("reviewer", {
    turns = {
      { content = { approved = true, issues = json.array(), summary = "approved" } },
    },
  })
  t.mock.input({ false })

  local out = t.run({ task = "ship feature", publish = true, max_retries = 2 })
  t.expect(out.status):equals("ok")
  t.expect(out.published):equals(false)
end)

t.test("a failed project test blocks publishing even after model approval", function()
  t.mock.agent("developer", { turns = { { content = { summary = "edited", path = "src/app.txt" } } } })
  t.mock.agent("reviewer", { turns = { { content = { approved = true, issues = json.array(), summary = "ok" } } } })
  t.mock.shell({ program = "test", args = { "-s", "src/app.txt" } }, { exit_code = 1 })
  t.mock.input({ true })
  local out = t.run({ task = "ship", verify_file = true, publish = true })
  t.expect(out.status):equals("blocked")
  t.expect(out.published):equals(false)
  t.expect(t.calls.shell):equals(1)
  t.expect(t.calls.input):equals(0)
end)
