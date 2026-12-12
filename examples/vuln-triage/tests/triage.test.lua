local t = require("lazyhand.test")

local function mock_toolchain(audit_stdout)
  t.mock.shell({ program = "cargo", args = { "build", "--locked" } }, { exit_code = 0, stdout = "", stderr = "" })
  t.mock.shell({ program = "cargo", args = { "audit", "--json" } }, { exit_code = 1, stdout = audit_stdout, stderr = "" })
end

t.test("one finding is judged and the report lands in ./work", function()
  mock_toolchain(t.fixture("audit-one-finding.json"))
  t.mock.judge("triage-finding", {
    needs_attention = { value = true, probability = 0.93 },
    severity = { value = "high" },
  })
  local out = t.run { repo = "fixtures/sample-repo", report_path = "./work/report.md" }
  t.expect(out.status):equals("ok")
  t.expect(t.calls.judge):equals(1)
  t.expect(t.fs.read("./work/report.md")):contains("high")
end)

t.test("a denied write outside ./work falls back to ./work", function()
  mock_toolchain(t.fixture("audit-one-finding.json"))
  t.mock.judge("triage-finding", { needs_attention = { value = false }, severity = { value = "low" } })
  t.mock.approvals { ["fs.write"] = "denied" }
  local out = t.run { repo = "fixtures/sample-repo", report_path = "/elsewhere/report.md" }
  t.expect(out.report_path):equals("./work/report.md")
end)

t.test("each non-approved outcome is handled", function()
  for _, outcome in ipairs { "denied", "timeout", "unavailable" } do
    mock_toolchain(t.fixture("audit-one-finding.json"))
    t.mock.judge("triage-finding", { needs_attention = { value = false }, severity = { value = "low" } })
    t.mock.approvals { ["fs.write"] = outcome }
    local out = t.run { repo = "fixtures/sample-repo", report_path = "/elsewhere/report.md" }
    t.expect(out.report_path):equals("./work/report.md")
  end
end)

t.test("a failed build stops before any judgment", function()
  t.mock.shell({ program = "cargo", args = { "build", "--locked" } }, { exit_code = 101, stdout = "", stderr = "error" })
  local out = t.run { repo = "fixtures/sample-repo" }
  t.expect(out.status):equals("build_failed")
  t.expect(t.calls.judge):equals(0)
end)

t.test("non-json cargo audit output is a failure, not zero findings", function()
  t.mock.shell({ program = "cargo", args = { "build", "--locked" } }, { exit_code = 0, stdout = "", stderr = "" })
  t.mock.shell({ program = "cargo", args = { "audit", "--json" } }, {
    exit_code = 101,
    stdout = "error: no such command",
    stderr = "cargo-audit is not installed",
  })
  local out = t.run { repo = "fixtures/sample-repo" }
  t.expect(out.status):equals("audit_failed")
  t.expect(out.error):contains("cargo-audit is not installed")
  t.expect(t.calls.judge):equals(0)
end)

t.test("a github slug is cloned into ./work before the build", function()
  t.mock.shell({
    program = "git",
    args = { "clone", "--depth", "1", "https://github.com/acme/widgets", "widgets" },
  }, { exit_code = 0, stdout = "", stderr = "" })
  mock_toolchain(t.fixture("audit-one-finding.json"))
  t.mock.judge("triage-finding", {
    needs_attention = { value = true, probability = 0.5 },
    severity = { value = "medium" },
  })
  local out = t.run { repo = "github.com/acme/widgets.git", report_path = "./work/report.md" }
  t.expect(out.status):equals("ok")
  t.expect(t.calls.judge):equals(1)
  t.expect(t.calls.shell):equals(3)
end)
