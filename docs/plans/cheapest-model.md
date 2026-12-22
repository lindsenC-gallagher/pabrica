# Cheapest model per task kind: evidence (2026-12-22)

**Result:** move the two cleanup kinds to haiku and Code review to sonnet. Keep fable for Research. PR summary can move to sonnet, but this sample showed no saving there. No default is changed yet: this is the report the later.md item asked for.

## Recommended defaults

| Kind | Today | Recommend | Why |
|---|---|---|---|
| Ready-for-review cleanup | opus | **haiku** | Right on 2 of 2, about $0.01 a run. |
| Post-merge cleanup | opus | **haiku** | Right on 2 of 2, same points as sonnet, about $0.02 a run. |
| Code review | fable | **sonnet** | Found real problems on both PRs at 29% of fable's cost. |
| PR summary | opus | **sonnet** (low confidence) | Same quality as opus, about the same cost here. Haiku got the PR's scope wrong on 2 of 3. |
| Research | fable | **keep fable** | One row only, and the test could not match the original's conditions. |
| Triage comment, Plan, Investigate | fable / opus | **no change** | No past rows in the database to test. |

## How it was run

- **Sample:** the database holds 17 sessions in all. Only 6 have usable output: 3 PR summaries (opus), 2 code reviews (fable) and 1 research turn (fable). No triage, cleanup, plan or investigate task has ever run.
- **Prompts:** the exact first prompt of each original, from the Claude session files. The system rules came from `system_rules`, plus the review-folder brief for PR rows.
- **Folder:** a scratch clone of cc-workspaces at the commit the original saw, with the same `.pabrica-review` diff.
- **Flags:** `claude -p --permission-mode default --strict-mcp-config --safe-mode`. PR rows also got `--restricted --tools Read,Grep,Glob,Bash`. Edit, Write, NotebookEdit, `gh` and `git push` were blocked.
- **Safety:** a stand-in `pabrica` on `PATH` passed `pr.get`, `pr.diff`, `workitem.get` and `docs` to the app. It recorded every write (`task.complete`, `task.block`, `decision.add`) to a file and sent nothing on. It also refused board reads, so no run could see the original's answer. Nothing was posted, and no scratch clone changed.
- **Cleanup:** no original exists, so I ran both kinds on PRs 1074, 1092 and 1109 and checked the answers against the PR and work item myself.
- **Runs:** 20 (10 haiku, 10 sonnet). Total cost $4.84: haiku $0.24, sonnet $4.60.

## Results by kind

### PR summary (3 rows: PR 1092, PR 1074 twice)

| Model | Rows | Verdict | Cost per run | vs opus ($0.64 to $0.82) |
|---|---|---|---|---|
| haiku | 3 | Weak | $0.03 | 4% |
| sonnet | 3 | As good as opus | $0.40 to $1.09 | about the same |

- **Haiku** read the files well but misjudged the scope. On both PR 1074 rows it reported 37 frontend files as unrelated changes in the PR. Those files were already on main and only showed up because the stored base was stale. Opus and sonnet both spotted this.
- **Haiku** also once called `task.complete` with the summary "test" before the real one. In the app that would close the task with a junk summary.
- **Sonnet** matched opus on content and caught the stale base. It used more turns, and so cost about the same.

### Code review (2 rows: PR 1092, PR 1074)

| Model | Rows | Verdict | Cost per run | vs fable ($1.95, $1.96) |
|---|---|---|---|---|
| haiku | 2 | Useful, less exact | $0.04 | 2% |
| sonnet | 2 | Good | $0.54 to $0.60 | 29% |

- **PR 1092:** sonnet found all 4 of fable's "fix before Phase 3" points. It added one new point, which I checked and is right: T022 puts the serial check in a hook that runs before Command Centre starts. Haiku found 3 of the 4. It also flagged the stray `---` in `tasks.md` as a defect, which fable had checked and found to be house style. Haiku said "request changes" where fable said "approve with comments".
- **PR 1074:** haiku found 5 of fable's 7 points. Sonnet found mostly different ones: two README errors, both of which I checked and are right. It missed fable's top three: the 401 sign-in loop, the slow failure when Command Centre is unreachable, and the shared TOTP code.
- **Fable** still gave the deepest reviews. Sonnet is a fair trade at under a third of the cost.

### Research (1 row: T76, work item 192099)

| Model | Rows | Verdict | Cost per run | vs fable ($2.11) |
|---|---|---|---|---|
| haiku | 1 | Fair | $0.01 | 1% |
| sonnet | 1 | Good | $0.39 | 18% |

- **The test was not a fair match.** The work item has moved to Resolved since then, and `gh` was blocked. Fable's first question came from a teammate's open PR that it found with `gh`.
- **Sonnet** asked a sharp first question: the item says Resolved, but the code shows the work is not done.
- **Haiku** mostly restated the plan already in the work item's research comment, as 10 questions.

### Ready-for-review cleanup (PR 1074, PR 1092)

| Model | Rows | Verdict | Cost per run |
|---|---|---|---|
| haiku | 2 | Right | $0.01 |
| sonnet | 2 | Right | $0.13 to $0.26 |

- **Both** found the linked items were correct and that each PR covers only part of its item.
- **Sonnet** blocked to ask whether to keep the link. The brief says to block when a PR does less than its item asks. **Haiku** completed and named the narrower child Task as optional. Either answer is useful.

### Post-merge cleanup (PR 1092, PR 1109)

| Model | Rows | Verdict | Cost per run |
|---|---|---|---|
| haiku | 2 | Right | $0.01 to $0.02 |
| sonnet | 2 | Right | $0.23 to $0.32 |

- **Both** gave the work item state, said not to resolve it yet, found no open threads or TODOs, and listed the same follow-ups.

## Limits of this test

- **Permission noise:** in `-p` mode the CLI's permission check refused most `pabrica api ... - <<'EOF'` calls. The app's own permission tool allows them. The models retried or gave up, so turns and cost are a little higher than in the app for both models. I took each run's output from its last write call, sent or refused.
- **Safe mode:** `--safe-mode` kept out the repo's `CLAUDE.md` and skills. The original PR rows ran the same way. The research original did not.
- **Old prompts:** the originals used the briefs of their day. The research brief has changed since, to ask every question at once.
- **Small sample:** 2 or 3 rows per kind. Check the Usage page's cost per kind after any default changes.
