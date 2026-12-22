local t = require("lazyhand.test")

t.test("returns the task", function()
  local out = t.run({ task = "check git status" })
  t.expect(out.result):equals("check git status")
end)
