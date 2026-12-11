#[derive(Debug, Clone)]
pub struct ScannedJudgeCall {
    pub prompt: String,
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
            for c in chars.by_ref() {
                if c == '\n' {
                    out.push('\n');
                    break;
                }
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

/// Scan literal `require("foo")` and `require 'foo'` calls.
pub fn scan_require_calls(src: &str) -> Vec<(String, usize)> {
    let clean = strip_lua_comments(src);
    let mut results = Vec::new();
    let mut idx = 0;
    while let Some(pos) = clean[idx..].find("require") {
        let abs = idx + pos;
        let prev_ok = abs == 0
            || !clean[..abs]
                .chars()
                .next_back()
                .map(|c| c.is_alphanumeric() || c == '_' || c == '.')
                .unwrap_or(false);
        let after = &clean[abs + "require".len()..];
        let next_ok = after
            .chars()
            .next()
            .map(|c| c.is_whitespace() || c == '(' || c == '"' || c == '\'')
            .unwrap_or(false);
        if prev_ok && next_ok {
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
        let prev_ok = abs == 0
            || !clean[..abs]
                .chars()
                .next_back()
                .map(|c| c.is_alphanumeric() || c == '_' || c == '.')
                .unwrap_or(false);
        let after = &clean[abs + "judge".len()..];
        let trimmed = after.trim_start();
        let table_start = if let Some(rest) = trimmed.strip_prefix('(') {
            let r2 = rest.trim_start();
            r2.starts_with('{').then_some(r2)
        } else if trimmed.starts_with('{') {
            Some(trimmed)
        } else {
            None
        };

        if prev_ok
            && let Some(tbl_slice) = table_start
            && let Some(body) = extract_balanced_braces(tbl_slice)
            && let Some(prompt) = extract_string_field(body, "prompt")
        {
            let input_keys = extract_table_field(body, "inputs").map(extract_top_level_table_keys);
            results.push(ScannedJudgeCall {
                prompt,
                input_keys,
                line: line_at_offset(&clean, abs),
            });
        }
        idx = abs + "judge".len();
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
        let after = &clean[abs + "shell.run".len()..];
        let trimmed = after.trim_start();
        let table_start = if let Some(rest) = trimmed.strip_prefix('(') {
            let r2 = rest.trim_start();
            r2.starts_with('{').then_some(r2)
        } else if trimmed.starts_with('{') {
            Some(trimmed)
        } else {
            None
        };
        if let Some(tbl_slice) = table_start
            && let Some(body) = extract_balanced_braces(tbl_slice)
            && let Some(prog) = extract_string_field(body, "program")
        {
            results.push((prog, line_at_offset(&clean, abs)));
        }
        idx = abs + "shell.run".len();
    }
    results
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
    let bytes = table_body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && table_body[i..].starts_with(field) {
            let prev_ok = i == 0
                || !table_body[..i]
                    .chars()
                    .next_back()
                    .map(|c| c.is_alphanumeric() || c == '_')
                    .unwrap_or(false);
            let after = &table_body[i + field.len()..];
            let trimmed = after.trim_start();
            if prev_ok && trimmed.starts_with('=') && !trimmed.starts_with("==") {
                return Some(trimmed[1..].trim_start());
            }
        }
        let ch = table_body[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    None
}

fn extract_string_field(table_body: &str, field: &str) -> Option<String> {
    find_top_level_field_rhs(table_body, field).and_then(parse_lua_string_literal)
}

fn extract_table_field<'a>(table_body: &'a str, field: &str) -> Option<&'a str> {
    find_top_level_field_rhs(table_body, field)
        .filter(|rhs| rhs.starts_with('{'))
        .and_then(extract_balanced_braces)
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
            ',' | ';' if depth == 0 => {
                token_start = None;
            }
            c if depth == 0 && (c.is_alphanumeric() || c == '_') => {
                if token_start.is_none() {
                    token_start = Some(i);
                }
            }
            c if depth == 0 && c.is_whitespace() => {}
            _ => {
                token_start = None;
            }
        }
    }
    keys
}
