//! acp-project — long-running NDJSON projection service over the Rust ACP kernel.
//!
//! One request line in, one response line out. State (`History` + `Host`) lives in
//! memory for the whole process, so a block committed on one turn must survive
//! later appends and every reference taken at commit time must still validate.
//!
//! Request:  {"type":"turn","messages":[{"role":..,"text":..}|{"role":"raw","raw":{..}}],
//!            "fold":{"first_n":N,"summary":".."}}
//! Response: {"type":"projection","messages":[..],"stats":{..}} | {"type":"error",..}
//!
//! There is no compression policy here: a fold happens when and only when the
//! caller asks for one, and the summary is the caller's text.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};

use acp_txn::history::History;
use acp_txn::journal::Host;
use acp_txn::kernel::{AcceptOutcome, Disposition, FoldRange, MsgRef, Op, ProposalDef, Rendered};
use acp_txn::{BlockId, GroupId, MsgId, ProposalId};
use serde_json::{json, Value};

/// One history item. A message item is `role` + `text`; a non-message wire item
/// (function_call, function_call_output, reasoning, …) is carried as opaque `raw`
/// JSON and its text form is that JSON serialized canonically, so the same bytes
/// compare equal on every turn.
#[derive(Clone, Debug)]
struct Item {
    role: String,
    text: String,
    raw: Option<Value>,
}

struct Svc {
    host: Host,
    meta: BTreeMap<MsgId, Item>,
    /// References taken from the view that the fold was planned over.
    refs: Vec<MsgRef>,
    blocks: Vec<BlockId>,
    proposal: u64,
    turn: u64,
    /// Allocator for host-declared groups. A group id is the host's statement
    /// that its members are indivisible; the kernel never invents one.
    next_group: u64,
    /// The previous request and its answer, so a client retry of an identical
    /// body returns the identical projection instead of re-planning a fold the
    /// kernel would (correctly) refuse as overlapping.
    last: Option<(String, Value)>,
}

fn trunc(s: &str) -> String {
    let mut out: String = s.chars().take(60).collect();
    if s.chars().count() > 60 {
        out.push('…');
    }
    out
}

fn parse_items(v: Option<&Value>) -> Result<Vec<Item>, String> {
    let arr = v.and_then(Value::as_array).ok_or("messages must be an array")?;
    let mut out = Vec::with_capacity(arr.len());
    for (i, m) in arr.iter().enumerate() {
        let role = m.get("role").and_then(Value::as_str).ok_or(format!("messages[{i}] has no role"))?;
        if role == "raw" {
            let raw = m.get("raw").ok_or(format!("messages[{i}] is raw without a payload"))?.clone();
            let text = serde_json::to_string(&raw).map_err(|e| format!("messages[{i}] raw: {e}"))?;
            out.push(Item { role: "raw".to_string(), text, raw: Some(raw) });
        } else {
            let text = m.get("text").and_then(Value::as_str).ok_or(format!("messages[{i}] has no text"))?;
            out.push(Item { role: role.to_string(), text: text.to_string(), raw: None });
        }
    }
    Ok(out)
}

/// If `items[i]` is a tool call immediately answered by the next item, return the
/// index of its output. Adjacency is required: anything else is not a shape this
/// host is prepared to declare indivisible, and guessing would be worse than
/// leaving the two items ungrouped.
fn tool_pair_at(items: &[Item], i: usize) -> Option<usize> {
    let raw = items[i].raw.as_ref()?;
    let ty = raw.get("type").and_then(Value::as_str)?;
    let out_ty = match ty {
        "function_call" => "function_call_output",
        "custom_tool_call" => "custom_tool_call_output",
        _ => return None,
    };
    let call_id = raw.get("call_id").and_then(Value::as_str)?;
    let out = items.get(i + 1)?.raw.as_ref()?;
    if out.get("type").and_then(Value::as_str) != Some(out_ty) {
        return None;
    }
    if out.get("call_id").and_then(Value::as_str) != Some(call_id) {
        return None;
    }
    Some(i + 1)
}

impl Svc {
    fn new() -> Svc {
        let history = History::new();
        let host = Host::bootstrap(history).expect("empty history bootstraps");
        Svc {
            host,
            meta: BTreeMap::new(),
            refs: Vec::new(),
            blocks: Vec::new(),
            proposal: 1,
            turn: 0,
            next_group: 1,
            last: None,
        }
    }

    fn error(&self, kind: &str, detail: String) -> Value {
        eprintln!("turn {}: ERROR {kind}: {detail}", self.turn);
        json!({"type":"error","turn":self.turn,"kind":kind,"detail":detail})
    }

    /// Reconcile the caller's message list with the authoritative history, then
    /// apply the caller's fold if one is asked for, then render.
    /// Deterministic replay: a client retry re-POSTs the identical body (codex
    /// does this on any 5xx, up to 5 times), so the answer must be a function of
    /// the body, not of mutable bookkeeping. An identical body returns the
    /// previously computed projection without touching the kernel.
    fn turn(&mut self, req: &Value) -> Value {
        let key = format!(
            "{}|{}",
            serde_json::to_string(req.get("messages").unwrap_or(&Value::Null)).unwrap_or_default(),
            serde_json::to_string(req.get("fold").unwrap_or(&Value::Null)).unwrap_or_default()
        );
        if let Some((k, cached)) = &self.last {
            if *k == key {
                self.turn += 1;
                eprintln!("turn {}: REPLAY identical body -> cached projection, history untouched", self.turn);
                return cached.clone();
            }
        }
        self.turn += 1;
        let resp = self.turn_inner(req);
        if resp.get("type").and_then(Value::as_str) == Some("projection") {
            self.last = Some((key, resp.clone()));
        }
        resp
    }

    fn turn_inner(&mut self, req: &Value) -> Value {
        let t = self.turn;
        let incoming = match parse_items(req.get("messages")) {
            Ok(v) => v,
            Err(e) => return self.error("bad_messages", e),
        };
        let input_chars: usize = incoming.iter().map(|i| i.text.chars().count()).sum();

        // ---- 1. append-only reconciliation -------------------------------
        let have = self.host.history.len();
        if incoming.len() < have {
            return self.error(
                "history_shrank",
                format!("input has {} items, authoritative history has {}", incoming.len(), have),
            );
        }
        for i in 0..have {
            let (h_text, h_id) = {
                let m = &self.host.history.items()[i];
                (m.content.clone(), m.id)
            };
            if h_text != incoming[i].text {
                return self.error(
                    "history_diverged",
                    format!("item {i} text differs: history={:?} input={:?}", trunc(&h_text), trunc(&incoming[i].text)),
                );
            }
            let h_role = self.meta.get(&h_id).map(|m| m.role.clone()).unwrap_or_default();
            if h_role != incoming[i].role {
                return self.error(
                    "history_diverged",
                    format!("item {i} role differs: history={h_role:?} input={:?}", incoming[i].role),
                );
            }
        }
        let appended = incoming.len() - have;
        // A tool exchange is one indivisible unit from the host's point of view:
        // a `function_call` and the `function_call_output` that answers it are
        // meaningless apart, so they are appended as one declared group. History
        // groups are immutable once appended and cannot be extended later, and
        // both halves arrive in the same request (codex echoes the call back only
        // after it has executed it), so the pair is always appended in one batch.
        let mut i = have;
        while i < incoming.len() {
            if let Some(j) = tool_pair_at(&incoming, i) {
                let group = GroupId(self.next_group);
                self.next_group += 1;
                let batch = vec![(incoming[i].text.clone(), Some(group)), (incoming[j].text.clone(), Some(group))];
                let ids = match self.host.history.append_grouped(batch) {
                    Ok(ids) => ids,
                    Err(e) => return self.error("group_append_failed", format!("{e:?}")),
                };
                for (k, id) in ids.iter().enumerate() {
                    self.meta.insert(*id, incoming[i + k].clone());
                }
                eprintln!("turn {t}: GROUP items {i}..={j} declared indivisible as group {}", group.0);
                i = j + 1;
            } else {
                let id = self.host.history.append(incoming[i].text.clone());
                self.meta.insert(id, incoming[i].clone());
                i += 1;
            }
        }

        // ---- 2. caller-supplied fold -------------------------------------
        // An absent or null `fold` means "the caller asks for no fold here".
        // A refused fold is NOT a failed turn: the appends above already hold,
        // the committed projection is still valid, so the caller gets the
        // current projection plus a warning naming the exact fault. Nothing is
        // rolled back and nothing is silently degraded.
        let mut warning: Option<Value> = None;
        if let Some(spec) = req.get("fold") {
            if !spec.is_null() {
                if let Err(e) = self.apply_fold(spec) {
                    eprintln!("turn {t}: ERROR fold_refused: {e}");
                    warning = Some(json!({"kind": "fold_refused", "detail": e}));
                }
            }
        }

        // ---- 3. render ---------------------------------------------------
        let rendered = match self.host.kernel.render(&self.host.history) {
            Ok(r) => r,
            Err(e) => return self.error("render_failed", format!("{e:?}")),
        };
        let mut out: Vec<Value> = Vec::with_capacity(rendered.len());
        let mut summary_items = 0usize;
        for r in rendered {
            match r {
                Rendered::Message { msg, .. } => {
                    let item = self.meta.get(&msg).cloned().unwrap_or(Item {
                        role: "unknown".to_string(),
                        text: String::new(),
                        raw: None,
                    });
                    match item.raw {
                        Some(raw) => out.push(json!({"role":"raw","msg":msg.0,"raw":raw,"text":item.text})),
                        None => out.push(json!({"role":item.role,"msg":msg.0,"text":item.text})),
                    }
                }
                Rendered::Summary { block, summary, covers, first_seq } => {
                    summary_items += 1;
                    out.push(json!({
                        "role": "user",
                        "text": format!("[acp projected summary block {}] {}", block.0, summary),
                        "summary": true,
                        "block": block.0,
                        "first_seq": first_seq.0,
                        "covers": covers.iter().map(|m| m.0).collect::<Vec<u64>>(),
                    }));
                }
            }
        }

        // ---- 4. every reference taken at fold time must still validate ----
        let mut ok = 0usize;
        let mut failed: Vec<String> = Vec::new();
        for r in &self.refs {
            match self.host.kernel.validate_ref(&self.host.history, r) {
                Ok(()) => ok += 1,
                Err(e) => failed.push(format!("msg={} seq={}: {e:?}", r.id.0, r.seq.0)),
            }
        }
        if !failed.is_empty() {
            return self.error("ref_invalid", failed.join("; "));
        }

        let history_chars: usize = self.host.history.items().iter().map(|m| m.content.chars().count()).sum();
        let projection_chars: usize = out.iter().filter_map(|v| v.get("text")).filter_map(Value::as_str).map(|s| s.chars().count()).sum();
        let state = self.host.kernel.state();
        let stats = json!({
            "turn": t,
            "input_len": incoming.len(),
            "input_chars": input_chars,
            "appended": appended,
            "history_len": self.host.history.len(),
            "history_chars": history_chars,
            "projection_len": out.len(),
            "projection_chars": projection_chars,
            "summary_items": summary_items,
            "blocks": self.blocks.iter().map(|b| b.0).collect::<Vec<u64>>(),
            "refs_validated": ok,
            "refs_failed": 0,
            "epoch": state.epoch.0,
            "history_rev": state.history_rev.0,
            "kernel_rev": state.kernel_rev.0,
            "commit_rev": state.commit_rev.0,
        });
        eprintln!(
            "turn {t}: input={} items/{} chars appended={appended} history={} items/{} chars projection={} items/{} chars (summaries={summary_items}) blocks={:?} refs={ok}/{} valid epoch={} hist_rev={} kernel_rev={} commit_rev={}",
            incoming.len(),
            input_chars,
            self.host.history.len(),
            history_chars,
            out.len(),
            projection_chars,
            self.blocks.iter().map(|b| b.0).collect::<Vec<u64>>(),
            self.refs.len(),
            state.epoch.0,
            state.history_rev.0,
            state.kernel_rev.0,
            state.commit_rev.0,
        );
        let mut resp = json!({"type":"projection","messages":out,"msg_ids":self.host.history.items().iter().map(|m| m.id.0).collect::<Vec<u64>>(),"stats":stats});
        if let Some(w) = warning {
            resp["warning"] = w;
        }
        resp
    }

    /// Plan, prepare and accept one explicit range fold. Nothing is committed
    /// unless the kernel accepts; a rejection is returned verbatim to the caller.
    fn apply_fold(&mut self, spec: &Value) -> Result<(), String> {
        let first_n = spec.get("first_n").and_then(Value::as_u64).ok_or("fold.first_n missing")? as usize;
        let summary = spec.get("summary").and_then(Value::as_str).ok_or("fold.summary missing")?.to_string();
        let len = self.host.history.len();
        if first_n == 0 || first_n > len {
            return Err(format!("fold.first_n {first_n} outside 1..={len}"));
        }
        let view_id = self.host.kernel.issue_view(&self.host.history).map_err(|e| format!("issue_view: {e:?}"))?;
        let refs: Vec<MsgRef> = (0..len)
            .map(|i| self.host.kernel.view(view_id).and_then(|v| v.msg_ref_at(i)))
            .collect::<Option<Vec<MsgRef>>>()
            .ok_or("issued view returned fewer refs than history items")?;
        let op = Op::FoldRange {
            range: FoldRange { start: refs[0].clone(), end: refs[first_n - 1].clone() },
            children: vec![],
            summary: summary.clone(),
            tier: 1,
        };
        let covered: BTreeSet<MsgId> = self.host.history.items()[..first_n].iter().map(|m| m.id).collect();
        let dispositions: Vec<Disposition> = self
            .host
            .history
            .items()
            .iter()
            .map(|m| if covered.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
            .collect();
        let def = ProposalDef { id: ProposalId(self.proposal), base_view: view_id, ops: vec![op], dispositions };
        let prepared = self.host.kernel.prepare(&self.host.history, def).map_err(|f| format!("prepare refused: {f:?}"))?;
        let (outcome, commit_rev) = self.host.accept(&prepared).map_err(|e| format!("accept refused: {e:?}"))?;
        let blocks = match outcome {
            AcceptOutcome::Committed { blocks, .. } => blocks,
            other => return Err(format!("unexpected accept outcome: {other:?}")),
        };
        self.blocks.extend(blocks.iter().copied());
        self.proposal += 1;
        eprintln!(
            "turn {}: BLOCK CREATED blocks={:?} sources={} (seqs 1..={}) proposal={} commit_rev={:?} summary={:?}",
            self.turn,
            blocks.iter().map(|b| b.0).collect::<Vec<u64>>(),
            first_n,
            first_n,
            self.proposal - 1,
            commit_rev.map(|c| c.0),
            summary
        );
        self.refs = refs;
        Ok(())
    }
}

fn main() {
    let stdin = io::stdin();
    let mut svc = Svc::new();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "{\"type\":\"shutdown\"}" {
            break;
        }
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                svc.turn = svc.turn.wrapping_add(0);
                let resp = svc.error("bad_json", format!("{e}"));
                println!("{}", serde_json::to_string(&resp).unwrap());
                io::stdout().flush().ok();
                continue;
            }
        };
        let resp = match req.get("type").and_then(Value::as_str) {
            Some("turn") => svc.turn(&req),
            Some("ping") => json!({"type":"pong"}),
            Some(other) => svc.error("unknown_request", format!("type {other:?}")),
            None => svc.error("unknown_request", "request has no type".to_string()),
        };
        println!("{}", serde_json::to_string(&resp).unwrap());
        io::stdout().flush().ok();
    }
}
