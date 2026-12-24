-- Built-in Lua test helper module (`require("lazyhand.test")`)
local M = {}

local registered_tests = {}

M.calls = {
  judge = 0,
  shell = 0,
  http = 0,
  approvals = 0,
  input = 0,
  fs_read = 0,
  fs_write = 0,
  mcp = 0,
  agent = 0,
  workflow = 0,
}

M.trace = {}
M.checks = {}
M.history = {}

M.mock = {}

function M.mock.shell(matcher, result)
  __lh_test_mock_shell(matcher, result)
end

function M.mock.http(matcher, result)
  __lh_test_mock_http(matcher, result)
end

function M.mock.judge(prompt_name, answers)
  __lh_test_mock_judge(prompt_name, answers)
end

function M.mock.approvals(rules)
  __lh_test_mock_approvals(rules)
end

function M.mock.input(answers)
  __lh_test_mock_input(answers)
end

function M.mock.plan(answers)
  __lh_test_mock_plan(answers)
end

function M.mock.workflow(matcher, result)
  __lh_test_mock_workflow(matcher, result or {})
end

function M.mock.agent(prompt_name, script)
  __lh_test_mock_agent(prompt_name, script or {})
end

function M.mock.introspect(script)
  __lh_test_mock_introspect(script or {})
end

function M.mock.drafts(script)
  __lh_test_mock_drafts(script or {})
end

function M.mock.mcp(script)
  __lh_test_mock_mcp(script or {})
end

function M.mock.allow_real(cap, enabled)
  if enabled == nil then enabled = true end
  __lh_test_mock_allow_real(cap, enabled)
end

function M.fixture(rel_path)
  return __lh_test_fixture(rel_path)
end

M.fs = {}
function M.fs.read(path)
  return __lh_test_fs_read(path)
end

function M.fs.exists(path)
  return __lh_test_fs_exists(path)
end

function M.run(inputs)
  local res = __lh_test_run(inputs or {})
  M.calls = res.calls
  M.trace = res.trace
  M.checks = res.checks or {}
  M.history = res.history or {}
  if res.failed then
    error(res.error or "workflow failed", 0)
  end
  return res.outputs
end

function M.spans(name)
  local out = {}
  for _, span in ipairs(M.trace) do
    if span.name == name then
      out[#out + 1] = span
    end
  end
  return out
end

local function deep_equal(a, b)
  if a == b then return true end
  if type(a) ~= "table" or type(b) ~= "table" then return false end
  for k, v in pairs(a) do
    if not deep_equal(v, b[k]) then return false end
  end
  for k, _ in pairs(b) do
    if a[k] == nil then return false end
  end
  return true
end

function M.expect(actual)
  local exp = {}

  function exp:equals(expected)
    if not deep_equal(actual, expected) then
      error(string.format("expected %s to equal %s", tostring(actual), tostring(expected)), 2)
    end
    return self
  end

  function exp:not_equals(expected)
    if deep_equal(actual, expected) then
      error(string.format("expected %s not to equal %s", tostring(actual), tostring(expected)), 2)
    end
    return self
  end

  function exp:contains(substr)
    if type(actual) ~= "string" then
      error(string.format("expected string containing %q, got %s", tostring(substr), type(actual)), 2)
    end
    if not string.find(actual, substr, 1, true) then
      error(string.format("expected %q to contain %q", actual, substr), 2)
    end
    return self
  end

  function exp:is_true()
    if actual ~= true then
      error(string.format("expected true, got %s", tostring(actual)), 2)
    end
    return self
  end

  function exp:is_false()
    if actual ~= false then
      error(string.format("expected false, got %s", tostring(actual)), 2)
    end
    return self
  end

  function exp:is_nil()
    if actual ~= nil then
      error(string.format("expected nil, got %s", tostring(actual)), 2)
    end
    return self
  end

  function exp:not_nil()
    if actual == nil then
      error("expected non-nil value, got nil", 2)
    end
    return self
  end

  function exp:fails_with(substr)
    if type(actual) ~= "function" then
      error("fails_with expects a function", 2)
    end
    local ok, err = pcall(actual)
    if ok then
      error("expected call to fail, but it succeeded", 2)
    end
    if substr ~= nil and not string.find(tostring(err), substr, 1, true) then
      error(string.format("expected error containing %q, got %q", substr, tostring(err)), 2)
    end
    return err
  end

  return exp
end

function M.test(name, fn)
  registered_tests[#registered_tests + 1] = { name = name, fn = fn }
end

function M._get_tests()
  return registered_tests
end

function M._reset_tests()
  registered_tests = {}
end

return M
