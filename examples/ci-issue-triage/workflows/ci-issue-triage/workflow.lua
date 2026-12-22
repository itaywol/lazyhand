local FORBIDDEN_LABELS = {
  ["wontfix"] = true,
  ["help wanted"] = true,
  ["security"] = true,
}

local VALID_CLOSE_REASONS = {
  none = true,
  duplicate = true,
  spam = true,
}

local SECURITY_PATTERNS = {
  "security/advisories",
  "%f[%w]security%f[%W]",
  "%f[%w]vulnerabilit[yi]",
  "%f[%w]cve%-%d+",
  "%f[%w]exploit%f[%W]",
  "%f[%w]exploitable%f[%W]",
  "%f[%w]rce%f[%W]",
  "%f[%w]xss%f[%W]",
  "%f[%w]csrf%f[%W]",
  "%f[%w]ssrf%f[%W]",
  "sql injection",
  "command injection",
  "remote code execution",
  "privilege escalation",
  "auth bypass",
  "authentication bypass",
  "sandbox escape",
  "path traversal",
  "zero%-day",
  "%f[%w]0%-?day%f[%W]",
  "credential leak",
  "secret leak",
}

local function is_null(value)
  return json.is_null(value)
end

local function is_positive_integer(value)
  return type(value) == "number" and value > 0 and value % 1 == 0
end

local function is_security_related(text)
  if type(text) ~= "string" then
    return false
  end
  local lower = text:lower()
  for _, pattern in ipairs(SECURITY_PATTERNS) do
    if lower:find(pattern) then
      return true
    end
  end
  return false
end

function workflow.main(inputs)
  local labels_ok = json.validate(inputs.labels, {
    type = "array",
    items = { type = "string" },
  })
  if not labels_ok then
    if type(inputs.labels) ~= "table" then
      error("labels input must be array")
    end
    error("labels input must contain strings")
  end
  local allowed = {}
  for _, label in ipairs(inputs.labels) do
    allowed[label] = true
  end

  local issues_ok = json.validate(inputs.open_issues, {
    type = "array",
    items = {
      type = "object",
      required = json.array({ "number", "title" }),
      properties = {
        number = { type = "integer", minimum = 1 },
        title = { type = "string" },
      },
    },
  })
  if not issues_ok then
    if type(inputs.open_issues) ~= "table" then
      error("open_issues input must be array")
    end
    error("open_issues entries must have positive integer number and string title")
  end
  local open_issue_numbers = {}
  for _, issue in ipairs(inputs.open_issues) do
    open_issue_numbers[issue.number] = true
  end

  local result = agent.run("triage", {
    inputs = {
      issue_content = inputs.issue_content,
      labels = inputs.labels,
      open_issues = inputs.open_issues,
    },
  })

  if result.stop_reason ~= "finished" then
    error("triage: " .. tostring(result.stop_reason))
  end

  local out = result.artifact
  if type(out) ~= "table" then
    error("triage artifact must be object")
  end

  if type(out.close) ~= "boolean" then
    error("close must be boolean")
  end

  if type(out.close_reason) ~= "string" or not VALID_CLOSE_REASONS[out.close_reason] then
    error("close_reason must be none, duplicate, or spam")
  end

  if type(out.labels) ~= "table" then
    error("labels must be array")
  end

  if type(out.comment) ~= "string" or not out.comment:match("%S") then
    error("comment must be non-empty string")
  end

  local seen = {}
  local validated_labels = {}
  for _, label in ipairs(out.labels) do
    if type(label) ~= "string" then
      error("label must be string")
    end
    if FORBIDDEN_LABELS[label] then
      error("forbidden label: " .. label)
    end
    if not allowed[label] then
      error("label not in supplied set: " .. label)
    end
    if not seen[label] then
      seen[label] = true
      table.insert(validated_labels, label)
    end
  end

  local duplicate_of = json.null

  if out.close_reason == "none" then
    if out.close then
      error("close=true requires close_reason duplicate or spam")
    end
    if not is_null(out.duplicate_of) then
      error("duplicate_of must be null when close_reason is none")
    end
  elseif out.close_reason == "duplicate" then
    if not out.close then
      error("close_reason duplicate requires close=true")
    end
    if not is_positive_integer(out.duplicate_of) or not open_issue_numbers[out.duplicate_of] then
      error("duplicate_of must be one of the provided open issue numbers")
    end
    if not allowed["duplicate"] then
      error("required label not in supplied set: duplicate")
    end
    if not seen["duplicate"] then
      seen["duplicate"] = true
      table.insert(validated_labels, "duplicate")
    end
    duplicate_of = out.duplicate_of
  elseif out.close_reason == "spam" then
    if not out.close then
      error("close_reason spam requires close=true")
    end
    if not is_null(out.duplicate_of) then
      error("duplicate_of must be null when close_reason is spam")
    end
    if not allowed["invalid"] then
      error("required label not in supplied set: invalid")
    end
    if not seen["invalid"] then
      seen["invalid"] = true
      table.insert(validated_labels, "invalid")
    end
  end

  if out.close and (is_security_related(inputs.issue_content) or is_security_related(out.comment)) then
    error("cannot close security-related issue")
  end

  return {
    close = out.close,
    close_reason = out.close_reason,
    duplicate_of = duplicate_of,
    labels = json.array(validated_labels),
    comment = out.comment,
  }
end
