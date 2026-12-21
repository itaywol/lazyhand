#![cfg_attr(not(any(feature = "setup", feature = "init")), allow(dead_code))]

use anyhow::{Result, bail};
use serde_json::Value;

#[derive(Debug)]
pub(crate) struct Edit {
    pub(crate) changed: bool,
    pub(crate) created: Vec<Vec<String>>,
}

#[derive(Debug)]
pub(crate) struct Document {
    leading: String,
    root: Node,
    trailing: String,
}

#[derive(Debug)]
enum Node {
    Object {
        entries: Vec<Member>,
        trailer: String,
    },
    Array {
        items: Vec<Element>,
        trailer: String,
    },
    Raw(String),
}

#[derive(Debug)]
struct Member {
    before: String,
    raw_key: String,
    key: String,
    mid: String,
    value: Node,
    after: String,
    comma: bool,
}

#[derive(Debug)]
struct Element {
    before: String,
    value: Node,
    after: String,
    comma: bool,
}

struct Parser<'a> {
    src: &'a str,
    i: usize,
}

impl Document {
    pub(crate) fn parse(src: &str) -> Result<Self> {
        let mut parser = Parser { src, i: 0 };
        if src.starts_with('\u{feff}') {
            parser.i += '\u{feff}'.len_utf8();
        }
        let leading = parser.skip_trivia();
        if parser.eof() {
            bail!("settings file is empty");
        }
        let root = parser.parse_value()?;
        let trailing = parser.skip_trivia();
        if !parser.eof() {
            bail!("unexpected trailing data at byte {}", parser.i);
        }
        Ok(Self {
            leading,
            root,
            trailing,
        })
    }

    pub(crate) fn render(&self) -> String {
        let mut out = String::new();
        out.push_str(&self.leading);
        out.push_str(&self.root.render());
        out.push_str(&self.trailing);
        out
    }

    pub(crate) fn root_indent(&self) -> String {
        match &self.root {
            Node::Object { entries, trailer } => {
                if let Some(indent) = entries.iter().find_map(|entry| indent_of(&entry.before)) {
                    return indent;
                }
                if trailer.contains('\n') || entries.is_empty() {
                    "  ".to_string()
                } else {
                    String::new()
                }
            }
            _ => "  ".to_string(),
        }
    }

    pub(crate) fn upsert(&mut self, path: &[String], value: &Value) -> Result<Edit> {
        let indent = self.root_indent();
        self.root.upsert(path, value, &indent)
    }

    pub(crate) fn ensure_array_item(&mut self, path: &[String], item: &str) -> Result<Edit> {
        if self.root.get(path).is_none() {
            return self.upsert(path, &Value::Array(vec![Value::String(item.to_string())]));
        }
        let indent = match self.root.indent_at(path) {
            Some(indent) => indent,
            None => self.root_indent(),
        };
        self.root.ensure_array_item(path, item, &indent)
    }

    #[cfg(feature = "setup")]
    pub(crate) fn remove_path(&mut self, path: &[String]) -> bool {
        self.root.remove_path(path)
    }

    #[cfg(feature = "setup")]
    pub(crate) fn remove_array_item(&mut self, path: &[String], item: &str) -> Result<bool> {
        self.root.remove_array_item(path, item)
    }

    #[cfg(feature = "setup")]
    pub(crate) fn is_empty_container(&self, path: &[String]) -> bool {
        match self.root.get(path) {
            Some(Node::Object { entries, .. }) => entries.is_empty(),
            Some(Node::Array { items, .. }) => items.is_empty(),
            _ => false,
        }
    }
}

impl Node {
    fn render(&self) -> String {
        match self {
            Node::Raw(raw) => raw.clone(),
            Node::Object { entries, trailer } => {
                let mut out = String::from("{");
                for entry in entries {
                    out.push_str(&entry.before);
                    out.push_str(&entry.raw_key);
                    out.push_str(&entry.mid);
                    out.push_str(&entry.value.render());
                    out.push_str(&entry.after);
                    if entry.comma {
                        out.push(',');
                    }
                }
                out.push_str(trailer);
                out.push('}');
                out
            }
            Node::Array { items, trailer } => {
                let mut out = String::from("[");
                for item in items {
                    out.push_str(&item.before);
                    out.push_str(&item.value.render());
                    out.push_str(&item.after);
                    if item.comma {
                        out.push(',');
                    }
                }
                out.push_str(trailer);
                out.push(']');
                out
            }
        }
    }

    fn object_index(&self, key: &str) -> Result<Option<usize>> {
        let Node::Object { entries, .. } = self else {
            bail!("settings value is not an object");
        };
        Ok(entries.iter().position(|entry| entry.key == key))
    }

    fn upsert(&mut self, path: &[String], value: &Value, key_indent: &str) -> Result<Edit> {
        if path.is_empty() {
            bail!("empty settings path");
        }
        let key = path[0].clone();
        let index = self.object_index(&key)?;
        if path.len() == 1 {
            if let Some(index) = index {
                let Node::Object { entries, .. } = self else {
                    bail!("settings value is not an object");
                };
                if json_eq(&entries[index].value, value)? {
                    return Ok(Edit {
                        changed: false,
                        created: Vec::new(),
                    });
                }
                entries[index].value = node_from_value(value, key_indent)?;
                return Ok(Edit {
                    changed: true,
                    created: Vec::new(),
                });
            }
            let rendered = node_from_value(value, key_indent)?;
            insert_member(self, &key, rendered, key_indent);
            return Ok(Edit {
                changed: true,
                created: vec![path.to_vec()],
            });
        }

        let child_indent = format!("{key_indent}  ");
        if let Some(index) = index {
            let Node::Object { entries, .. } = self else {
                bail!("settings value is not an object");
            };
            if !matches!(entries[index].value, Node::Object { .. }) {
                bail!("settings key `{key}` is not an object");
            }
            let mut edit = entries[index]
                .value
                .upsert(&path[1..], value, &child_indent)?;
            for created in &mut edit.created {
                created.insert(0, key.clone());
            }
            return Ok(edit);
        }

        let mut child = Node::Object {
            entries: Vec::new(),
            trailer: format!("\n{key_indent}"),
        };
        let nested = child.upsert(&path[1..], value, &child_indent)?;
        insert_member(self, &key, child, key_indent);
        let mut created = vec![vec![key.clone()]];
        for mut created_path in nested.created {
            created_path.insert(0, key.clone());
            created.push(created_path);
        }
        Ok(Edit {
            changed: true,
            created,
        })
    }

    fn ensure_array_item(&mut self, path: &[String], item: &str, key_indent: &str) -> Result<Edit> {
        let Some(node) = self.get_mut(path) else {
            bail!("missing array {}", path.join("."))
        };
        let Node::Array { items, .. } = node else {
            bail!("settings key `{}` is not an array", path.join("."));
        };
        if items
            .iter()
            .any(|element| is_json_string(&element.value, item))
        {
            return Ok(Edit {
                changed: false,
                created: Vec::new(),
            });
        }
        if let Some(last) = items.last_mut() {
            last.comma = true;
        }
        let item_indent = format!("{key_indent}  ");
        items.push(Element {
            before: format!("\n{item_indent}"),
            value: Node::Raw(serde_json::to_string(item)?),
            after: String::new(),
            comma: false,
        });
        Ok(Edit {
            changed: true,
            created: Vec::new(),
        })
    }

    #[cfg(feature = "setup")]
    fn remove_path(&mut self, path: &[String]) -> bool {
        if path.is_empty() {
            return false;
        }
        let Node::Object { entries, .. } = self else {
            return false;
        };
        if path.len() == 1 {
            let before = entries.len();
            entries.retain(|entry| entry.key != path[0]);
            return entries.len() != before;
        }
        let Some(member) = entries.iter_mut().find(|entry| entry.key == path[0]) else {
            return false;
        };
        member.value.remove_path(&path[1..])
    }

    #[cfg(feature = "setup")]
    fn remove_array_item(&mut self, path: &[String], item: &str) -> Result<bool> {
        let Some(node) = self.get_mut(path) else {
            return Ok(false);
        };
        let Node::Array { items, .. } = node else {
            bail!("settings key `{}` is not an array", path.join("."));
        };
        let before = items.len();
        items.retain(|element| !is_json_string(&element.value, item));
        Ok(items.len() != before)
    }

    fn get(&self, path: &[String]) -> Option<&Node> {
        let mut cur = self;
        for key in path {
            let Node::Object { entries, .. } = cur else {
                return None;
            };
            cur = &entries.iter().find(|entry| &entry.key == key)?.value;
        }
        Some(cur)
    }

    fn get_mut(&mut self, path: &[String]) -> Option<&mut Node> {
        let mut cur = self;
        for key in path {
            let Node::Object { entries, .. } = cur else {
                return None;
            };
            cur = &mut entries.iter_mut().find(|entry| &entry.key == key)?.value;
        }
        Some(cur)
    }

    fn indent_at(&self, path: &[String]) -> Option<String> {
        if path.is_empty() {
            return None;
        }
        let parent_path = &path[..path.len() - 1];
        let Node::Object { entries, .. } = self.get(parent_path)? else {
            return None;
        };
        entries
            .iter()
            .find(|entry| entry.key == path[path.len() - 1])
            .and_then(|entry| indent_of(&entry.before))
    }
}

fn insert_member(node: &mut Node, key: &str, value: Node, key_indent: &str) {
    let Node::Object { entries, trailer } = node else {
        return;
    };
    if let Some(last) = entries.last_mut() {
        last.comma = true;
    }
    let multiline = entries.iter().any(|entry| entry.before.contains('\n'))
        || trailer.contains('\n')
        || entries.is_empty();
    let before = if multiline {
        format!("\n{key_indent}")
    } else {
        " ".to_string()
    };
    let raw_key = serde_json::to_string(key).unwrap_or_else(|_| format!("\"{key}\""));
    entries.push(Member {
        before,
        raw_key,
        key: key.to_string(),
        mid: ": ".to_string(),
        value,
        after: String::new(),
        comma: false,
    });
}

fn node_from_value(value: &Value, key_indent: &str) -> Result<Node> {
    match value {
        Value::Array(_) | Value::Object(_) => {
            let pretty = serde_json::to_string_pretty(value)?;
            parse_value_only(&reindent(&pretty, key_indent))
        }
        _ => Ok(Node::Raw(serde_json::to_string(value)?)),
    }
}

fn parse_value_only(text: &str) -> Result<Node> {
    let mut parser = Parser { src: text, i: 0 };
    let node = parser.parse_value()?;
    if !parser.eof() {
        bail!("internal JSON render had trailing data");
    }
    Ok(node)
}

fn reindent(pretty: &str, key_indent: &str) -> String {
    let mut lines = pretty.lines();
    let Some(first) = lines.next() else {
        return String::new();
    };
    let mut out = first.to_string();
    for line in lines {
        out.push('\n');
        if !line.is_empty() {
            out.push_str(key_indent);
            out.push_str(line);
        }
    }
    out
}

fn json_eq(node: &Node, value: &Value) -> Result<bool> {
    Ok(node_to_json(node)? == *value)
}

fn is_json_string(node: &Node, expected: &str) -> bool {
    match node {
        Node::Raw(raw) => serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|value| value.as_str().map(|text| text == expected))
            .unwrap_or(false),
        _ => false,
    }
}

fn node_to_json(node: &Node) -> Result<Value> {
    match node {
        Node::Raw(raw) => Ok(serde_json::from_str(raw)?),
        Node::Object { entries, .. } => {
            let mut map = serde_json::Map::new();
            for entry in entries {
                map.insert(entry.key.clone(), node_to_json(&entry.value)?);
            }
            Ok(Value::Object(map))
        }
        Node::Array { items, .. } => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                values.push(node_to_json(&item.value)?);
            }
            Ok(Value::Array(values))
        }
    }
}

fn indent_of(before: &str) -> Option<String> {
    let ws = before
        .rsplit_once('\n')
        .map(|(_, rest)| rest)
        .unwrap_or(before);
    if !ws.is_empty() && ws.chars().all(|ch| ch == ' ' || ch == '\t') {
        Some(ws.to_string())
    } else {
        None
    }
}

impl<'a> Parser<'a> {
    fn eof(&self) -> bool {
        self.i >= self.src.len()
    }

    fn rest(&self) -> &'a str {
        &self.src[self.i..]
    }

    fn bump(&mut self, n: usize) {
        self.i += n;
    }

    fn skip_trivia(&mut self) -> String {
        let start = self.i;
        loop {
            let rest = self.rest();
            if rest.starts_with("//") {
                if let Some(rel) = rest.find('\n') {
                    self.i += rel + 1;
                } else {
                    self.i = self.src.len();
                }
            } else if rest.starts_with("/*") {
                if let Some(rel) = rest.find("*/") {
                    self.i += rel + 2;
                } else {
                    self.i = self.src.len();
                }
            } else if let Some(ch) = rest.chars().next() {
                if ch.is_whitespace() {
                    self.i += ch.len_utf8();
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        self.src[start..self.i].to_string()
    }

    fn parse_value(&mut self) -> Result<Node> {
        let rest = self.rest();
        if rest.starts_with('{') {
            return self.parse_object();
        }
        if rest.starts_with('[') {
            return self.parse_array();
        }
        if rest.starts_with('"') {
            let (raw, _) = self.parse_string()?;
            return Ok(Node::Raw(raw));
        }
        if self.consume_lit("true") {
            return Ok(Node::Raw("true".to_string()));
        }
        if self.consume_lit("false") {
            return Ok(Node::Raw("false".to_string()));
        }
        if self.consume_lit("null") {
            return Ok(Node::Raw("null".to_string()));
        }
        if rest.starts_with('-') || rest.starts_with(|ch: char| ch.is_ascii_digit()) {
            return Ok(Node::Raw(self.parse_number()?));
        }
        bail!("expected a JSON value at byte {}", self.i)
    }

    fn parse_object(&mut self) -> Result<Node> {
        self.bump(1);
        let mut entries = Vec::new();
        let trailer = loop {
            let before = self.skip_trivia();
            if self.rest().starts_with('}') {
                self.bump(1);
                break before;
            }
            if self.eof() {
                bail!("unclosed object");
            }
            let (raw_key, key) = self.parse_string()?;
            let mid_left = self.skip_trivia();
            if !self.rest().starts_with(':') {
                bail!("expected ':' at byte {}", self.i);
            }
            self.bump(1);
            let mid_right = self.skip_trivia();
            let value = self.parse_value()?;
            let (after, comma) = self.after_value('}')?;
            entries.push(Member {
                before,
                raw_key,
                key,
                mid: format!("{mid_left}:{mid_right}"),
                value,
                after,
                comma,
            });
        };
        Ok(Node::Object { entries, trailer })
    }

    fn parse_array(&mut self) -> Result<Node> {
        self.bump(1);
        let mut items = Vec::new();
        let trailer = loop {
            let before = self.skip_trivia();
            if self.rest().starts_with(']') {
                self.bump(1);
                break before;
            }
            if self.eof() {
                bail!("unclosed array");
            }
            let value = self.parse_value()?;
            let (after, comma) = self.after_value(']')?;
            items.push(Element {
                before,
                value,
                after,
                comma,
            });
        };
        Ok(Node::Array { items, trailer })
    }

    fn after_value(&mut self, closer: char) -> Result<(String, bool)> {
        let mark = self.i;
        let trivia = self.skip_trivia();
        if self.rest().starts_with(',') {
            self.bump(1);
            return Ok((trivia, true));
        }
        if self.rest().starts_with(closer) || self.eof() {
            self.i = mark;
            return Ok((String::new(), false));
        }
        bail!("expected ',' or '{closer}' at byte {}", self.i)
    }

    fn parse_string(&mut self) -> Result<(String, String)> {
        if !self.rest().starts_with('"') {
            bail!("expected a string at byte {}", self.i);
        }
        let start = self.i;
        self.bump(1);
        while let Some(ch) = self.rest().chars().next() {
            if ch == '\\' {
                self.bump(ch.len_utf8());
                let Some(next) = self.rest().chars().next() else {
                    bail!("unterminated string");
                };
                self.bump(next.len_utf8());
                continue;
            }
            self.bump(ch.len_utf8());
            if ch == '"' {
                let raw = self.src[start..self.i].to_string();
                let decoded: String = serde_json::from_str(&raw)?;
                return Ok((raw, decoded));
            }
        }
        bail!("unterminated string")
    }

    fn parse_number(&mut self) -> Result<String> {
        let start = self.i;
        let bytes = self.rest().as_bytes();
        let mut i = 0;
        if bytes.first() == Some(&b'-') {
            i += 1;
        }
        if i >= bytes.len() || !bytes[i].is_ascii_digit() {
            bail!("expected a number at byte {}", self.i);
        }
        if bytes[i] == b'0' {
            i += 1;
        } else {
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            let frac = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == frac {
                bail!("expected a fraction at byte {}", self.i);
            }
        }
        if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
            i += 1;
            if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                i += 1;
            }
            let exp = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == exp {
                bail!("expected an exponent at byte {}", self.i);
            }
        }
        self.i += i;
        Ok(self.src[start..self.i].to_string())
    }

    fn consume_lit(&mut self, lit: &str) -> bool {
        if !self.rest().starts_with(lit) {
            return false;
        }
        let next = self.rest()[lit.len()..].chars().next();
        if next.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
            return false;
        }
        self.bump(lit.len());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round_trip(src: &str) {
        let doc = Document::parse(src).unwrap();
        assert_eq!(doc.render(), src, "round trip failed for {src:?}");
    }

    #[test]
    fn round_trips_comments_trailing_commas_and_strings() {
        round_trip("{}\n");
        round_trip("{\n}\n");
        round_trip("{\n  \"editor.tabSize\": 2,\n}\n");
        round_trip(
            "{\n  // keep me\n  \"editor.tabSize\": 2,\n  \"yaml.schemas\": {\n    \"other.json\": \"other.yaml\",\n  },\n}\n",
        );
        round_trip("{ \"a\": 1, \"b\": [true, false, null] }\n");
        round_trip("{\n  \"quote\": \"say \\\"hi\\\"\",\n  \"block\": 1 /* note */,\n}\n");
    }

    #[test]
    fn merges_nested_keys_without_dropping_comments_and_is_idempotent() {
        let src = "{\n  // keep me\n  \"editor.tabSize\": 2,\n  \"yaml.schemas\": {\n    \"other.json\": \"other.yaml\",\n  },\n}\n";
        let mut doc = Document::parse(src).unwrap();
        let first = doc
            .upsert(
                &["yaml.schemas".into(), "manifest.schema.json".into()],
                &json!("manifest.yaml"),
            )
            .unwrap();
        assert!(first.changed);
        assert!(
            first
                .created
                .iter()
                .any(|path| path.last().is_some_and(|key| key == "manifest.schema.json"))
        );
        let array = doc
            .ensure_array_item(&["Lua.workspace.library".into()], "/lib")
            .unwrap();
        assert!(array.changed);
        assert!(
            array
                .created
                .iter()
                .any(|path| path == &vec!["Lua.workspace.library".to_string()])
        );
        let rendered = doc.render();
        assert!(rendered.contains("// keep me"), "{rendered}");
        assert!(rendered.contains("\"editor.tabSize\": 2"), "{rendered}");
        assert!(
            rendered.contains("\"other.json\": \"other.yaml\""),
            "{rendered}"
        );
        assert!(
            rendered.contains("\"manifest.schema.json\": \"manifest.yaml\""),
            "{rendered}"
        );
        assert!(rendered.contains("\"/lib\""), "{rendered}");

        let mut again = Document::parse(&rendered).unwrap();
        let second = again
            .upsert(
                &["yaml.schemas".into(), "manifest.schema.json".into()],
                &json!("manifest.yaml"),
            )
            .unwrap();
        let library = again
            .ensure_array_item(&["Lua.workspace.library".into()], "/lib")
            .unwrap();
        assert!(!second.changed);
        assert!(!library.changed);
        assert_eq!(again.render(), rendered);

        #[cfg(feature = "setup")]
        {
            assert!(again.remove_path(&["yaml.schemas".into(), "manifest.schema.json".into()]));
            assert!(
                again
                    .remove_array_item(&["Lua.workspace.library".into()], "/lib")
                    .unwrap()
            );
            assert!(again.is_empty_container(&["Lua.workspace.library".into()]));
            assert!(again.remove_path(&["Lua.workspace.library".into()]));
            let removed = again.render();
            assert!(removed.contains("// keep me"), "{removed}");
            assert!(
                removed.contains("\"other.json\": \"other.yaml\""),
                "{removed}"
            );
            assert!(!removed.contains("manifest.schema.json"), "{removed}");
            assert!(!removed.contains("Lua.workspace.library"), "{removed}");
        }
    }
}
