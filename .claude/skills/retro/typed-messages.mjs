// Prints what the user typed in this repo's past main sessions, oldest first, one message a line. Reads only.
//   node typed-messages.mjs [--since 2026-12-01]
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

const MAX = 700; // Longer messages are mostly pasted logs.
const at = process.argv.indexOf('--since');
const since = at > 0 ? process.argv[at + 1] : '';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../..');
const dir = path.join(os.homedir(), '.claude', 'projects', repo.replace(/[^A-Za-z0-9]/g, '-'));

const textOf = (c) =>
  typeof c === 'string' ? c : (c ?? []).filter((p) => p.type === 'text').map((p) => p.text).join(' ');

/** The text if a person typed this entry, else undefined. */
function typed(e) {
  if (e.isSidechain || e.isMeta || e.isCompactSummary) return;
  if (e.type === 'user' && e.origin?.kind === 'human') return textOf(e.message?.content);
  // Typed while Claude was busy. Messages from other agents are queued the same way.
  const a = e.attachment;
  if (a?.type !== 'queued_command' || a.commandMode !== 'prompt') return;
  if ((a.origin?.kind ?? 'human') !== 'human' || a.isMeta) return;
  return textOf(a.prompt);
}

const seen = new Set();
const out = [];
for (const file of fs.readdirSync(dir).filter((f) => f.endsWith('.jsonl'))) {
  for await (const line of readline.createInterface({ input: fs.createReadStream(path.join(dir, file)) })) {
    let e;
    try {
      e = JSON.parse(line);
    } catch {
      continue; // A session that is running can have a half-written last line.
    }
    const text = typed(e)?.replace(/\s+/g, ' ').trim();
    if (!text || /^(<|Another Claude session|\[Request interrupted)/.test(text)) continue;
    const time = e.timestamp ?? '';
    // A resumed session holds a copy of the old one.
    const key = time.slice(0, 16) + text;
    if (seen.has(key) || time < since) continue;
    seen.add(key);
    const local = new Date(time).toLocaleString('sv-SE').slice(0, 16);
    out.push([time, `${local} ${file.slice(0, 8)} | ${text.length > MAX ? `${text.slice(0, MAX)}...` : text}`]);
  }
}
out.sort((a, b) => (a[0] < b[0] ? -1 : 1));
for (const [, l] of out) console.log(l);
console.error(`${out.length} messages from ${dir}`);
