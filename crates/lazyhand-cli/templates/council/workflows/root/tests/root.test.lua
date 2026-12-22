local t = require("lazyhand.test")

t.test("synthesizes one council verdict", function()
  t.mock.agent("member", { turns = {
    { content = { answer = "Wait for the failing test." } },
    { content = { answer = "Land it if CI is green." } },
    { content = { answer = "The change is isolated." } },
  } })
  t.mock.agent("synthesize", { turns = { { content = {
    verdict = "hold",
    rationale = "The skeptic's missing test outweighs the other views.",
  } } } })
  local out = t.run({ task = "should this change land today?" })
  t.expect(out.verdict):equals("hold")
  t.expect(out.rationale):contains("missing test")
end)
