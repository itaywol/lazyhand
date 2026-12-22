local SCHEMA = {
  type = "object",
  additionalProperties = false,
  required = json.array({ "title", "items" }),
  properties = {
    title = { type = "string" },
    items = { type = "array", items = { type = "string" } },
  },
}

function workflow.main(inputs)
  local artifact = nil
  for _ = 1, 2 do
    --- Extract fields
    --- Ask the model for a structured record.
    local result = step("extract_fields", function()
      return agent.run("extract", {
        inputs = { text = inputs.text },
        allow = {},
      })
    end)
    if result.stop_reason == "finished" and type(result.artifact) == "table" then
      --- Validate extract
      --- Accept the record only when it matches the schema.
      local ok = step("validate_extract", function()
        return json.validate(result.artifact, SCHEMA)
      end)
      if ok then
        artifact = result.artifact
        break
      end
    end
  end
  if not artifact then
    error("extract did not produce a valid record")
  end

  --- Write output
  --- Persist the accepted record.
  step("write_output", function()
    fs.write("work/out.json", json.encode(artifact))
  end)
  return { title = artifact.title, items = artifact.items, path = "work/out.json" }
end
