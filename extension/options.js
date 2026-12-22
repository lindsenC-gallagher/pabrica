import { call, settings } from './api.js';

const $ = (id) => document.getElementById(id);
$('origin').textContent = `chrome-extension://${chrome.runtime.id}`;
settings().then((s) => { $('port').value = s.port; $('secret').value = s.secret; $('tfsHost').value = s.tfsHost; });

$('save').addEventListener('click', async () => {
  const tfsHost = $('tfsHost').value.trim();
  // TFS is on your own server, so the extension asks for that one site only.
  if (tfsHost && !(await chrome.permissions.request({ origins: [`${new URL(tfsHost).origin}/*`] }))) {
    $('msg').textContent = 'TFS access was not given.';
    return;
  }
  await chrome.storage.local.set({ port: Number($('port').value) || 47831, secret: $('secret').value.trim(), tfsHost });
  $('msg').textContent = 'Saved.';
});

$('test').addEventListener('click', () => {
  call('version')
    .then((v) => { $('msg').textContent = `Connected to pabrica ${typeof v === 'string' ? v : JSON.stringify(v)}.`; })
    .catch((e) => { $('msg').textContent = e.message; });
});
