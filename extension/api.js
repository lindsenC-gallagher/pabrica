// The only methods this extension calls. pabrica's endpoint has the same list and refuses the
// rest; window-only, app.* and secret.* methods are never on it.
export const METHODS = new Set([
  'version', 'board.get', 'row.get', 'pr.get', 'pr.diff', 'pr.findings', 'pr.page', 'pr.skill',
  'workitem.get', 'workitem.checks', 'workitem.fix', 'inbox.get', 'robot.jobs',
  'chat.for', 'chat.get', 'chat.send',
]);

export async function settings() {
  const s = await chrome.storage.local.get({ port: 47831, secret: '', tfsHost: '' });
  return { port: Number(s.port) || 47831, secret: String(s.secret || ''), tfsHost: String(s.tfsHost || '') };
}

/** One call to pabrica. Throws with pabrica's message when it says no. */
export async function call(method, params = {}) {
  if (!METHODS.has(method) || method.startsWith('app.') || method.startsWith('secret.')) {
    throw new Error(`pabrica's extension does not call ${method}`);
  }
  const { port, secret } = await settings();
  if (!secret) throw new Error('Paste pabrica\'s extension secret in the options page first.');
  const res = await fetch(`http://127.0.0.1:${port}/api`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-pabrica-secret': secret },
    body: JSON.stringify({ method, params }),
  });
  const body = await res.json().catch(() => ({ ok: false, error: { message: `HTTP ${res.status}` } }));
  if (!body.ok) throw new Error(body.error?.message ?? `HTTP ${res.status}`);
  return body.result;
}

export async function pageUrl(token) {
  const { port } = await settings();
  return /^[0-9a-f]{32}$/.test(token) ? `http://127.0.0.1:${port}/page/${token}` : null;
}
