local t = require("lazyhand.test")

t.test("retries after a failed critique", function()
  t.mock.agent("draft", { turns = {
    { content = { result = "too vague" } },
    { content = { result = "Retry twice, then stop." } },
  } })
  t.mock.agent("critique", { turns = {
    { content = { pass = false, critique = "Name the retry limit." } },
    { content = { pass = true, critique = "Meets the rubric." } },
  } })
  local out = t.run({ task = "explain the retry policy" })
  t.expect(out.passed):is_true()
  t.expect(out.attempts):equals(2)
  t.expect(out.result):equals("Retry twice, then stop.")
end)
