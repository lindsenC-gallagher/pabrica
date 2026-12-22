// The service worker is the only part that talks to pabrica: pages never see the secret.
import { call, pageUrl, settings } from './api.js';

chrome.runtime.onMessage.addListener((msg, sender, reply) => {
  // Only this extension's own pages and content scripts.
  if (sender.id !== chrome.runtime.id || msg?.type !== 'pabrica') return false;
  (async () => {
    const result = await call(msg.method, msg.params ?? {});
    if (msg.method === 'pr.page' && result?.token) result.url = await pageUrl(result.token);
    return result;
  })()
    .then((result) => reply({ ok: true, result }))
    .catch((e) => reply({ ok: false, error: String(e.message ?? e) }));
  return true;
});

// TFS runs on your own server, so its page script is registered for the host you allowed.
async function registerTfs() {
  const { tfsHost } = await settings();
  await chrome.scripting.unregisterContentScripts({ ids: ['tfs'] }).catch(() => {});
  if (!tfsHost) return;
  const origin = new URL(tfsHost).origin;
  if (!(await chrome.permissions.contains({ origins: [`${origin}/*`] }))) return;
  await chrome.scripting.registerContentScripts([{
    id: 'tfs', matches: [`${origin}/*`], js: ['content/ui.js', 'content/tfs.js'], css: ['content/style.css'], runAt: 'document_idle',
  }]);
}

chrome.runtime.onInstalled.addListener(registerTfs);
chrome.runtime.onStartup.addListener(registerTfs);
chrome.storage.onChanged.addListener((c) => { if (c.tfsHost) registerTfs(); });
