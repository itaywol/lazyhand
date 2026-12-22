local t = require("lazyhand.test")

t.test("skips the model when the snapshot is unchanged", function()
  local out = t.run({})
  t.expect(out.changed):is_false()
  t.expect(out.summary):equals("unchanged")
  t.expect(t.calls.agent):equals(0)
end)
