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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

/// A JSON number, held as the source text the reader validated.
///
/// A transcript's numbers are as often identifiers as quantities: `9007199254740993`
/// is a valid JSON integer and an `f64` cannot hold it, so a number keeps the lexeme
/// and is rendered back exactly. `as_f64` is the explicit, lossy conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Number(String);

impl Number {
    pub fn new(lexeme: &str) -> Number {
        Number(lexeme.to_string())
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn as_f64(&self) -> Option<f64> {
        self.0.parse().ok()
    }

    pub fn as_i64(&self) -> Option<i64> {
        self.0.parse().ok()
    }
}

impl std::fmt::Display for Number {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.as_str())
    }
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
    ///
    /// A top-level `String` is the document itself and comes back verbatim; a string
    /// *inside* a value is a JSON string, so it is quoted and escaped and the
    /// rendering parses back to the value it came from.
    pub fn to_json_text(&self) -> String {
        match self {
            Json::String(s) => s.clone(),
            other => other.json(),
        }
    }

    /// The strict JSON rendering: strings are quoted wherever they sit.
    fn json(&self) -> String {
        match self {
            Json::Null => "null".to_string(),
            Json::Bool(b) => b.to_string(),
            Json::Number(n) => n.to_string(),
            Json::String(s) => quote(s),
            Json::Array(items) => {
                let parts: Vec<String> = items.iter().map(Json::json).collect();
                format!("[{}]", parts.join(","))
            }
            Json::Object(fields) => {
                let parts: Vec<String> =
                    fields.iter().map(|(k, v)| format!("{}:{}", quote(k), v.json())).collect();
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
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

struct Cursor<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
}

/// Nesting budget. A transcript is host data, and a reader that recursed without a
/// bound would turn one hostile line into stack exhaustion — a crash the
/// skip-and-continue contract does not cover.
const MAX_DEPTH: usize = 128;

/// Parse one complete JSON value. Trailing whitespace is allowed; trailing junk is
/// not, so a caller can tell a whole record from a truncated line.
pub fn parse(text: &str) -> Option<Json> {
    let mut c = Cursor { b: text.as_bytes(), i: 0, depth: 0 };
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

    fn enter(&mut self) -> Option<()> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        Some(())
    }

    fn number(&mut self) -> Option<Json> {
        let start = self.i;
        if self.b.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        // integer part: `0` or a nonzero digit followed by digits
        match self.b.get(self.i)? {
            b'0' => self.i += 1,
            b'1'..=b'9' => {
                self.i += 1;
                while matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            }
            _ => return None,
        }
        if self.b.get(self.i) == Some(&b'.') {
            self.i += 1;
            if !matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        }
        if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.b.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        }
        let token = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        Some(Json::Number(Number::new(token)))
    }

    fn array(&mut self) -> Option<Json> {
        self.i += 1;
        self.enter()?;
        let mut items = Vec::new();
        self.ws();
        if self.b.get(self.i) == Some(&b']') {
            self.i += 1;
            self.depth -= 1;
            return Some(Json::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.ws();
            match self.b.get(self.i)? {
                b',' => {
                    self.i += 1;
                    self.ws();
                }
                b']' => {
                    self.i += 1;
                    break;
                }
                _ => return None,
            }
        }
        self.depth -= 1;
        Some(Json::Array(items))
    }

    fn object(&mut self) -> Option<Json> {
        self.i += 1;
        self.enter()?;
        let mut fields = Vec::new();
        self.ws();
        if self.b.get(self.i) == Some(&b'}') {
            self.i += 1;
            self.depth -= 1;
            return Some(Json::Object(fields));
        }
        loop {
            self.ws();
            let key = self.string()?;
            self.ws();
            if self.b.get(self.i)? != &b':' {
                return None;
            }
            self.i += 1;
            fields.push((key, self.value()?));
            self.ws();
            match self.b.get(self.i)? {
                b',' => {
                    self.i += 1;
                }
                b'}' => {
                    self.i += 1;
                    break;
                }
                _ => return None,
            }
        }
        self.depth -= 1;
        Some(Json::Object(fields))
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
            out.push(self.unicode()?);
            return Some(());
        }
        out.push(simple_escape(byte)?);
        self.i += 1;
        Some(())
    }

    /// `\uXXXX`, including the surrogate rule. A UTF-16 pair becomes one scalar; a
    /// lone or unpaired surrogate is refused like any other malformed escape, not
    /// repaired: a U+FFFD substituted here would be a character the producer never
    /// wrote, and it would make bytes JSON cannot express read as a valid value.
    fn unicode(&mut self) -> Option<char> {
        let first = self.hex4()?;
        if !(0xd800..=0xdbff).contains(&first) {
            // A lone low surrogate is not a scalar, so `from_u32` refuses it here.
            return char::from_u32(first);
        }
        if self.b.get(self.i) != Some(&b'\\') || self.b.get(self.i + 1) != Some(&b'u') {
            return None;
        }
        self.i += 2;
        let second = self.hex4()?;
        if !(0xdc00..=0xdfff).contains(&second) {
            return None;
        }
        let scalar = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
        char::from_u32(scalar)
    }

    fn hex4(&mut self) -> Option<u32> {
        let chunk = self.b.get(self.i..self.i + 4)?;
        if !chunk.iter().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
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
    let suppressed = suppressed_echoes(&records);
    let mut items = Vec::new();
    for (index, record) in records.iter().enumerate() {
        if suppressed.contains(&index) {
            continue;
        }
        let consumed = match record.get_str("type") {
            Some("response_item") => push_response_item(record, &mut items),
            Some("event_msg") => push_event_msg(record, &mut items),
            _ => false,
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
/// often appears twice. The two copies are one turn, and the survivor is whichever
/// comes first: the copies are identical, so keeping the later one would move the
/// turn across whatever was said between them.
///
/// Copies pair only when they are the same turn, and record order is the evidence:
/// a turn writes its two copies next to each other, so a mirror pairs with the copy
/// adjacent to it in the sequence of user-carrying records (either order), and never
/// across another user turn. Two records of the same text are therefore not enough —
/// the k-th mirror of a text and the k-th echo of it can belong to turns said far
/// apart, and pairing them by occurrence rank suppresses a real turn while leaving
/// the rest of the transcript looking intact. Anything unpaired stays a turn of its
/// own.
fn suppressed_echoes(records: &[Json]) -> BTreeSet<usize> {
    // `(index, is_mirror, text)` for every record that carries a user turn, in
    // record order. Records without user content sit between them only as `index`
    // gaps, which is what makes "adjacent" mean "nothing else was said".
    let mut turns: Vec<(usize, bool, String)> = Vec::new();
    for (index, record) in records.iter().enumerate() {
        if let Some(text) = response_user_text(record) {
            turns.push((index, true, text));
        } else if let Some(text) = event_user_text(record) {
            turns.push((index, false, text));
        }
    }
    let mut suppressed = BTreeSet::new();
    let mut i = 0;
    while i + 1 < turns.len() {
        let (_, first_mirror, first_text) = &turns[i];
        let (second, second_mirror, second_text) = &turns[i + 1];
        if first_mirror != second_mirror && first_text == second_text {
            // One turn, written twice: keep the earlier copy and drop the later one.
            suppressed.insert(*second);
            i += 2;
        } else {
            i += 1;
        }
    }
    suppressed
}

/// The text a `response_item` carries when it is a user turn.
fn response_user_text(record: &Json) -> Option<String> {
    match response_message(record) {
        Some((Role::User, text)) => Some(text),
        _ => None,
    }
}

/// The text an `event_msg {type:"user_message"}` record carries.
fn event_user_text(record: &Json) -> Option<String> {
    if record.get_str("type") != Some("event_msg") {
        return None;
    }
    let payload = payload(record)?;
    if payload.get_str("type") != Some("user_message") {
        return None;
    }
    payload.get_str("message").map(|text| text.to_string())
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

fn push_event_msg(record: &Json, items: &mut Vec<Item>) -> bool {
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
            history
                .append_grouped(vec![(call, Some(group)), (out, Some(group))])
                .expect("a group id minted from a fresh counter cannot extend an existing group");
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
            history
                .append_grouped(vec![(items[i].text(), Some(group))])
                .expect("a group id minted from a fresh counter cannot extend an existing group");
        } else {
            history.append(items[i].text());
        }
        roles.push(items[i].role());
        i += 1;
    }
    // The only failure `append_grouped` can report is a reused group id, and every
    // id here is minted once from `next_group` into a history this function just
    // created. These counts are the visible trace if that ever stops holding: one
    // message per item, one role per message.
    assert_eq!(roles.len(), items.len(), "every rollout item must become one history message");
    assert_eq!(history.len(), roles.len(), "an append that failed would leave a role with no message");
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

#[cfg(test)]
mod tests {
    use super::*;

    // -- FR-06: a nested string is a string, not bare text -----------------

    #[test]
    fn a_nested_string_stays_a_string() {
        let text = r#"{"answer":"false","text":"hello"}"#;
        let value = parse(text).expect("valid JSON parses");
        assert_eq!(value.to_json_text(), text, "nested strings keep their quotes");
    }

    #[test]
    fn a_reserialised_value_escapes_every_control_character() {
        let value = Json::Array(vec![Json::String("a\tb\nc\rd\u{1}\u{1f}".to_string())]);
        let rendered = value.to_json_text();
        assert_eq!(rendered, r#"["a\tb\nc\rd\u0001\u001f"]"#);
        assert_eq!(parse(&rendered), Some(value), "the rendering parses back to the same value");
    }

    #[test]
    fn a_top_level_string_renders_as_the_document_itself() {
        assert_eq!(Json::String(r#"{"a":1}"#.to_string()).to_json_text(), r#"{"a":1}"#);
    }

    #[test]
    fn first_text_keeps_a_top_level_string_verbatim_and_renders_other_values() {
        let payload = parse(r#"{"arguments":"{\"path\":\"a\"}","input":{"patch":"p"}}"#)
            .expect("valid JSON parses");
        assert_eq!(first_text(&payload, &["arguments", "input"]), r#"{"path":"a"}"#);
        assert_eq!(first_text(&payload, &["input"]), r#"{"patch":"p"}"#);
        assert_eq!(first_text(&payload, &["missing"]), "");
    }

    // -- FR-07: numbers are text, not f64 ---------------------------------

    #[test]
    fn an_integer_does_not_round_trip_through_f64() {
        let text = r#"{"id":9007199254740993,"n":-0.5e-3}"#;
        let value = parse(text).expect("valid JSON parses");
        assert_eq!(value.to_json_text(), text);
    }

    // -- FR-08: refusal, not repair ---------------------------------------

    #[test]
    fn malformed_json_is_refused_rather_than_repaired() {
        for bad in [
            "[1,]",
            r#"{"a":1,}"#,
            "01",
            "+1",
            "1.",
            ".5",
            "1e",
            "1e+",
            "--1",
            r#""\uZZZZ""#,
            r#""\u12""#,
            r#""\q""#,
            "[1 2]",
            "",
        ] {
            assert!(parse(bad).is_none(), "accepted malformed input {bad:?}");
        }
        for good in [
            "0",
            "-1",
            "1.5",
            "1e10",
            "1E+10",
            "-0.5e-3",
            "[]",
            "{}",
            r#"{"a":[1,{"b":null}]}"#,
            r#""\u00e9\uD83D\uDE00""#,
        ] {
            assert!(parse(good).is_some(), "refused well-formed input {good:?}");
        }
    }

    #[test]
    fn a_lone_surrogate_is_refused_rather_than_repaired() {
        for bad in [
            r#""\ud800""#,
            r#""\udfff""#,
            r#""a\udc00b""#,
            r#""\ud800x""#,
            r#""\ud800\u0041""#,
        ] {
            assert_eq!(parse(bad), None, "a lone or unpaired surrogate is malformed JSON: {bad:?}");
        }
        assert_eq!(
            parse(r#""\ud83d\ude00""#),
            Some(Json::String("\u{1f600}".to_string())),
            "a real surrogate pair is still one scalar"
        );
        assert_eq!(parse(r#""\u00e9""#), Some(Json::String("é".to_string())), "a BMP scalar still decodes");
    }

    // -- FR-09: nesting is bounded ----------------------------------------

    #[test]
    fn nesting_is_bounded() {
        let deep = format!("{}{}", "[".repeat(512), "]".repeat(512));
        assert!(parse(&deep).is_none(), "512 levels exceed the depth budget");
        let shallow = format!("{}{}", "[".repeat(32), "]".repeat(32));
        assert!(parse(&shallow).is_some(), "32 levels are ordinary");
    }

    // -- FR-10: echo suppression is occurrence-aware ----------------------

    #[test]
    fn echo_suppression_is_occurrence_aware() {
        let text = concat!(
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"continue"}]}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"continue"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"continue"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"continue"}}"#,
        );
        let rollout = parse_rollout(text);
        let users: Vec<&Item> = rollout.items.iter().filter(|i| i.role() == Role::User).collect();
        assert_eq!(users.len(), 3, "one mirrored copy plus two real turns: {users:?}");
    }

    #[test]
    fn an_echo_that_precedes_its_mirror_keeps_the_turn_where_it_was_said() {
        let text = concat!(
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"go"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"done"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"go"}]}}"#,
        );
        let rollout = parse_rollout(text);
        let roles: Vec<Role> = rollout.items.iter().map(Item::role).collect();
        assert_eq!(
            roles,
            vec![Role::User, Role::Assistant],
            "the event copy is the earlier copy of the same turn, so the turn must not move after the reply that followed it: {:?}",
            rollout.items
        );
    }

    #[test]
    fn an_echoed_user_turn_is_still_dropped() {
        let text = concat!(
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"hello"}]}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"hello"}}"#,
        );
        let rollout = parse_rollout(text);
        assert_eq!(rollout.items.len(), 1, "the mirrored copy is the same turn");
    }

    #[test]
    fn an_echo_is_paired_within_its_turn_not_across_an_intervening_user_turn() {
        // Record 0 is a mirrored user turn whose event copy is missing; record 1 is
        // an independent turn said after it; record 2 is a later turn whose response
        // copy is missing. Pairing by occurrence rank reaches across record 1 and
        // consumes record 2 as if it were record 0's echo, so a real turn disappears
        // from the loaded history. Only adjacency in record order is evidence that two
        // records are the same turn.
        let text = concat!(
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"go"}]}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"hold on"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"go"}}"#,
        );
        let rollout = parse_rollout(text);
        let texts: Vec<String> = rollout.items.iter().map(Item::text).collect();
        assert_eq!(
            texts,
            vec!["go".to_string(), "hold on".to_string(), "go".to_string()],
            "three turns were said; no record may absorb another across an intervening user turn: {:?}",
            rollout.items
        );
    }

    // -- FR-13: unknown record types are skipped, and counted -------------

    #[test]
    fn unknown_record_types_are_counted_as_skipped() {
        let text = concat!(
            r#"{"type":"session_meta","payload":{"id":"x"}}"#,
            "\n",
            r#"{"type":"world_state","payload":{"full":true}}"#,
            "\n",
            r#"{"payload":{"type":"message"}}"#,
            "\n",
        );
        let rollout = parse_rollout(text);
        assert!(rollout.items.is_empty());
        assert_eq!(rollout.skipped, 3, "unrecognised records are skipped, not consumed");
    }
}
