// pabrica's marks on a GitHub PR page: pills and a button on each open review thread, and counts
// on each file. Rust decides what they say (`review.rs`). The button sends a comment's number.
(() => {
  if (window.top !== window || window.__pabricaReview) return;
  if (!/*HOSTS*/.includes(location.hostname)) return;

  const MARK = 'data-pabrica-review';
  const FRESH_MS = 60000;
  const TIMEOUT_MS = 30000;

  const sheet = new CSSStyleSheet();
  sheet.replaceSync(`
    [${MARK}] { display: inline-flex; flex-wrap: wrap; align-items: center; gap: 4px; margin: 0 6px;
      font: 12px/18px system-ui, sans-serif; vertical-align: middle; }
    [${MARK}] span, [${MARK}] button { border: 1px solid var(--borderColor-default, light-dark(#d1d9e0, #3d444d));
      border-radius: 9px; padding: 0 7px; white-space: nowrap; background: transparent;
      color: var(--fgColor-muted, light-dark(#59636e, #9198a1)); font: inherit; }
    [${MARK}] button { cursor: pointer; color: var(--fgColor-accent, light-dark(#0969da, #4493f8)); }
    [${MARK}] button:hover, [${MARK}] button:focus-visible { text-decoration: underline; }
    [${MARK}] .good { color: var(--fgColor-success, light-dark(#1a7f37, #3fb950)); }
    [${MARK}] .bad { color: var(--fgColor-danger, light-dark(#d1242f, #f85149)); }`);

  /** What pabrica said about the PR at `key`. */
  let known = null;
  let asking = null;
  let quietUntil = 0;
  let nextId = 0;
  let timer = 0;

  const prKey = () => /^\/[^/]+\/[^/]+\/pull\/\d+(?=\/|$)/.exec(location.pathname)?.[0] ?? null;

  const piece = (tag, cls, text) => {
    const el = document.createElement(tag);
    el.className = cls;
    el.textContent = text;
    return el;
  };
  const button = (id, text) => {
    const b = piece('button', '', text);
    b.type = 'button';
    b.title = 'Show the thread in the PR pane, to answer or resolve it (f, then its letters)';
    b.addEventListener('click', (e) => {
      // A file's header folds the file on a click.
      e.preventDefault();
      e.stopPropagation();
      window.ipc.postMessage(JSON.stringify({ kind: 'pabrica.thread', id }));
    });
    return b;
  };

  const THREAD = '[data-testid="review-thread"], .review-thread-component, .js-resolvable-timeline-thread-container';
  /** Where a thread's marks go: beside the "..." menu of its first comment, else in its header. */
  const threadSlot = (id) => {
    const el = document.getElementById(`discussion_r${id}`) ?? document.getElementById(`r${id}`);
    if (!el) {
      // A folded thread in the new view has only its header, with a link to the comment.
      const jump = document.querySelector(`a[aria-label^="Jump to the comment"][href$="#r${id}"]`);
      return jump && { node: jump, where: 'after' };
    }
    const own = (sel) => [...el.querySelectorAll(sel)].find((n) => {
      const thread = n.closest(THREAD);
      return !thread || thread.contains(el);
    });
    const right = own('[data-testid="comment-header-right-side-items"]');
    if (right) return { node: right, where: 'prepend' };
    const actions = own('.timeline-comment-actions');
    if (actions) return { node: actions, where: 'before' };
    const header = own('.timeline-comment-header, .comment-body');
    return header && { node: header, where: 'prepend' };
  };

  /** Each file's header with its path. GitHub puts direction marks around the path. */
  const fileSlots = () => {
    const out = [];
    for (const h of document.querySelectorAll('[class*="diff-file-header"]')) {
      const name = h.querySelector('h3 code');
      if (name) out.push([name.textContent.replace(/[\u200e\u200f]/g, '').trim(), { node: name.closest('h3'), where: 'after' }]);
    }
    for (const h of document.querySelectorAll('.file-header[data-path]')) {
      const info = h.querySelector('.file-info');
      if (info) out.push([h.dataset.path, { node: info, where: 'append' }]);
    }
    return out;
  };

  const pass = () => {
    timer = 0;
    const key = prKey();
    const data = known?.key === key ? known.marks : null;
    /** Marks still wanted, by the text that says what they are. */
    const old = new Map([...document.querySelectorAll(`[${MARK}]`)].map((el) => [el.getAttribute(MARK), el]));
    const put = (mark, slot, parts) => {
      if (!slot || !parts().length) return;
      const there = old.get(mark);
      if (there) { old.delete(mark); return; }
      const box = document.createElement('span');
      box.setAttribute(MARK, mark);
      box.append(...parts());
      slot.node[slot.where](box);
    };
    for (const t of data?.threads ?? []) {
      put(`t${t.id} ${JSON.stringify(t)}`, threadSlot(t.id), () => [
        ...t.pills.map((p) => piece('span', p.tone, p.text)), button(t.id, 'Answer in pabrica')]);
    }
    if (data) {
      for (const [path, slot] of fileSlots()) {
        const f = Object.hasOwn(data.files, path) ? data.files[path] : null;
        if (!f) continue;
        put(`f${path} ${JSON.stringify(f)}`, slot, () => [
          ...(f.findings ? [piece('span', '', f.findings === 1 ? '1 finding' : `${f.findings} findings`)] : []),
          ...(f.first ? [button(f.first, f.open === 1 ? '1 open thread' : `${f.open} open threads`)] : [])]);
      }
    }
    for (const el of old.values()) el.remove();
    if (data && !document.adoptedStyleSheets.includes(sheet)) {
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    }
    ask(key);
  };
  const soon = () => { timer ||= setTimeout(pass, 150); };

  const ask = (key) => {
    const now = Date.now();
    const fresh = known?.key === key && now - known.at < FRESH_MS;
    if (!key || fresh || document.hidden || (asking?.key === key) || (now < quietUntil && known?.key === key)) return;
    clearTimeout(asking?.timer);
    const id = `v${++nextId}`;
    asking = { id, key, timer: setTimeout(() => answered(id, null), TIMEOUT_MS) };
    window.ipc.postMessage(JSON.stringify({ kind: 'pabrica.review', id }));
  };

  const answered = (id, marks) => {
    if (asking?.id !== id) return;
    const { key, timer: late } = asking;
    clearTimeout(late);
    asking = null;
    // With no answer, what the page shows is kept and it asks again later.
    known = { key, at: Date.now(), marks: marks ?? (known?.key === key ? known.marks : null) };
    if (!marks) quietUntil = Date.now() + TIMEOUT_MS;
    soon();
  };
  window.__pabricaReview = answered;

  const start = () => {
    new MutationObserver(soon).observe(document.documentElement, { childList: true, subtree: true });
    setInterval(() => document.hidden || soon(), 15000);
    document.addEventListener('visibilitychange', () => document.hidden || soon());
    pass();
  };
  // GitHub's own start-up must be done, or it can throw our elements away.
  if (document.readyState === 'complete') start();
  else window.addEventListener('load', start);
})();
