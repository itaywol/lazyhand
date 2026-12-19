local t = require("lazyhand.test")

t.test("returns the agent result", function()
  t.mock.agent("task", { turns = { { content = { result = "done" } } } })
  local out = t.run({ task = "summarize README.md" })
  t.expect(out.result):equals("done")
  t.expect(t.calls.agent):equals(1)
end)
