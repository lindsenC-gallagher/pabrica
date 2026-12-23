// Makes each AB#1234 on a GitHub page work as a link to its work item. It sends pabrica the number
// only; Rust builds the address (`work_items.rs`). The text is marked with a CSS highlight and
// never wrapped in an element: GitHub's own scripts break when a text node they made is moved.
(() => {
  if (window.top !== window || window.__pabricaWorkItems) return;
  if (!/*HOSTS*/.includes(location.hostname)) return;

  const NAME = 'pabrica-work-item';
  const OVER = 'data-pabrica-work-item';
  const REF = /\bAB#(\d{1,9})\b/g;
  const WHOLE = /^AB#(\d{1,9})$/;
  // Code, diffs and text boxes. A comment inside a diff is not in these, so it still counts.
  const SKIP = 'pre, code, kbd, samp, textarea, input, select, script, style, noscript, svg,'
    + ' [role="textbox"], .blob-code, .blob-num, .diff-text, .diff-text-cell, .react-code-text,'
    + ' .react-file-line, .cm-editor';
  const SLICE_MS = 8;
  // `<server>/`, up to the collection: a number is unique in it, whatever the project.
  const COLLECTION = new URL('../../../', /*BASE*/).href.toLowerCase();

  const skip = (el) => !el || el.isContentEditable || !!el.closest(SKIP);
  const refs = (node) => (node.nodeType === Node.TEXT_NODE && node.nodeValue.includes('AB#')
    ? [...node.nodeValue.matchAll(REF)] : []);

  const isItem = (a) => !!a && /\/_workitems\//i.test(a.href);
  /** The number in a link to one of our work items, with or without a project. */
  const ours = (a) => {
    const at = a.href.toLowerCase();
    if (!at.startsWith(COLLECTION)) return null;
    return /^(?:[^/?#]+\/)?_workitems\/edit\/(\d{1,9})\/?(?:[?#]|$)/.exec(at.slice(COLLECTION.length))?.[1] ?? null;
  };

  // A constructed sheet outlives the head swaps GitHub's navigation makes.
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(`::highlight(${NAME}) { color: var(--fgColor-accent, #0969da); text-decoration: underline; }
    html[${OVER}], html[${OVER}] * { cursor: pointer !important; }`);

  /** Text node -> its marks. */
  const marks = new Map();
  /** Nodes added or changed since the last pass, and the walk under way in one of them. */
  const dirty = new Set();
  let walker = null;
  let timer = 0;
  let changed = false;

  const read = (node) => {
    if (marks.delete(node)) changed = true;
    const found = refs(node);
    if (!found.length || skip(node.parentElement)) return;
    changed = true;
    marks.set(node, found.map((m) => new StaticRange({
      startContainer: node, startOffset: m.index, endContainer: node, endOffset: m.index + m[0].length,
    })));
  };

  const show = () => {
    for (const node of marks.keys()) if (!node.isConnected) changed = marks.delete(node);
    if (!changed) return;
    changed = false;
    const all = new Highlight();
    for (const ranges of marks.values()) for (const r of ranges) all.add(r);
    CSS.highlights.set(NAME, all);
    if (!document.adoptedStyleSheets.includes(sheet)) {
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    }
  };

  /** Reads what changed, a few milliseconds at a time, so a big PR still scrolls. */
  const work = () => {
    timer = 0;
    const end = performance.now() + SLICE_MS;
    // The page took away the part being read, and the walk cannot leave it: start again.
    if (walker && !walker.currentNode.isConnected) {
      dirty.add(walker.root);
      walker = null;
    }
    while (performance.now() < end) {
      const node = walker?.nextNode();
      if (node) { read(node); continue; }
      walker = null;
      const [next] = dirty;
      if (!next) return show();
      dirty.delete(next);
      if (!next.isConnected) continue;
      if (next.nodeType === Node.TEXT_NODE) read(next);
      else if (next.nodeType === Node.ELEMENT_NODE) walker = document.createTreeWalker(next, NodeFilter.SHOW_TEXT);
    }
    timer = setTimeout(work, 0);
  };
  const soon = () => { if (dirty.size && !timer) timer = setTimeout(work, 150); };

  /** The number under the pointer, or of the AB# link that has the keys. */
  const hit = (e) => {
    const at = e.target;
    if (!(at instanceof Element) || skip(at)) return null;
    const link = at.closest('a');
    // On another server its own address is right.
    if (isItem(link)) return ours(link);
    // A link GitHub made; Enter on it is a click with no place.
    const whole = WHOLE.exec(link?.textContent.trim() ?? '');
    if (whole) return whole[1];
    for (const node of at.childNodes) {
      for (const m of refs(node)) {
        const range = document.createRange();
        range.setStart(node, m.index);
        range.setEnd(node, m.index + m[0].length);
        const inside = (r) => e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom;
        if ([...range.getClientRects()].some(inside)) return m[1];
      }
    }
    return null;
  };

  const post = (id) => window.ipc.postMessage(JSON.stringify({ kind: 'pabrica.workitem', id }));

  /** The numbers on screen, for the `f` link hints (`keys.rs`). GitHub's own links have hints already. */
  const spots = () => {
    const out = [];
    for (const node of marks.keys()) {
      const own = node.parentElement?.closest('a');
      if (!node.isConnected || isItem(own) || (own && WHOLE.test(own.textContent.trim()))) continue;
      for (const m of refs(node)) {
        const range = document.createRange();
        range.setStart(node, m.index);
        range.setEnd(node, m.index + m[0].length);
        const box = range.getBoundingClientRect();
        const seen = box.width > 0 && box.bottom > 0 && box.right > 0 && box.top < innerHeight && box.left < innerWidth;
        if (seen && node.parentElement.checkVisibility({ visibilityProperty: true })) {
          out.push({ getBoundingClientRect: () => box, open: () => post(m[1]) });
        }
      }
    }
    return out;
  };
  window.__pabricaWorkItems = { spots };

  const stop = (e) => { e.preventDefault(); e.stopImmediatePropagation(); };
  const open = (e) => {
    if (e.button !== (e.type === 'click' ? 0 : 1)) return;
    // Letting go after selecting text is a click too.
    if (e.type === 'click' && !getSelection().isCollapsed) return;
    const id = hit(e);
    if (!id) return;
    stop(e);
    post(id);
  };
  window.addEventListener('click', open, true);
  window.addEventListener('auxclick', open, true);
  // Else a middle press on plain text starts scrolling.
  window.addEventListener('mousedown', (e) => { if (e.button === 1 && hit(e)) e.preventDefault(); }, true);
  window.addEventListener('mousemove', (e) => {
    const over = !!hit(e);
    const root = document.documentElement;
    if (root.hasAttribute(OVER) !== over) root.toggleAttribute(OVER, over);
  }, { capture: true, passive: true });

  const start = () => {
    new MutationObserver((records) => {
      for (const r of records) {
        if (r.type === 'characterData') dirty.add(r.target);
        else for (const n of r.addedNodes) dirty.add(n);
      }
      soon();
    }).observe(document.documentElement, { childList: true, subtree: true, characterData: true });
    dirty.add(document.body);
    work();
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start);
  else start();
})();
