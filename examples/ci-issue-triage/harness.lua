function harness.main(inputs)
  -- Build allowed set from supplied labels
  local allowed = {}
  for _, label in ipairs(inputs.labels) do
    allowed[label] = true
  end

  -- Run triage prompt via agent.run
  local result = agent.run("triage", { inputs = { issue_content = inputs.issue_content, labels = inputs.labels } })

  if result.stop_reason ~= "finished" then
    error("triage: " .. tostring(result.stop_reason))
  end

  local out = result.artifact

  -- Validate close is boolean
  if type(out.close) ~= "boolean" then
    error("close must be boolean")
  end

  -- Validate labels is array and subset of supplied
  if type(out.labels) ~= "table" then
    error("labels must be array")
  end

  local seen = {}
  local validated_labels = {}
  for _, label in ipairs(out.labels) do
    if not allowed[label] then
      error("label not in supplied set: " .. tostring(label))
    end
    if not seen[label] then
      seen[label] = true
      table.insert(validated_labels, label)
    end
  end

  -- Validate comment is non-empty string
  if type(out.comment) ~= "string" or not out.comment:match("%S") then
    error("comment must be non-empty string")
  end

  -- Enforce forbidden labels (wontfix, help wanted)
  for _, label in ipairs(validated_labels) do
    if label == "wontfix" or label == "help wanted" then
      error("forbidden label: " .. label)
    end
  end

  -- Enforce security redirect: if security label present, comment must mention advisories URL
  local has_security = false
  for _, label in ipairs(validated_labels) do
    if label == "security" then
      has_security = true
      break
    end
  end

  if has_security then
    if not out.comment:match("advisories") then
      error("security label requires comment to redirect to advisories")
    end
  end

  return {
    close = out.close,
    labels = validated_labels,
    comment = out.comment
  }
end