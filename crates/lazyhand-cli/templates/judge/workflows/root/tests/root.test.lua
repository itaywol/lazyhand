local t = require("lazyhand.test")

t.test("returns the structured verdict", function()
  t.mock.agent("judge", { turns = { { content = {
    verdict = "pass",
    score = 0.9,
    rationale = "The candidate includes the required test.",
  } } } })
  local out = t.run({
    candidate = "The patch adds a regression test.",
    criteria = "Accept only changes that include a test.",
  })
  t.expect(out.verdict):equals("pass")
  t.expect(out.score):equals(0.9)
  t.expect(out.rationale):equals("The candidate includes the required test.")
  t.expect(t.calls.agent):equals(1)
end)
