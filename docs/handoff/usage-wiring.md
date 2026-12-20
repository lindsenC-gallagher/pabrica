# Usage wiring for the orchestrator (U3) (applied 2026-12-17)

The usage agent built everything outside `pabrica-orchestrator`. Apply this to make the Settings → Usage section show real numbers. Until then it shows "This engine does not record usage yet."

1. **`app.rs`**: `let (usage_tx, usage_rx) = flume::unbounded();`, build the driver with `ClaudeDriver::locate(..).map(|d| d.with_usage_sink(usage_tx))`, and pass `usage: Some(usage_rx)` in `EngineDeps`.
2. **`engine.rs`**:
   - Add `pub usage: Option<flume::Receiver<pabrica_agents::TurnUsage>>` to `EngineDeps` (test helpers pass `None`).
   - In `Engine::start`, spawn a task forwarding each message as `Internal::Usage(u)`.
   - In the loop: `Internal::Usage(u) => crate::usage::record(&mut self.state, &self.chats, u, now)`.
   - In `command()`: `UsageSummary { range } => crate::usage::summary(&self.deps.store, &self.state, range, now).await`.
3. **New `usage.rs`**:
   - `record`: find `state.session(&u.session)`. If found, use its task's row and agent, operation `operation_of(task.kind)`. Else find the chat whose `detail.chat.session == u.session`, operation `CHAT_OPERATION`. Push one `Change::Usage(UsageRecord { .. })` per model to `state.out.changes`, then `Event::changed(Topic::Usage, vec![])`.
   - `summary`: `offset = *chrono::Local::now().offset()`; load `store.usage(range.start(now, offset))`; run `summarize_usage`; replace each `by_row` label with the row title from `state.row(..)`.
4. **`persist.rs`**: add `Change::Usage(UsageRecord)` and `async fn usage(&self, since: Option<Timestamp>) -> Result<Vec<UsageRecord>, PersistError>`. `MemoryStore` keeps a `Vec` filtered by `at`.
5. **`sqlite.rs`**: `Change::Usage(r) => s.add_usage(r)`; `usage` calls `s.usage_since(since)`.
6. **Test**: replay `crates/pabrica-agents/tests/fixtures/opus_bash_turn.ndjson` through a sink, then check `usage.summary` shows 0.1295206 under operation `develop`.
