local t = require("lazyhand.test")

t.test("maps each file and synthesizes one summary", function()
  t.mock.agent("summarize", { turns = {
    { content = { summary = "parser" } },
    { content = { summary = "test" } },
  } })
  t.mock.agent("synthesize", { turns = { { content = { summary = "parser, then test" } } } })
  local out = t.run({ dir = "data" })
  t.expect(out.count):equals(2)
  t.expect(out.summary):equals("parser, then test")
end)
