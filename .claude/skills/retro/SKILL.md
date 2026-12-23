---
name: retro
description: Look through this repo's past Claude Code sessions for things the user corrected two or more times, and propose a short rule for each in docs/AGENTS.md. Saves only the rules the user agrees to. USE WHEN the user says "/retro", "run a retro", "what do I keep correcting", "you keep getting this wrong", "learn from my corrections", or "write notes on what I have told you before".
---

# Retro: turn repeated corrections into rules

You end with a short list of proposed rules. The user picks, and only those are saved.

## 1. List what the user typed

```sh
node .claude/skills/retro/typed-messages.mjs > "<scratchpad>/typed.txt"
```

- Add `--since 2026-12-23` to skip what an earlier retro covered.
- The script leaves out tool results, agent reports and notifications. It cuts long pastes at 700 characters.
- Read its output, in parts if it is long. Never open the session files whole: some are over 20 MB.
- It sees only sessions run from this folder on this PC. Messages typed to agents inside pabrica are not there.

## 2. Group the corrections

A correction says that something was done wrong, was left out, or has been asked for before. A plain feature request is not one, unless it asks again for something that should have been there.

1. Group by the cause, not by the page. "No key for sign in" and "no key for these buttons" are one group.
2. Count occasions. Two messages about the same thing within minutes are one.
3. Keep groups with two or more.
4. If a later message changes the user's mind, the newest one wins.
5. For each, note what was wrong, what the user wants, how many times, the dates and a short quote.

If a message is unclear, read the lines around it in that session with `grep -n`. Don't guess what a screenshot showed.

## 3. Check what is already written

Search `docs/AGENTS.md`, `docs/DECISIONS.md`, `docs/specs/`, every `CLAUDE.md` that loads here, and this project's memory folder (`~/.claude/projects/<project>/memory/`). Search the tests too.

| Found | Propose |
|---|---|
| Nothing | A new rule |
| A rule, and it was broken after it was written | Clearer words in the same place, or a test or check that fails when it is broken. Never a second copy |
| A rule, and no correction since | Nothing. List it as settled |
| A fix in the code, with a test | Nothing. List it as settled |

Compare dates: a correction from before the rule doesn't show that the rule failed.

## 4. Show the proposal and wait

Order by how often it happened. For each rule show:

- the rule in one line, then the reason in one line
- how many times, the dates, and one short quote
- where it goes, and whether it is new, a rewording or a test

Then ask which to save. Save nothing before the user answers. If you are a subagent, put the proposal in a scratchpad file and hand back its path.

## 5. Save what the user agreed to

Rules go in `docs/AGENTS.md`, under `## What I keep correcting`. It is the one file in the repo that says to read it before changing anything, and agent briefs start with it. Rules in the memory folder reach only this PC, and rules in `DECISIONS.md` are lost among long rows.

Write each as two lines:

```markdown
- **Give every action a key, and show it on the button.**
  Why: the user works by keyboard and has asked for missing keys on page after page.
```

- Plain words, no history, no quotes, no dates.
- Keep the section under 15 rules. Merge or drop one before you add a sixteenth.
- **No work data in the repo.** Leave out PR titles, work item numbers, people's names, internal addresses, tokens and customer data. The quotes stay in the chat.
- If the user picked a test instead of a rule, write the test and check that it fails without the fix.

Commit `docs/AGENTS.md` and any test, by path.
