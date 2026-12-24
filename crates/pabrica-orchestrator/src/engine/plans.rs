//! `workitem.change`: one plan for all the work items, one yes, and exactly that plan runs.

use pabrica_integrations::WorkItemFields;

use super::outside::quoted_lines;
use super::*;

/// Who waits for the answer.
pub(super) enum PlanFor {
    /// A call: my yes writes, and the reply says how it went.
    Call(ReplyTx),
    /// Claude's permission request in a chat, which can wait as long as I read. My yes lets its
    /// call through, and the call writes.
    Chat { chat: ChatId, request: String },
}

pub(super) struct PlanAsk {
    who: String,
    items: Vec<WorkItemChange>,
    /// The disclaimer under each comment that Claude wrote.
    footer: String,
    /// The plan I said yes to.
    approved: Option<String>,
    to: PlanFor,
}

/// Plans that wait for me at once.
const MAX_PLANS: usize = 3;

impl Core {
    /// Claude in a chat asks to run `workitem.change`: I see the plan before its command starts.
    pub(super) fn plan_for_chat(
        &mut self,
        chat: ChatId,
        request: String,
        params: &serde_json::Value,
    ) {
        let asked = Command::from_method("workitem.change", params.clone())
            .map_err(|e| e.message)
            .and_then(|c| match check_params(&c) {
                Ok(()) => Ok(c),
                Err(e) => Err(e.message),
            });
        self.chats.plan_started(&chat, &request, params);
        match asked {
            Ok(Command::WorkItemChange { items }) => self.read_plan(PlanAsk {
                who: "Ask Claude".into(),
                items,
                footer: self.chats.footer.clone(),
                approved: None,
                to: PlanFor::Chat { chat, request },
            }),
            Ok(_) => {}
            Err(why) => self.chats.plan_refused(&chat, &request, why),
        }
    }

    pub(super) fn change_work_items(
        &mut self,
        items: Vec<WorkItemChange>,
        chat: Option<ChatId>,
        mine: bool,
        reply: ReplyTx,
    ) {
        let (who, footer) = match (&chat, mine) {
            (Some(_), _) => ("Ask Claude", self.chats.footer.clone()),
            (None, true) => ("pabrica", String::new()),
            (None, false) => ("An API client", String::new()),
        };
        let approved = chat.and_then(|c| self.chats.take_plan(&c, &items));
        self.read_plan(PlanAsk {
            who: who.into(),
            approved,
            items,
            footer,
            to: PlanFor::Call(reply),
        });
    }

    /// Reads every work item now, so the plan has the values it would replace.
    fn read_plan(&mut self, ask: PlanAsk) {
        if ask.approved.is_none() && self.plans.len() >= MAX_PLANS {
            let why = "too many plans wait for the user already; wait for an answer first";
            return self.plan_failed(ask, EngineError::new(ErrorCode::Rule, why));
        }
        let mut hosts = Vec::with_capacity(ask.items.len());
        for i in &ask.items {
            let Some(p) = self.provider(&i.wi.provider) else {
                let e = EngineError::not_found(format!("provider {}", i.wi.provider));
                return self.plan_failed(ask, e);
            };
            hosts.push(p);
        }
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let reads = hosts.iter().zip(&ask.items).map(|(p, i)| async move {
                let r = p.work_item_fields(&i.wi).await;
                r.map_err(|e| {
                    let why = format!("could not read work item {}: {e}", i.wi.id);
                    EngineError::new(ErrorCode::Remote, why)
                })
            });
            let read = futures::future::join_all(reads).await;
            let read = read.into_iter().collect::<Result<Vec<_>, _>>();
            let _ = tx.send(Internal::PlanRead(Box::new((ask, read))));
        });
    }

    /// Runs the plan if it is the one I said yes to, else asks me.
    pub(super) fn plan_read(
        &mut self,
        ask: PlanAsk,
        read: Result<Vec<WorkItemFields>, EngineError>,
        now: Timestamp,
    ) {
        if self.plan_is_over(&ask) {
            return;
        }
        let now_has = match read {
            Ok(r) => r,
            Err(e) => return self.plan_failed(ask, e),
        };
        let Some(plan) = plan_text(&ask, &now_has) else {
            let why = "nothing to change: the work items have these values already";
            return self.plan_failed(ask, EngineError::new(ErrorCode::Rule, why));
        };
        if ask.approved.as_ref() == Some(&plan) {
            return self.run_plan(ask, now_has);
        }
        let id = NotificationId::new().0;
        let again = match ask.approved {
            Some(_) => "\nA work item changed after you said yes, so this is a new plan.",
            None => "",
        };
        let n = ask.items.len();
        let s = if n == 1 { "" } else { "s" };
        self.bus.publish(Event::ConfirmRequest {
            id: id.clone(),
            title: format!("{} wants to change {n} work item{s}{again}{plan}", ask.who),
            command: Box::new(Command::WorkItemChange {
                items: ask.items.clone(),
            }),
            per_connection: false,
            mine: false,
        });
        let approved = Some(plan);
        self.plans.insert(id, (PlanAsk { approved, ..ask }, now));
    }

    /// My answer on plan `id`.
    pub(super) fn plan_answered(&mut self, id: &str, allow: bool) {
        let Some((ask, _)) = self.plans.remove(id) else {
            return;
        };
        if !allow {
            let why = "The user denied this plan. Do not retry it.";
            return self.plan_failed(ask, EngineError::new(ErrorCode::Denied, why));
        }
        match ask.to {
            PlanFor::Call(_) => self.read_plan(ask),
            PlanFor::Chat { chat, request } => {
                let plan = ask.approved.unwrap_or_default();
                self.chats.plan_allowed(&chat, &request, ask.items, plan);
            }
        }
    }

    fn plan_failed(&mut self, ask: PlanAsk, e: EngineError) {
        match ask.to {
            PlanFor::Call(reply) => {
                let _ = reply.send(Err(e));
            }
            PlanFor::Chat { chat, request } => self.chats.plan_refused(&chat, &request, e.message),
        }
    }

    /// The chat stopped, so nobody waits for this plan.
    fn plan_is_over(&self, ask: &PlanAsk) -> bool {
        match &ask.to {
            PlanFor::Chat { chat, request } => !self.chats.plans_wait(chat, request),
            PlanFor::Call(_) => false,
        }
    }

    /// Ends the questions of stopped chats, and of calls that waited too long.
    pub(super) fn end_plans(&mut self, now: Timestamp) {
        let cutoff = now - chrono::Duration::minutes(10);
        let all = self.plans.iter();
        let over: Vec<(String, &str)> = all
            .filter_map(|(id, (ask, asked))| match ask.to {
                _ if self.plan_is_over(ask) => {
                    Some((id.clone(), "The chat stopped, so nothing was changed"))
                }
                PlanFor::Call(_) if *asked < cutoff => Some((
                    id.clone(),
                    "Nobody answered in time, so nothing was changed",
                )),
                _ => None,
            })
            .collect();
        for (id, why) in over {
            if let Some((ask, _)) = self.plans.remove(&id) {
                self.plan_failed(ask, EngineError::new(ErrorCode::Denied, why));
                let why = why.into();
                self.bus.publish(Event::ConfirmEnded { id, why });
            }
        }
    }

    /// Writes one item after the other, each only at the revision just read, and stops at the first
    /// that fails.
    fn run_plan(&mut self, ask: PlanAsk, now_has: Vec<WorkItemFields>) {
        let PlanFor::Call(reply) = ask.to else {
            return;
        };
        let mut steps = Vec::with_capacity(ask.items.len());
        for (i, has) in ask.items.into_iter().zip(now_has) {
            let Some(p) = self.provider(&i.wi.provider) else {
                let e = EngineError::not_found(format!("provider {}", i.wi.provider));
                let _ = reply.send(Err(e));
                return;
            };
            let comment = i.comment.as_deref().map(|c| with_footer(c, &ask.footer));
            let changed = |(f, v): &(String, String)| old(&has, f) != v;
            let draft = WorkItemDraft {
                fields: i.fields.into_iter().filter(changed).collect(),
                comment: comment.map(|c| pabrica_integrations::markdown_to_html(&c)),
            };
            steps.push((p, i.wi, has.rev, draft));
        }
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let ids: Vec<u64> = steps.iter().map(|(_, wi, ..)| wi.id).collect();
            for (n, (p, wi, rev, draft)) in steps.into_iter().enumerate() {
                let same = draft.fields.is_empty() && draft.comment.is_none();
                if !same && let Err(e) = p.change_work_item(&wi, rev, &draft).await {
                    let why = stopped_at(&ids, n, &e.to_string());
                    let _ = reply.send(Err(EngineError::new(ErrorCode::Remote, why)));
                    return;
                }
                // The window shows the new values at once.
                if let Ok(d) = p.work_item_detail(&wi, true).await {
                    let _ = tx.send(Internal::WorkItemDetail(Box::new(d)));
                }
            }
            let _ = reply.send(Ok(Reply::Ok));
        });
    }
}

/// What was changed and what was not, when the write of item `n` failed.
fn stopped_at(ids: &[u64], n: usize, error: &str) -> String {
    let list = |ids: &[u64]| match ids {
        [] => "none".to_owned(),
        ids => ids
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(", "),
    };
    format!(
        "Work item {} failed: {error}. Read it before you try again. Changed before it: {}. Not tried: {}.",
        ids[n],
        list(&ids[..n]),
        list(&ids[n + 1..])
    )
}

/// The server ignores the case of a field name, so the plan does too.
fn old<'a>(has: &'a WorkItemFields, field: &str) -> &'a str {
    let mut fields = has.fields.iter();
    let found = fields.find(|(f, _)| f.eq_ignore_ascii_case(field));
    found.map_or("", |(_, v)| v)
}

/// Every work item with its number and title, each field with its old and new value, and each
/// comment, all in full. `None` when nothing would change.
fn plan_text(ask: &PlanAsk, now_has: &[WorkItemFields]) -> Option<String> {
    let short = |s: &str| !s.contains('\n') && s.chars().count() <= 100;
    let mut any = false;
    let mut out = String::new();
    for (i, has) in ask.items.iter().zip(now_has) {
        let title = spell_hidden(old(has, "System.Title")).replace('\n', " ");
        out += &format!("\n\n{} \"{title}\"", i.wi.id);
        for (f, new) in &i.fields {
            let (was, new) = (spell_hidden(old(has, f)), spell_hidden(new));
            out += &match was == new {
                true => format!("\n{f} is already \"{}\"", new.replace('\n', " ")),
                false if short(&was) && short(&new) => format!("\n{f}: \"{was}\" -> \"{new}\""),
                false => format!(
                    "\n{f} is now:\n{}\nand becomes:\n{}",
                    quoted_lines(&was),
                    quoted_lines(&new)
                ),
            };
            any |= was != new;
        }
        if let Some(c) = &i.comment {
            let c = spell_hidden(&with_footer(c, &ask.footer));
            out += &format!("\nNew comment:\n{}", quoted_lines(&c));
            any = true;
        }
    }
    any.then_some(out)
}
