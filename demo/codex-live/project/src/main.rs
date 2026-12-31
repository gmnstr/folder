//! folder-project — long-running NDJSON projection service over the Rust ACP kernel.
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
//!
//! `Svc::turn_inner` is the seam list, in order: parse the request, reconcile it
//! with the authoritative history, apply the caller's fold, render the committed
//! projection, re-validate every reference taken at fold time, report. Each step
//! is its own function; the same holds for planning and committing a fold.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};

use folder_core::history::History;
use folder_core::journal::Host;
use folder_core::kernel::{AcceptOutcome, Disposition, FoldRange, MsgRef, Op, Prepared, ProposalDef, Rendered};
use folder_core::retrieval::{self, Depth};
use folder_core::{BlockId, CommitRev, GroupId, MsgId, ProposalId, ViewId};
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
    /// The previous turn request and its answer, so a client retry of an identical
    /// body returns the identical projection instead of re-planning a fold the
    /// kernel would (correctly) refuse as overlapping.
    last: Option<(String, Value)>,
    /// The previous *committed* lifecycle request and its answer. Separate slot:
    /// a lifecycle must not evict the turn cache, and a lifecycle is an instruction
    /// rather than a question, so only a commit is worth replaying.
    last_lifecycle: Option<(String, Value)>,
}

/// Everything the per-turn report needs about one completed projection.
struct TurnView<'a> {
    t: u64,
    incoming: &'a [Item],
    input_chars: usize,
    appended: usize,
    out: &'a [Value],
    summary_items: usize,
    refs_ok: usize,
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

/// Parse and range-check the caller's fold request against the history length.
fn fold_request(spec: &Value, len: usize) -> Result<(usize, String), String> {
    let first_n = spec.get("first_n").and_then(Value::as_u64).ok_or("fold.first_n missing")? as usize;
    let summary = spec.get("summary").and_then(Value::as_str).ok_or("fold.summary missing")?.to_string();
    if first_n == 0 || first_n > len {
        return Err(format!("fold.first_n {first_n} outside 1..={len}"));
    }
    Ok((first_n, summary))
}

/// The kernel returns committed blocks or nothing usable; anything else is a
/// surprise the caller must see, not something to paper over.
fn committed_blocks(outcome: AcceptOutcome) -> Result<Vec<BlockId>, String> {
    match outcome {
        AcceptOutcome::Committed { blocks, .. } => Ok(blocks),
        other => Err(format!("unexpected accept outcome: {other:?}")),
    }
}

/// The identity of a lifecycle request for replay purposes. The whole body counts:
/// a retry is byte-identical, and any difference — a new summary, a lower tier — is
/// a different instruction.
fn lifecycle_key(req: &Value) -> String {
    format!("lifecycle|{}", serde_json::to_string(req).unwrap_or_default())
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
            last_lifecycle: None,
        }
    }

    fn error(&self, kind: &str, detail: String) -> Value {
        eprintln!("turn {}: ERROR {kind}: {detail}", self.turn);
        json!({"type":"error","turn":self.turn,"kind":kind,"detail":detail})
    }

    /// Reconcile the caller's message list with the authoritative history, apply
    /// the caller's fold if one is asked for, then render.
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
            // A lifecycle answer embeds the projection it produced. A later turn
            // re-renders that projection, so the cached answer is no longer what
            // the host would say: a retry after an intervening turn must be planned
            // again (and will be refused by the kernel if the work is already done)
            // rather than replayed as a stale picture of the conversation.
            self.last_lifecycle = None;
        }
        resp
    }

    /// One turn, one step per function: parse, reconcile, fold, render, validate.
    fn turn_inner(&mut self, req: &Value) -> Value {
        let t = self.turn;
        let incoming = match parse_items(req.get("messages")) {
            Ok(v) => v,
            Err(e) => return self.error("bad_messages", e),
        };
        let input_chars: usize = incoming.iter().map(|i| i.text.chars().count()).sum();
        let appended = match self.reconcile(&incoming, t) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let warning = self.fold_from_request(req, t);
        let (out, summary_items) = match self.render_projected() {
            Ok(v) => v,
            Err(e) => return e,
        };
        let refs_ok = match self.validate_refs() {
            Ok(n) => n,
            Err(e) => return e,
        };
        let view = TurnView { t, incoming: &incoming, input_chars, appended, out: &out, summary_items, refs_ok };
        self.report(view, warning)
    }

    // ---- 1. append-only reconciliation ---------------------------------

    /// Check that the caller's prefix is exactly the history we already hold,
    /// then append the remainder. Returns how many items were new.
    fn reconcile(&mut self, incoming: &[Item], t: u64) -> Result<usize, Value> {
        let have = self.host.history.len();
        if incoming.len() < have {
            return Err(self.error(
                "history_shrank",
                format!("input has {} items, authoritative history has {}", incoming.len(), have),
            ));
        }
        self.check_prefix(incoming, have)?;
        self.append_remainder(incoming, have, t)?;
        Ok(incoming.len() - have)
    }

    /// The history is authoritative: a differing text or role at any already-held
    /// position means the caller and the host disagree and the turn cannot run.
    fn check_prefix(&self, incoming: &[Item], have: usize) -> Result<(), Value> {
        for i in 0..have {
            let (h_text, h_id) = {
                let m = &self.host.history.items()[i];
                (m.content.clone(), m.id)
            };
            if h_text != incoming[i].text {
                return Err(self.error(
                    "history_diverged",
                    format!("item {i} text differs: history={:?} input={:?}", trunc(&h_text), trunc(&incoming[i].text)),
                ));
            }
            let h_role = self.meta.get(&h_id).map(|m| m.role.clone()).unwrap_or_default();
            if h_role != incoming[i].role {
                return Err(self.error(
                    "history_diverged",
                    format!("item {i} role differs: history={h_role:?} input={:?}", incoming[i].role),
                ));
            }
        }
        Ok(())
    }

    /// A tool exchange is one indivisible unit from the host's point of view:
    /// a `function_call` and the `function_call_output` that answers it are
    /// meaningless apart, so they are appended as one declared group. History
    /// groups are immutable once appended and cannot be extended later, and
    /// both halves arrive in the same request (codex echoes the call back only
    /// after it has executed it), so the pair is always appended in one batch.
    fn append_remainder(&mut self, incoming: &[Item], have: usize, t: u64) -> Result<(), Value> {
        let mut i = have;
        while i < incoming.len() {
            if let Some(j) = tool_pair_at(incoming, i) {
                let group = GroupId(self.next_group);
                self.next_group += 1;
                let batch = vec![(incoming[i].text.clone(), Some(group)), (incoming[j].text.clone(), Some(group))];
                let ids = match self.host.history.append_grouped(batch) {
                    Ok(ids) => ids,
                    Err(e) => return Err(self.error("group_append_failed", format!("{e:?}"))),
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
        Ok(())
    }

    // ---- 2. caller-supplied fold ---------------------------------------

    /// An absent or null `fold` means "the caller asks for no fold here".
    /// A refused fold is NOT a failed turn: the appends above already hold,
    /// the committed projection is still valid, so the caller gets the
    /// current projection plus a warning naming the exact fault. Nothing is
    /// rolled back and nothing is silently degraded.
    fn fold_from_request(&mut self, req: &Value, t: u64) -> Option<Value> {
        let spec = req.get("fold")?;
        if spec.is_null() {
            return None;
        }
        match self.apply_fold(spec) {
            Ok(()) => None,
            Err(e) => {
                eprintln!("turn {t}: ERROR fold_refused: {e}");
                Some(json!({"kind": "fold_refused", "detail": e}))
            }
        }
    }

    // ---- 3. render -----------------------------------------------------

    fn render_projected(&self) -> Result<(Vec<Value>, usize), Value> {
        let rendered = match self.host.kernel.render(&self.host.history) {
            Ok(r) => r,
            Err(e) => return Err(self.error("render_failed", format!("{e:?}"))),
        };
        let mut summary_items = 0usize;
        let mut out: Vec<Value> = Vec::with_capacity(rendered.len());
        for r in rendered {
            match r {
                Rendered::Message { msg, .. } => out.push(self.render_message(msg)),
                Rendered::Summary { block, summary, covers, first_seq } => {
                    summary_items += 1;
                    out.push(render_summary(block, &summary, &covers, first_seq));
                }
            }
        }
        Ok((out, summary_items))
    }

    /// A retained message is re-emitted as the ORIGINAL item, so ids and types
    /// stay exactly as the caller sent them.
    fn render_message(&self, msg: MsgId) -> Value {
        let item = self.meta.get(&msg).cloned().unwrap_or(Item {
            role: "unknown".to_string(),
            text: String::new(),
            raw: None,
        });
        match item.raw {
            Some(raw) => json!({"role":"raw","msg":msg.0,"raw":raw,"text":item.text}),
            None => json!({"role":item.role,"msg":msg.0,"text":item.text}),
        }
    }

    // ---- 4. every reference taken at fold time must still validate ------

    fn validate_refs(&self) -> Result<usize, Value> {
        let mut ok = 0usize;
        let mut failed: Vec<String> = Vec::new();
        for r in &self.refs {
            match self.host.kernel.validate_ref(&self.host.history, r) {
                Ok(()) => ok += 1,
                Err(e) => failed.push(format!("msg={} seq={}: {e:?}", r.id.0, r.seq.0)),
            }
        }
        if !failed.is_empty() {
            return Err(self.error("ref_invalid", failed.join("; ")));
        }
        Ok(ok)
    }

    // ---- 5. report ------------------------------------------------------

    fn stats_json(&self, view: &TurnView) -> Value {
        let history_chars: usize = self.host.history.items().iter().map(|m| m.content.chars().count()).sum();
        let projection_chars: usize = view.out.iter().filter_map(|v| v.get("text")).filter_map(Value::as_str).map(|s| s.chars().count()).sum();
        let state = self.host.kernel.state();
        json!({
            "turn": view.t,
            "input_len": view.incoming.len(),
            "input_chars": view.input_chars,
            "appended": view.appended,
            "history_len": self.host.history.len(),
            "history_chars": history_chars,
            "projection_len": view.out.len(),
            "projection_chars": projection_chars,
            "summary_items": view.summary_items,
            "blocks": self.blocks.iter().map(|b| b.0).collect::<Vec<u64>>(),
            "refs_validated": view.refs_ok,
            "refs_failed": 0,
            "epoch": state.epoch.0,
            "history_rev": state.history_rev.0,
            "kernel_rev": state.kernel_rev.0,
            "commit_rev": state.commit_rev.0,
        })
    }

    fn log_turn(&self, view: &TurnView) {
        let history_chars: usize = self.host.history.items().iter().map(|m| m.content.chars().count()).sum();
        let projection_chars: usize = view.out.iter().filter_map(|v| v.get("text")).filter_map(Value::as_str).map(|s| s.chars().count()).sum();
        let state = self.host.kernel.state();
        eprintln!(
            "turn {}: input={} items/{} chars appended={} history={} items/{} chars projection={} items/{} chars (summaries={}) blocks={:?} refs={}/{} valid epoch={} hist_rev={} kernel_rev={} commit_rev={}",
            view.t,
            view.incoming.len(),
            view.input_chars,
            view.appended,
            self.host.history.len(),
            history_chars,
            view.out.len(),
            projection_chars,
            view.summary_items,
            self.blocks.iter().map(|b| b.0).collect::<Vec<u64>>(),
            view.refs_ok,
            self.refs.len(),
            state.epoch.0,
            state.history_rev.0,
            state.kernel_rev.0,
            state.commit_rev.0,
        );
    }

    fn report(&self, view: TurnView, warning: Option<Value>) -> Value {
        self.log_turn(&view);
        let stats = self.stats_json(&view);
        let mut resp = json!({
            "type": "projection",
            "messages": view.out,
            "msg_ids": self.host.history.items().iter().map(|m| m.id.0).collect::<Vec<u64>>(),
            "stats": stats,
        });
        if let Some(w) = warning {
            resp["warning"] = w;
        }
        resp
    }

    // ---- fold planning and commit ---------------------------------------

    /// Plan, prepare and accept one explicit range fold. Nothing is committed
    /// unless the kernel accepts; a rejection is returned verbatim to the caller.
    fn apply_fold(&mut self, spec: &Value) -> Result<(), String> {
        let (first_n, summary) = fold_request(spec, self.host.history.len())?;
        let (view_id, refs) = self.snapshot_view()?;
        let def = self.proposal_for(view_id, &refs, first_n, &summary);
        let prepared = self.host.kernel.prepare(&self.host.history, def).map_err(|f| format!("prepare refused: {f:?}"))?;
        let (outcome, commit_rev) = self.host.accept(&prepared).map_err(|e| format!("accept refused: {e:?}"))?;
        let blocks = committed_blocks(outcome)?;
        self.record_fold(&blocks, first_n, &summary, commit_rev);
        self.refs = refs;
        Ok(())
    }

    /// Take one view of the whole history and a reference for every position in
    /// it. These are the references a later turn must still be able to validate.
    fn snapshot_view(&mut self) -> Result<(ViewId, Vec<MsgRef>), String> {
        let len = self.host.history.len();
        let view_id = self.host.kernel.issue_view(&self.host.history).map_err(|e| format!("issue_view: {e:?}"))?;
        let refs: Vec<MsgRef> = (0..len)
            .map(|i| self.host.kernel.view(view_id).and_then(|v| v.msg_ref_at(i)))
            .collect::<Option<Vec<MsgRef>>>()
            .ok_or("issued view returned fewer refs than history items")?;
        Ok((view_id, refs))
    }

    /// The split itself: one range fold over the first `first_n` items, with the
    /// covered messages marked `cover` and everything else `retain`.
    fn proposal_for(&self, view_id: ViewId, refs: &[MsgRef], first_n: usize, summary: &str) -> ProposalDef {
        let op = Op::FoldRange {
            range: FoldRange { start: refs[0].clone().into(), end: refs[first_n - 1].clone().into() },
            children: vec![],
            summary: summary.to_string(),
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
        ProposalDef { id: ProposalId(self.proposal), base_view: view_id, ops: vec![op], dispositions }
    }

    /// Book-keeping and the audit line for an accepted fold.
    fn record_fold(&mut self, blocks: &[BlockId], first_n: usize, summary: &str, commit_rev: Option<CommitRev>) {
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
    }
}

impl Svc {
    // ---- lifecycle: restore, refold, unfold ---------------------------

    /// Carry one lifecycle request to the kernel and report the projection it left
    /// behind. The projection is rendered after the transition, so the caller sees
    /// what the model would see on the next turn rather than what it saw before.
    ///
    /// Deterministic replay holds here too: a restore/refold/unfold is not a
    /// question, it is an instruction, so an identical body must not be carried
    /// out twice. The kernel cannot catch that for us — each request is planned
    /// under a fresh `ProposalId`, so the second one is a *different* proposal
    /// naming the same work. Replay belongs to the host, which is the only party
    /// that knows the retry and the original are the same instruction.
    fn lifecycle(&mut self, req: &Value) -> Value {
        let key = lifecycle_key(req);
        if let Some((k, cached)) = &self.last_lifecycle {
            if *k == key {
                self.turn += 1;
                eprintln!("turn {}: REPLAY identical lifecycle body -> cached answer, kernel untouched", self.turn);
                return cached.clone();
            }
        }
        self.turn += 1;
        let resp = self.lifecycle_inner(req);
        if resp.get("type").and_then(Value::as_str) == Some("lifecycle")
            && resp.get("committed").and_then(Value::as_bool) == Some(true)
        {
            self.last_lifecycle = Some((key, resp.clone()));
            // The mirror image of the turn side: a lifecycle answer embeds the
            // projection this transition produced, so a turn body cached before the
            // transition is a picture of a conversation the kernel has moved on
            // from. Replaying it would report a projection the kernel no longer
            // holds — a refolded summary the block no longer carries, or a summary
            // over a block that has since been unfolded.
            self.last = None;
        }
        resp
    }

    fn lifecycle_inner(&mut self, req: &Value) -> Value {
        let block = req.get("block").and_then(Value::as_u64).unwrap_or(0);
        let (prepared, refs) = match self.lifecycle_plan(req) {
            Ok(v) => v,
            Err(e) => return e,
        };
        // A restore is the host's statement that the material behind the summary was
        // shown. Read it *before* the commit, and refuse to commit at all if it cannot
        // be read: a `restored` flag the host never earned is a licence to refold text
        // no model ever saw. This is a host guarantee — the kernel records eligibility,
        // it cannot audit what was displayed.
        let exposed = if req.get("action").and_then(Value::as_str) == Some("restore") {
            match self.expose(BlockId(block)) {
                Ok(v) => Some(v),
                Err(e) => return e,
            }
        } else {
            None
        };
        let (outcome, commit_rev) = match self.host.accept(&prepared) {
            Ok(v) => v,
            Err(e) => return self.error("accept_refused", format!("{e:?}")),
        };
        self.proposal += 1;
        self.refs = refs;
        eprintln!(
            "turn {}: LIFECYCLE action={:?} block={} committed={} commit_rev={:?}",
            self.turn - 1,
            req.get("action").and_then(Value::as_str),
            block,
            matches!(outcome, AcceptOutcome::Committed { .. }),
            commit_rev.map(|c| c.0)
        );
        self.lifecycle_report(req, block, outcome, commit_rev, exposed)
    }

    /// The material a block's summary replaced, as the host will hand it to the model.
    ///
    /// Full depth, not one tier: a parent that consumed a child still stands for the
    /// child's messages, and a summary line naming the child is not the material the
    /// child stands for. Refolding over text nobody was shown is exactly what the
    /// restore flag is supposed to prevent, so the exposure has to reach the leaves.
    fn expose(&self, block: BlockId) -> Result<Value, Value> {
        let retrieved = retrieval::block(&self.host.kernel, &self.host.history, block, Depth::Full)
            .ok_or_else(|| self.error("restore_without_material", format!("block {} has no retrievable material", block.0)))?;
        Ok(json!({
            "block": retrieved.block.0,
            "tier": retrieved.tier,
            "lines": retrieved.lines,
            "covers": retrieved.covers.iter().map(|m| m.0).collect::<Vec<u64>>(),
            "text": retrieved.text(),
        }))
    }

    /// Everything up to the commit: the op the request names, the view it was
    /// prepared against, and the plan the kernel validated.
    fn lifecycle_plan(&mut self, req: &Value) -> Result<(Prepared, Vec<MsgRef>), Value> {
        let op = self.lifecycle_op(req).map_err(|e| self.error("bad_lifecycle", e))?;
        let dispositions: Vec<Disposition> =
            self.host.history.items().iter().map(|m| Disposition::carry(m.id)).collect();
        let (view_id, refs) = self.snapshot_view().map_err(|e| self.error("view_failed", e))?;
        let def = ProposalDef { id: ProposalId(self.proposal), base_view: view_id, ops: vec![op], dispositions };
        let prepared = self
            .host
            .kernel
            .prepare(&self.host.history, def)
            .map_err(|f| self.error("prepare_refused", format!("{f:?}")))?;
        Ok((prepared, refs))
    }

    fn lifecycle_report(&self, req: &Value, block: u64, outcome: AcceptOutcome, commit_rev: Option<CommitRev>, exposed: Option<Value>) -> Value {
        let status = self
            .host
            .kernel
            .state()
            .blocks
            .get(&BlockId(block))
            .map(|b| format!("{:?}", b.status))
            .unwrap_or_else(|| "unknown".to_string());
        let (messages, summary_items) = match self.render_projected() {
            Ok(v) => v,
            Err(e) => return e,
        };
        let mut resp = json!({
            "type": "lifecycle",
            "action": req.get("action"),
            "block": block,
            "status": status,
            "committed": matches!(outcome, AcceptOutcome::Committed { .. }),
            "messages": messages,
            "stats": {"summary_items": summary_items, "commit_rev": commit_rev.map(|c| c.0)},
        });
        if let Some(material) = exposed {
            resp["exposed"] = material;
        }
        resp
    }

    /// Turn a `{"type":"lifecycle"}` request into the kernel op it names. The
    /// request may only name a block the kernel currently holds live; resolving the
    /// reference here is what makes a stale block id an error rather than a guess.
    fn lifecycle_op(&self, req: &Value) -> Result<Op, String> {
        let block = req.get("block").and_then(Value::as_u64).map(BlockId).ok_or("block is required")?;
        let r = self
            .host
            .kernel
            .block_ref(block)
            .ok_or_else(|| format!("block {} is not live in this epoch", block.0))?;
        match req.get("action").and_then(Value::as_str) {
            Some("restore") => Ok(Op::Restore { block: r }),
            Some("unfold") => Ok(Op::Unfold { block: r }),
            Some("refold") => {
                let summary = req.get("summary").and_then(Value::as_str).ok_or("refold needs a summary")?;
                let tier = req.get("tier").and_then(Value::as_u64).map(|t| t as u8);
                Ok(Op::Refold { block: r, summary: summary.to_string(), tier })
            }
            other => Err(format!("unknown action {other:?}")),
        }
    }
}

/// A projected block is what the caller will see in place of the folded span;
/// the summary carries its block id and the messages it covers.
fn render_summary(block: BlockId, summary: &str, covers: &[MsgId], first_seq: folder_core::Seq) -> Value {
    json!({
        "role": "user",
        "text": format!("[acp projected summary block {}] {}", block.0, summary),
        "summary": true,
        "block": block.0,
        "first_seq": first_seq.0,
        "covers": covers.iter().map(|m| m.0).collect::<Vec<u64>>(),
    })
}

/// Write one response line and flush, so a caller blocked on stdout sees it.
fn write_response(resp: &Value) {
    println!("{}", serde_json::to_string(resp).unwrap());
    io::stdout().flush().ok();
}

impl Svc {
    /// Handle one NDJSON line. `true` means the caller asked for shutdown.
    fn handle_line(&mut self, line: &str) -> bool {
        let line = line.trim();
        if line.is_empty() {
            return false;
        }
        if line == "{\"type\":\"shutdown\"}" {
            return true;
        }
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                let resp = self.error("bad_json", format!("{e}"));
                write_response(&resp);
                return false;
            }
        };
        let resp = self.dispatch(&req);
        write_response(&resp);
        false
    }

    fn dispatch(&mut self, req: &Value) -> Value {
        match req.get("type").and_then(Value::as_str) {
            Some("turn") => self.turn(req),
            Some("lifecycle") => self.lifecycle(req),
            Some("ping") => json!({"type":"pong"}),
            Some(other) => self.error("unknown_request", format!("type {other:?}")),
            None => self.error("unknown_request", "request has no type".to_string()),
        }
    }
}

fn main() {
    let stdin = io::stdin();
    let mut svc = Svc::new();
    for line in stdin.lock().lines() {
        let done = match line {
            Ok(l) => svc.handle_line(&l),
            Err(_) => true,
        };
        if done {
            break;
        }
    }
}
