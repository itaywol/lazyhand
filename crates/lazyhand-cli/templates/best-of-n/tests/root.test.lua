local t = require("lazyhand.test")

t.test("picks the winning candidate", function()
  t.mock.agent("candidate", { turns = {
    { content = { result = "Ship small." } },
    { content = { result = "Land one tested change." } },
  } })
  t.mock.agent("pick", { turns = { { content = {
    winner = "concrete",
    rationale = "The concrete line names the change.",
  } } } })
  local out = t.run({ task = "write a one-line project motto" })
  t.expect(out.winner):equals("concrete")
  t.expect(out.result):equals("Land one tested change.")
  t.expect(out.rationale):equals("The concrete line names the change.")
end)
