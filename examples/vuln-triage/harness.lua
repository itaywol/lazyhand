-- Config phase: tighter than the manifest's 15m, so it applies without approval.
harness.config {
  limits = { timeout = "10m" },
}

-- Shape follows cargo-audit's JSON output (`cargo audit --json`).
local function parse_audit(stdout)
  local ok, doc = pcall(json.decode, stdout)
  if not ok or type(doc) ~= "table" then return {} end
  local list = doc.vulnerabilities and doc.vulnerabilities.list or {}
  local findings = {}
  for _, v in ipairs(list) do
    findings[#findings + 1] = {
      id = v.advisory.id,
      package = v.package.name,
      version = v.package.version,
      title = v.advisory.title,
      description = v.advisory.description,
    }
  end
  return findings
end

function harness.main(inputs)
  local repo = inputs.repo

  local build = shell.run { program = "cargo", args = { "build", "--locked" }, cwd = repo }
  check.record("build", build.exit_code == 0)
  if build.exit_code ~= 0 then
    return { status = "build_failed", report_path = "", findings = {} }
  end

  -- cargo audit exits non-zero when it finds vulnerabilities, so look at stdout, not the exit code.
  local audit = shell.run { program = "cargo", args = { "audit", "--json" }, cwd = repo }
  local findings = parse_audit(audit.stdout)
  log.info("audit finished", { findings = #findings })

  local triaged = {}
  for _, f in ipairs(findings) do
    local v = judge {
      prompt = "triage-finding",
      inputs = {
        id = f.id, package = f.package, version = f.version,
        title = f.title, description = f.description,
      },
    }
    triaged[#triaged + 1] = {
      id = f.id,
      package = f.package,
      needs_attention = v.needs_attention.value,   -- boolean
      probability = v.needs_attention.probability, -- number with Jev, nil with chat models
      severity = v.severity.value,                 -- "low" | "medium" | "high"
    }
  end

  local lines = { "# Vulnerability triage", "" }
  for _, t in ipairs(triaged) do
    lines[#lines + 1] = string.format("- %s (%s): severity %s, needs attention: %s",
      t.id, t.package, t.severity, tostring(t.needs_attention))
  end
  local report = table.concat(lines, "\n") .. "\n"

  -- Inside ./work a grant covers the write, so this returns "approved" immediately.
  -- Anywhere else the approval rule asks the terminal.
  local target = inputs.report_path
  local r = permissions.request { action = "fs.write", path = target, reason = "Write the triage report" }
  if r.status ~= "approved" then
    log.warn("report location not approved; using ./work", { status = r.status })
    target = "./work/report.md"
  end
  fs.write(target, report)

  return { status = "ok", report_path = target, findings = triaged }
end
