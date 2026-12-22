// Shared by the page scripts: ask the service worker, and build the pabrica panel.
// Text from pages and from pabrica always goes in as textContent, never as HTML.
window.pabrica = {
  ask(method, params = {}) {
    return new Promise((resolve, reject) => {
      chrome.runtime.sendMessage({ type: 'pabrica', method, params }, (r) => {
        if (chrome.runtime.lastError) return reject(new Error(chrome.runtime.lastError.message));
        return r?.ok ? resolve(r.result) : reject(new Error(r?.error ?? 'No answer from pabrica'));
      });
    });
  },

  el(tag, props = {}, ...kids) {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(props)) {
      if (k === 'on') for (const [ev, fn] of Object.entries(v)) e.addEventListener(ev, fn);
      else if (k === 'text') e.textContent = v;
      else e.setAttribute(k, v);
    }
    for (const k of kids) if (k) e.append(k);
    return e;
  },

  panel(id, title) {
    document.getElementById(id)?.remove();
    const body = this.el('div', { class: 'pabrica-body' });
    const box = this.el('section', { id, class: 'pabrica-panel' }, this.el('h3', { text: title }), body);
    document.body.append(box);
    return body;
  },

  button(label, onClick) {
    const b = this.el('button', { class: 'pabrica-btn', type: 'button', text: label });
    b.addEventListener('click', async () => {
      b.disabled = true;
      try { await onClick(); } catch (e) { this.note(b.parentElement, e.message, true); } finally { b.disabled = false; }
    });
    return b;
  },

  note(where, text, bad = false) {
    const n = this.el('p', { class: bad ? 'pabrica-note pabrica-bad' : 'pabrica-note', text });
    where.prepend(n);
    setTimeout(() => n.remove(), 8000);
  },
};
