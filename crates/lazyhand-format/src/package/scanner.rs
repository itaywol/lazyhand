#[derive(Debug, Clone)]
pub struct ScannedJudgeCall {
    pub prompt: String,
    pub provider: Option<String>,
    pub input_keys: Option<Vec<String>>,
    pub line: usize,
}

#[derive(Debug, Clone)]
pub struct ScannedAgentCall {
    pub prompt: String,
    pub provider: Option<String>,
    /// `Some` keys to check. Empty when `inputs` was omitted.
    /// `None` when `inputs` (or the options argument) is not a literal table.
    pub input_keys: Option<Vec<String>>,
    pub line: usize,
}

/// Strip single-line `-- ...` Lua comments outside string literals while preserving newlines.
fn strip_lua_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut in_quote: Option<char> = None;

    while let Some(ch) = chars.next() {
        if let Some(q) = in_quote {
            out.push(ch);
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            in_quote = Some(ch);
            out.push(ch);
            continue;
        }
        if ch == '-' && chars.peek() == Some(&'-') {
            if chars.by_ref().any(|c| c == '\n') {
                out.push('\n');
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn line_at_offset(src: &str, offset: usize) -> usize {
    src[..offset].bytes().filter(|&b| b == b'\n').count() + 1
}

fn is_ident_boundary_before(s: &str, pos: usize, allow_dot: bool) -> bool {
    pos == 0
        || !s[..pos]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || (allow_dot && c == '.'))
}

fn extract_table_arg(after: &str) -> Option<&str> {
    let trimmed = after.trim_start();
    let table_start = trimmed
        .strip_prefix('(')
        .map(str::trim_start)
        .unwrap_or(trimmed);
    extract_balanced_braces(table_start)
}

/// Scan literal `require("foo")` and `require 'foo'` calls.
pub fn scan_require_calls(src: &str) -> Vec<(String, usize)> {
    let clean = strip_lua_comments(src);
    let mut results = Vec::new();
    let mut idx = 0;
    while let Some(pos) = clean[idx..].find("require") {
        let abs = idx + pos;
        let after = &clean[abs + "require".len()..];
        let next_ok = after
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace() || c == '(' || c == '"' || c == '\'');
        if is_ident_boundary_before(&clean, abs, true) && next_ok {
            let trimmed = after.trim_start();
            let inner = trimmed.strip_prefix('(').unwrap_or(trimmed).trim_start();
            if let Some(lit) = parse_lua_string_literal(inner) {
                results.push((lit, line_at_offset(&clean, abs)));
            }
        }
        idx = abs + "require".len();
    }
    results
}

/// Scan `judge { prompt = "...", inputs = { ... } }` and `judge({ ... })` calls.
pub fn scan_judge_calls(src: &str) -> Vec<ScannedJudgeCall> {
    let clean = strip_lua_comments(src);
    let mut results = Vec::new();
    let mut idx = 0;
    while let Some(pos) = clean[idx..].find("judge") {
        let abs = idx + pos;
        if is_ident_boundary_before(&clean, abs, true)
            && let Some(body) = extract_table_arg(&clean[abs + "judge".len()..])
            && let Some(prompt) = extract_string_field(body, "prompt")
        {
            let provider = extract_string_field(body, "provider");
            let input_keys = extract_table_field(body, "inputs").map(extract_top_level_table_keys);
            results.push(ScannedJudgeCall {
                prompt,
                provider,
                input_keys,
                line: line_at_offset(&clean, abs),
            });
        }
        idx = abs + "judge".len();
    }
    results
}

/// Scan `agent.run("id", ...)` and `agent.run "id"` when the prompt id is a string literal.
pub fn scan_agent_calls(src: &str) -> Vec<ScannedAgentCall> {
    let clean = strip_lua_comments(src);
    let mut results = Vec::new();
    let mut idx = 0;
    let needle = "agent.run";
    while let Some(pos) = clean[idx..].find(needle) {
        let abs = idx + pos;
        let after = &clean[abs + needle.len()..];
        let next_ok = after
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || c == '(' || c == '"' || c == '\'');
        if is_ident_boundary_before(&clean, abs, true)
            && next_ok
            && let Some((prompt, provider, input_keys)) = parse_agent_run_args(after)
        {
            results.push(ScannedAgentCall {
                prompt,
                provider,
                input_keys,
                line: line_at_offset(&clean, abs),
            });
        }
        idx = abs + needle.len();
    }
    results
}

/// Scan `shell.run { program = "..." }` and `shell.run({ program = "..." })` calls.
pub fn scan_shell_programs(src: &str) -> Vec<(String, usize)> {
    let clean = strip_lua_comments(src);
    let mut results = Vec::new();
    let mut idx = 0;
    while let Some(pos) = clean[idx..].find("shell.run") {
        let abs = idx + pos;
        if let Some(body) = extract_table_arg(&clean[abs + "shell.run".len()..])
            && let Some(prog) = extract_string_field(body, "program")
        {
            results.push((prog, line_at_offset(&clean, abs)));
        }
        idx = abs + "shell.run".len();
    }
    results
}

fn parse_agent_run_args(after: &str) -> Option<(String, Option<String>, Option<Vec<String>>)> {
    let trimmed = after.trim_start();
    let (inner, paren) = if let Some(rest) = trimmed.strip_prefix('(') {
        (rest.trim_start(), true)
    } else if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        (trimmed, false)
    } else {
        return None;
    };
    let (prompt, end) = take_lua_string(inner)?;
    let rest = inner[end..].trim_start();
    if !paren || rest.is_empty() || rest.starts_with(')') {
        return Some((prompt, None, Some(Vec::new())));
    }
    let after_comma = rest.strip_prefix(',').map(str::trim_start).unwrap_or(rest);
    if after_comma.starts_with('{') {
        let Some(body) = extract_balanced_braces(after_comma) else {
            return Some((prompt, None, None));
        };
        let provider = extract_string_field(body, "provider");
        return Some((prompt, provider, input_keys_from_opts(body)));
    }
    if after_comma.starts_with(')') {
        return Some((prompt, None, Some(Vec::new())));
    }
    Some((prompt, None, None))
}

fn input_keys_from_opts(body: &str) -> Option<Vec<String>> {
    match find_top_level_field_rhs(body, "inputs") {
        None => Some(Vec::new()),
        Some(rhs) => extract_balanced_braces(rhs.trim_start()).map(extract_top_level_table_keys),
    }
}

fn take_lua_string(s: &str) -> Option<(String, usize)> {
    let mut chars = s.char_indices();
    let (_, quote) = chars.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut out = String::new();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            if let Some((_, escaped)) = chars.next() {
                out.push(escaped);
            }
        } else if c == quote {
            return Some((out, i + c.len_utf8()));
        } else {
            out.push(c);
        }
    }
    None
}

fn parse_lua_string_literal(s: &str) -> Option<String> {
    let quote = s.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut out = String::new();
    let mut chars = s[1..].chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(escaped) = chars.next() {
                out.push(escaped);
            }
        } else if c == quote {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

fn extract_balanced_braces(s: &str) -> Option<&str> {
    if !s.starts_with('{') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in s.char_indices() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => in_quote = Some(ch),
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&s[1..i]);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_top_level_field_rhs<'a>(table_body: &'a str, field: &str) -> Option<&'a str> {
    let mut depth = 0usize;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in table_body.char_indices() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                in_quote = Some(ch);
                continue;
            }
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0
            && table_body[i..].starts_with(field)
            && is_ident_boundary_before(table_body, i, false)
        {
            let trimmed = table_body[i + field.len()..].trim_start();
            if let Some(rhs) = trimmed.strip_prefix('=')
                && !rhs.starts_with('=')
            {
                return Some(rhs.trim_start());
            }
        }
    }
    None
}

fn extract_string_field(table_body: &str, field: &str) -> Option<String> {
    find_top_level_field_rhs(table_body, field).and_then(parse_lua_string_literal)
}

fn extract_table_field<'a>(table_body: &'a str, field: &str) -> Option<&'a str> {
    find_top_level_field_rhs(table_body, field).and_then(extract_balanced_braces)
}

fn extract_top_level_table_keys(table_body: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut depth = 0usize;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    let mut token_start: Option<usize> = None;

    for (i, ch) in table_body.char_indices() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                token_start = None;
                in_quote = Some(ch);
            }
            '{' | '(' | '[' => {
                token_start = None;
                depth += 1;
            }
            '}' | ')' | ']' => {
                token_start = None;
                depth = depth.saturating_sub(1);
            }
            '=' if depth == 0 => {
                if let Some(start) = token_start.take() {
                    let cand = table_body[start..i].trim();
                    if !cand.is_empty() && cand.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        keys.push(cand.to_string());
                    }
                }
            }
            ',' | ';' if depth == 0 => token_start = None,
            c if depth == 0 && (c.is_alphanumeric() || c == '_') => {
                token_start.get_or_insert(i);
            }
            c if depth == 0 && c.is_whitespace() => {}
            _ => token_start = None,
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_provider_literals_for_agent_and_judge_calls() {
        let src = r#"
function workflow.main()
  agent.run("dev", { provider = "openai", inputs = { note = 'provider = "fake"' } })
  agent.run('bare')
  agent.run("dyn", { provider = selected })
  judge { prompt = "review", provider = 'judge_only', inputs = { text = "provider = 'no'" } }
  judge({ prompt = "plain", inputs = { x = 1 } })
end
"#;
        let agents = scan_agent_calls(src);
        assert_eq!(agents.len(), 3);
        assert_eq!(agents[0].prompt, "dev");
        assert_eq!(agents[0].provider.as_deref(), Some("openai"));
        assert_eq!(agents[0].input_keys, Some(vec!["note".into()]));
        assert_eq!(agents[1].prompt, "bare");
        assert_eq!(agents[1].provider, None);
        assert_eq!(agents[2].prompt, "dyn");
        assert_eq!(agents[2].provider, None);

        let judges = scan_judge_calls(src);
        assert_eq!(judges.len(), 2);
        assert_eq!(judges[0].prompt, "review");
        assert_eq!(judges[0].provider.as_deref(), Some("judge_only"));
        assert_eq!(judges[0].input_keys, Some(vec!["text".into()]));
        assert_eq!(judges[1].prompt, "plain");
        assert_eq!(judges[1].provider, None);
    }
}
