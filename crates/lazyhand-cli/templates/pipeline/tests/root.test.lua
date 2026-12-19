local t = require("lazyhand.test")

t.test("retries invalid extracts and writes the accepted record", function()
  t.mock.agent("extract", { turns = {
    { content = { title = "Notes" } },
    { content = { title = "Notes", items = { "Analytical Engine" } } },
  } })
  local out = t.run({ text = "Ada Lovelace wrote notes on the Analytical Engine." })
  t.expect(out.title):equals("Notes")
  t.expect(out.items[1]):equals("Analytical Engine")
  t.expect(out.path):equals("work/out.json")
  t.expect(t.fs.exists("work/out.json")):is_true()
end)
