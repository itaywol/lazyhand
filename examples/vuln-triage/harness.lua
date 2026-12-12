-- Config phase: tighter than the manifest's 15m, so it applies without approval.
harness.config {
  limits = { timeout = "10m" },
}

-- `github.com/owner/repo` and `https://github.com/owner/repo` (optional `.git`).
-- Returns the clone URL and the destination directory name, or nil for a local path.
local function parse_github_repo(repo)
  if type(repo) ~= "string" then return nil end
  local trimmed = repo:match("^%s*(.-)%s*$"):gsub("/+$", "")
  local body = trimmed:match("^https?://github%.com/(.+)$") or trimmed:match("^github%.com/(.+)$")
  if not body then return nil end
  body = body:gsub("%.git$", "")
  local owner, name = body:match("^([%w._%-]+)/([%w._%-]+)$")
  if not owner or not name or name == "." or name == ".." or owner == "." or owner == ".." then
    return nil
  end
  return "https://github.com/" .. owner .. "/" .. name, name
end

-- Shape follows cargo-audit's JSON output (`cargo audit --json`).
-- Returns nil when stdout is not a JSON object.
local function parse_audit(stdout)
  local ok, doc = pcall(json.decode, stdout)
  if not ok or type(doc) ~= "table" then return nil end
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

local function command_detail(result)
  if result.stderr ~= nil and result.stderr ~= "" then return result.stderr end
  if result.stdout ~= nil and result.stdout ~= "" then return result.stdout end
  return string.format("exited %s with no output", tostring(result.exit_code))
end

function harness.main(inputs)
  local repo = inputs.repo
  local url, name = parse_github_repo(repo)
  if url ~= nil and not fs.exists(repo) then
    local clone = shell.run {
      program = "git",
      args = { "clone", "--depth", "1", url, name },
      cwd = "./work",
    }
    if clone.exit_code ~= 0 then
      local detail = command_detail(clone)
      log.error("git clone failed", { url = url, exit_code = clone.exit_code, stderr = detail })
      return { status = "clone_failed", report_path = "", findings = {}, error = detail }
    end
    repo = "./work/" .. name
  end

  local build = shell.run { program = "cargo", args = { "build", "--locked" }, cwd = repo }
  check.record("build", build.exit_code == 0)
  if build.exit_code ~= 0 then
    return { status = "build_failed", report_path = "", findings = {} }
  end

  -- A non-zero exit with JSON stdout means advisories were found. Non-JSON output is a tool failure
  -- (for example cargo-audit is not installed, which exits 101).
  local audit = shell.run { program = "cargo", args = { "audit", "--json" }, cwd = repo }
  local findings = parse_audit(audit.stdout)
  if findings == nil and audit.exit_code ~= 0 then
    local detail = command_detail(audit)
    log.error("cargo audit failed", { exit_code = audit.exit_code, stderr = detail })
    return { status = "audit_failed", report_path = "", findings = {}, error = detail }
  end
  findings = findings or {}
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
