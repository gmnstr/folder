//! Minimal Codex rollout reader.
//!
//! Two jobs, kept separate: a real JSON value reader (this is not a regex over
//! text — escapes, nesting and surrogate pairs have to decode correctly), and a
//! mapper from Codex record shapes onto the flat item list the kernel sees.
//!
//! Why not a dependency: the prototype is std-only on purpose, so that the
//! reader cannot hide behaviour behind a library's permissive defaults.

use std::collections::BTreeSet;

use crate::history::History;
use crate::{GroupId, MsgId};

// ---------------------------------------------------------------------------
// JSON values
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Json::as_str)
    }

    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// A structured field rendered back as JSON text. Codex allows `arguments` and
    /// `output` to be either a string or a value; the kernel sees text either way.
    pub fn to_json_text(&self) -> String {
        match self {
            Json::Null => "null".to_string(),
            Json::Bool(b) => b.to_string(),
            Json::Number(n) => n.to_string(),
            Json::String(s) => s.clone(),
            Json::Array(items) => {
                let parts: Vec<String> = items.iter().map(Json::to_json_text).collect();
                format!("[{}]", parts.join(","))
            }
            Json::Object(fields) => {
                let parts: Vec<String> =
                    fields.iter().map(|(k, v)| format!("{}:{}", quote(k), v.to_json_text())).collect();
                format!("{{{}}}", parts.join(","))
            }
        }
    }
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

struct Cursor<'a> {
    b: &'a [u8],
    i: usize,
}

/// Parse one complete JSON value. Trailing whitespace is allowed; trailing junk is
/// not, so a caller can tell a whole record from a truncated line.
pub fn parse(text: &str) -> Option<Json> {
    let mut c = Cursor { b: text.as_bytes(), i: 0 };
    let v = c.value()?;
    c.ws();
    if c.i == c.b.len() {
        Some(v)
    } else {
        None
    }
}

impl<'a> Cursor<'a> {
    fn ws(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn value(&mut self) -> Option<Json> {
        self.ws();
        match self.b.get(self.i)? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(Json::String),
            b't' => self.literal("true", Json::Bool(true)),
            b'f' => self.literal("false", Json::Bool(false)),
            b'n' => self.literal("null", Json::Null),
            _ => self.number(),
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Option<Json> {
        if self.b[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Some(value)
        } else {
            None
        }
    }

    fn number(&mut self) -> Option<Json> {
        let start = self.i;
        while matches!(self.b.get(self.i), Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')) {
            self.i += 1;
        }
        let token = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        token.parse::<f64>().ok().map(Json::Number)
    }

    fn array(&mut self) -> Option<Json> {
        self.i += 1;
        let mut items = Vec::new();
        loop {
            self.ws();
            if self.b.get(self.i) == Some(&b']') {
                self.i += 1;
                return Some(Json::Array(items));
            }
            items.push(self.value()?);
            self.ws();
            match self.b.get(self.i)? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    return Some(Json::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn object(&mut self) -> Option<Json> {
        self.i += 1;
        let mut fields = Vec::new();
        loop {
            self.ws();
            if self.b.get(self.i) == Some(&b'}') {
                self.i += 1;
                return Some(Json::Object(fields));
            }
            let key = self.string()?;
            self.ws();
            if self.b.get(self.i)? != &b':' {
                return None;
            }
            self.i += 1;
            fields.push((key, self.value()?));
            self.ws();
            match self.b.get(self.i)? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    return Some(Json::Object(fields));
                }
                _ => return None,
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        if self.b.get(self.i)? != &b'"' {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        while self.character(&mut out)? {}
        Some(out)
    }

    /// One character of a string body: `Ok(false)` at the closing quote.
    fn character(&mut self, out: &mut String) -> Option<bool> {
        match *self.b.get(self.i)? {
            b'"' => {
                self.i += 1;
                Some(false)
            }
            b'\\' => {
                self.i += 1;
                self.escape(out)?;
                Some(true)
            }
            0x00..=0x1f => None,
            byte => {
                self.plain(out, byte)?;
                Some(true)
            }
        }
    }

    /// Copy one unescaped UTF-8 character, advancing one code point.
    fn plain(&mut self, out: &mut String, byte: u8) -> Option<()> {
        let len = utf8_len(byte)?;
        let chunk = self.b.get(self.i..self.i + len)?;
        out.push_str(std::str::from_utf8(chunk).ok()?);
        self.i += len;
        Some(())
    }

    fn escape(&mut self, out: &mut String) -> Option<()> {
        let byte = *self.b.get(self.i)?;
        if byte == b'u' {
            self.i += 1;
            out.push(self.unicode());
            return Some(());
        }
        out.push(simple_escape(byte)?);
        self.i += 1;
        Some(())
    }

    /// `\uXXXX`, including the surrogate rule. A UTF-16 pair becomes one scalar; a
    /// lone surrogate becomes U+FFFD, because a Rust `String` cannot hold a lone
    /// surrogate and dropping the escape would change the byte count silently.
    fn unicode(&mut self) -> char {
        let first = match self.hex4() {
            Some(v) => v,
            None => return '\u{FFFD}',
        };
        if (0xdc00..=0xdfff).contains(&first) {
            return '\u{FFFD}';
        }
        if !(0xd800..=0xdbff).contains(&first) {
            return char::from_u32(first).unwrap_or('\u{FFFD}');
        }
        let save = self.i;
        if self.b.get(self.i) == Some(&b'\\') && self.b.get(self.i + 1) == Some(&b'u') {
            self.i += 2;
            if let Some(second) = self.hex4() {
                if (0xdc00..=0xdfff).contains(&second) {
                    let scalar = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
                    return char::from_u32(scalar).unwrap_or('\u{FFFD}');
                }
            }
        }
        self.i = save;
        '\u{FFFD}'
    }

    fn hex4(&mut self) -> Option<u32> {
        let chunk = self.b.get(self.i..self.i + 4)?;
        let text = std::str::from_utf8(chunk).ok()?;
        let value = u32::from_str_radix(text, 16).ok()?;
        self.i += 4;
        Some(value)
    }
}

/// Length in bytes of the UTF-8 sequence starting with `byte`.
/// The one-character escapes of JSON, as a table rather than a match arm each.
fn simple_escape(byte: u8) -> Option<char> {
    Some(match byte {
        b'"' => '"',
        b'\\' => '\\',
        b'/' => '/',
        b'b' => '\u{8}',
        b'f' => '\u{c}',
        b'n' => '\n',
        b'r' => '\r',
        b't' => '\t',
        _ => return None,
    })
}

fn utf8_len(byte: u8) -> Option<usize> {
    match byte {
        0x00..=0x7f => Some(1),
        0xc2..=0xdf => Some(2),
        0xe0..=0xef => Some(3),
        0xf0..=0xf4 => Some(4),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Rollout records
// ---------------------------------------------------------------------------

/// One kernel-visible turn, before grouping. Roles are the rollout's, not the
/// kernel's: the kernel sees text and groups, nothing else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    User,
    Assistant,
    ToolCall,
    ToolOutput,
}

impl Role {
    pub fn is_tool(self) -> bool {
        matches!(self, Role::ToolCall | Role::ToolOutput)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Message { role: Role, text: String },
    Call { call_id: String, name: String, arguments: String },
    Output { call_id: String, text: String },
}

impl Item {
    pub fn role(&self) -> Role {
        match self {
            Item::Message { role, .. } => *role,
            Item::Call { .. } => Role::ToolCall,
            Item::Output { .. } => Role::ToolOutput,
        }
    }    /// What the kernel records for this item. The kernel never parses it.
    pub fn text(&self) -> String {
        match self {
            Item::Message { text, .. } => text.clone(),
            Item::Call { name, arguments, .. } => format!("{}({})", name, arguments),
            Item::Output { text, .. } => text.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rollout {
    pub items: Vec<Item>,
    /// Records that were readable JSON but carried no shape we consume, or that
    /// were not readable JSON at all. Counted, never fatal.
    pub skipped: usize,
}

/// Read a rollout transcript. Unknown record types, unknown payload shapes and
/// unreadable lines are skipped and counted: a transcript is host data, and a
/// reader that crashes on an unfamiliar record cannot be run over real ones.
pub fn parse_rollout(text: &str) -> Rollout {
    let (records, mut skipped) = read_records(text);
    let echoed = echoed_user_texts(&records);
    let mut items = Vec::new();
    for record in &records {
        let consumed = match record.get_str("type") {
            Some("response_item") => push_response_item(record, &mut items),
            Some("event_msg") => push_event_msg(record, &mut items, &echoed),
            _ => true,
        };
        if !consumed {
            skipped += 1;
        }
    }
    Rollout { items, skipped }
}

/// One JSON value per non-empty line. A line that does not parse is counted, not
/// fatal.
fn read_records(text: &str) -> (Vec<Json>, usize) {
    let mut records = Vec::new();
    let mut skipped = 0;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match parse(trimmed) {
            Some(value) => records.push(value),
            None => skipped += 1,
        }
    }
    (records, skipped)
}

/// A user turn is mirrored as `event_msg {type:"user_message"}`, so the same text
/// often appears twice. The `response_item` copy wins; the event copy is only used
/// when nothing else carries the text.
fn echoed_user_texts(records: &[Json]) -> BTreeSet<String> {
    let mut echoed = BTreeSet::new();
    for record in records {
        if let Some((Role::User, text)) = response_message(record) {
            echoed.insert(text);
        }
    }
    echoed
}

fn payload(record: &Json) -> Option<&Json> {
    record.get("payload")
}

fn response_message(record: &Json) -> Option<(Role, String)> {
    if record.get_str("type") != Some("response_item") {
        return None;
    }
    let payload = payload(record)?;
    if payload.get_str("type") != Some("message") {
        return None;
    }
    let role = match payload.get_str("role") {
        Some("user") => Role::User,
        Some("assistant") => Role::Assistant,
        _ => return None,
    };
    Some((role, content_text(payload)?))
}

/// Concatenated `content[]` texts of a message payload.
fn content_text(payload: &Json) -> Option<String> {
    let parts = payload.get("content")?.as_array()?;
    let mut out = String::new();
    for part in parts {
        if let Some(text) = part.get_str("text") {
            out.push_str(text);
        }
    }
    Some(out)
}

fn push_response_item(record: &Json, items: &mut Vec<Item>) -> bool {
    if let Some((role, text)) = response_message(record) {
        items.push(Item::Message { role, text });
        return true;
    }
    let payload = match payload(record) {
        Some(p) => p,
        None => return false,
    };
    match payload.get_str("type") {
        Some("function_call" | "custom_tool_call") => {
            items.push(call_item(payload));
            true
        }
        Some("function_call_output" | "custom_tool_call_output") => {
            items.push(output_item(payload));
            true
        }
        _ => false,
    }
}

/// Codex emits tool calls in two shapes: `function_call` carries `arguments`,
/// `custom_tool_call` carries `input`. Both name a `call_id` their output refers to.
fn call_item(payload: &Json) -> Item {
    Item::Call {
        call_id: payload.get_str("call_id").unwrap_or_default().to_string(),
        name: payload.get_str("name").unwrap_or("tool").to_string(),
        arguments: first_text(payload, &["arguments", "input"]),
    }
}

fn output_item(payload: &Json) -> Item {
    Item::Output {
        call_id: payload.get_str("call_id").unwrap_or_default().to_string(),
        text: first_text(payload, &["output"]),
    }
}

/// A string field verbatim, any other JSON value re-serialised, a missing key as
/// the empty string: a transcript is host data and a shape we did not expect is
/// still text we must not drop.
fn first_text(payload: &Json, keys: &[&str]) -> String {
    for key in keys {
        match payload.get(key) {
            Some(Json::String(s)) => return s.clone(),
            Some(other) => return other.to_json_text(),
            None => {}
        }
    }
    String::new()
}

fn push_event_msg(record: &Json, items: &mut Vec<Item>, echoed: &BTreeSet<String>) -> bool {
    let payload = match payload(record) {
        Some(p) => p,
        None => return false,
    };
    let text = match payload.get_str("message") {
        Some(t) => t.to_string(),
        None => return false,
    };
    match payload.get_str("type") {
        Some("agent_message") => {
            items.push(Item::Message { role: Role::Assistant, text });
            true
        }
        Some("user_message") => {
            if echoed.contains(&text) {
                return true;
            }
            items.push(Item::Message { role: Role::User, text });
            true
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// History construction
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    pub history: History,
    /// Parallel to `history.items()`: what each message was in the rollout.
    pub roles: Vec<Role>,
    /// Call ids whose output did not immediately follow, so no group was declared.
    pub ungrouped: Vec<String>,
}

/// One history item per rollout item. Tool exchanges are always declared as a
/// group: a call immediately followed by its own output becomes one group of two,
/// and an unpaired call or output becomes a group of one. Grouping is declared at
/// append time because a group is immutable once it exists — an unpaired call must
/// not later be able to absorb an unrelated neighbour, and it must not be dropped.
pub fn build(items: &[Item]) -> Built {
    let mut history = History::new();
    let mut roles: Vec<Role> = Vec::new();
    let mut ungrouped: Vec<String> = Vec::new();
    let mut next_group = 1u64;
    let mut i = 0;
    while i < items.len() {
        if let Some(group) = pair_at(items, i, next_group) {
            let call = items[i].text();
            let out = items[i + 1].text();
            let _ = history.append_grouped(vec![(call, Some(group)), (out, Some(group))]);
            roles.push(Role::ToolCall);
            roles.push(Role::ToolOutput);
            next_group += 1;
            i += 2;
            continue;
        }
        if let Item::Call { call_id, .. } = &items[i] {
            ungrouped.push(call_id.clone());
        }
        if items[i].role().is_tool() {
            let group = GroupId(next_group);
            next_group += 1;
            let _ = history.append_grouped(vec![(items[i].text(), Some(group))]);
        } else {
            history.append(items[i].text());
        }
        roles.push(items[i].role());
        i += 1;
    }
    Built { history, roles, ungrouped }
}

/// The group a call gets when its output is the very next item, checked by
/// `call_id` rather than by position alone.
fn pair_at(items: &[Item], i: usize, next_group: u64) -> Option<GroupId> {
    let call_id = match &items[i] {
        Item::Call { call_id, .. } => call_id,
        _ => return None,
    };
    match items.get(i + 1) {
        Some(Item::Output { call_id: out_id, .. }) if out_id == call_id => Some(GroupId(next_group)),
        _ => None,
    }
}

/// The ids of a history in order, for callers that need `MsgRef`s.
pub fn ids(history: &History) -> Vec<MsgId> {
    history.items().iter().map(|m| m.id).collect()
}
