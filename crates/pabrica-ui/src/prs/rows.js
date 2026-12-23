// pabrica's rows on GitHub's PR lists. Rust decides what each row says (`rows.rs`); this finds
// the rows and draws it. It only ever asks pabrica about the PR links it sees on the page.
(() => {
  if (window.top !== window || window.__pabricaPrRows) return;

  const STRIP = 'data-pabrica-strip';
  const TONE = 'data-pabrica-tone';
  const WRAP = 'data-pabrica-wrap';
  const ROW = 'li, tr, [role="listitem"], [role="row"], [id^="issue_"]';
  const PR = /^\/[^/]+\/[^/]+\/pull\/\d+\/?$/;
  const LIST_PAGE = /^\/(pulls|notifications|[^/]+\/[^/]+\/pulls)(\/|$)/;
  const REVIEW = /\b(awaiting (approval|review)|review required|changes requested|approved)\b/i;
  const RATIO = /^\D*\d+\s*\/\s*\d+\D*$/;
  const CHECKS = /\d+\s*\/\s*\d+ checks/i;
  const MAX_ASK = 100;
  const FRESH_MS = 60000;
  const TIMEOUT_MS = 30000;

  /** PR URL -> what pabrica said: `card` is null for a PR it knows nothing about. */
  const known = new Map();
  let asking = null;
  let askTimer = 0;
  let quietUntil = 0;
  let nextId = 0;

  // A constructed sheet outlives the head swaps GitHub's navigation makes.
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(/*CSS*/);

  const urlOf = (a) => {
    if (a.host !== location.host || a.hash || !PR.test(a.pathname)) return null;
    return a.origin + a.pathname.replace(/\/$/, '');
  };

  /** Each PR row on the page with its PR's URL and title link. */
  const findRows = () => {
    const rows = new Map();
    if (!LIST_PAGE.test(location.pathname)) return rows;
    const root = document.querySelector('main, [role="main"]') || document.body;
    for (const a of root.querySelectorAll('a[href*="/pull/"]')) {
      if (a.closest(`[${STRIP}]`)) continue;
      const url = urlOf(a);
      if (!url) continue;
      let row = a.closest(ROW);
      // A list inside a row (labels, avatars) is part of that row.
      for (let up = row; up; up = up.parentElement?.closest(ROW)) if (rows.has(up)) row = up;
      if (!row || !root.contains(row)) continue;
      const seen = rows.get(row);
      if (!seen) rows.set(row, { url, link: a });
      else if (seen.url === url && titleRank(a) > titleRank(seen.link)) seen.link = a;
    }
    return rows;
  };

  const heading = (a) => a.closest('h1, h2, h3, h4, h5, h6, [role="heading"]');
  const titleRank = (a) => (heading(a) ? 10000 : 0) + a.textContent.trim().length;

  /** The box holding the title that stacks its children, so the strip gets its own line. */
  const boxFor = (row, link) => {
    let el = (heading(link) || link).parentElement;
    for (; el && el !== row; el = el.parentElement) {
      const s = getComputedStyle(el);
      const stacks = /^(block|list-item|table-cell|flow-root)$/.test(s.display)
        || (s.display === 'flex' && s.flexDirection.startsWith('column'));
      // A box that cuts its text to one or two lines would cut the strip too.
      if (stacks && s.whiteSpace !== 'nowrap' && (s.webkitLineClamp || 'none') === 'none') return el;
    }
    return row.tagName === 'TR' ? link.closest('td, th') || row : row;
  };

  const piece = (tag, cls, text) => {
    const el = document.createElement(tag);
    el.className = cls;
    el.textContent = text;
    return el;
  };

  /** The facts GitHub's own row already shows, so the strip need not repeat them. */
  const shownIn = (row, { url, link }) => {
    const shown = new Set();
    const number = `#${url.split('/').pop()}`;
    const title = heading(link) || link;
    for (const el of row.querySelectorAll('*')) {
      if (el.contains(title) || title.contains(el) || el.closest(`[${STRIP}], a[href*="label"]`)) continue;
      const text = el.textContent.trim();
      const said = text.length <= 40 ? text : '';
      const fact = REVIEW.test(said) ? 'review'
        : CHECKS.test(el.getAttribute('aria-label') || '') || (RATIO.test(said) && !besideNumber(el, link, number)) ? 'checks'
        : null;
      if (fact && !shown.has(fact) && el.checkVisibility()) shown.add(fact);
    }
    return shown;
  };

  /** Whether `el` is in the line that names the PR, where "1/2" is its place in a stack. */
  const besideNumber = (el, link, number) => {
    let top = el;
    while (!top.parentElement.contains(link)) top = top.parentElement;
    return top.textContent.includes(number);
  };

  const strip = (card, mark) => {
    const box = document.createElement('div');
    box.setAttribute(STRIP, mark);
    if (card.need) box.append(piece('span', `pabrica-need pabrica-${card.tone}`, card.need));
    for (const c of card.chips) {
      const web = c.href && /^https?:\/\//i.test(c.href);
      const chip = piece(web ? 'a' : 'span', `pabrica-chip pabrica-${c.tone}`, c.text);
      if (web) chip.href = c.href;
      chip.title = c.text;
      box.append(chip);
    }
    return box;
  };

  const drop = (row) => {
    for (const a of [TONE, WRAP]) if (row.hasAttribute(a)) row.removeAttribute(a);
    for (const s of row.querySelectorAll(`[${STRIP}]`)) s.remove();
  };

  /** Makes one row say what `card` says. Touches nothing when it already does. */
  const draw = (row, at, all) => {
    if (!all) return drop(row);
    const { url, link } = at;
    const shown = shownIn(row, at);
    const card = { ...all, chips: all.chips.filter((c) => !shown.has(c.fact)) };
    if (!card.need && !card.chips.length) return drop(row);
    const mark = `${url} ${JSON.stringify(card)}`;
    const [first, ...extra] = row.querySelectorAll(`[${STRIP}]`);
    for (const s of extra) s.remove();
    if (first?.getAttribute(STRIP) !== mark) {
      const made = strip(card, mark);
      if (first) first.replaceWith(made);
      else {
        const box = boxFor(row, link);
        if (box === row) row.setAttribute(WRAP, '');
        box.append(made);
      }
    }
    if (row.getAttribute(TONE) !== card.tone) row.setAttribute(TONE, card.tone);
  };

  const pass = () => {
    const rows = findRows();
    for (const el of document.querySelectorAll(`[${TONE}]`)) if (!rows.has(el)) drop(el);
    for (const el of document.querySelectorAll(`[${STRIP}]`)) {
      if (![...rows.keys()].some((r) => r.contains(el))) el.remove();
    }
    let due = false;
    const now = Date.now();
    for (const [row, at] of rows) {
      const k = known.get(at.url);
      draw(row, at, k?.card);
      due ||= !k || now - k.at > FRESH_MS;
    }
    if (rows.size && !document.adoptedStyleSheets.includes(sheet)) {
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    }
    if (due && !asking && !askTimer && now >= quietUntil) askTimer = setTimeout(ask, 100);
  };

  const ask = () => {
    askTimer = 0;
    if (document.hidden) return;
    const now = Date.now();
    const urls = [...new Set([...findRows().values()].map((r) => r.url))]
      .filter((u) => !known.has(u) || now - known.get(u).at > FRESH_MS)
      .slice(0, MAX_ASK);
    if (!urls.length) return;
    const id = `r${++nextId}`;
    asking = { id, urls, timer: setTimeout(() => answered(id, null), TIMEOUT_MS) };
    window.ipc.postMessage(JSON.stringify({ kind: 'pabrica.prs', id, urls }));
  };

  /** pabrica's answer: a card per PR URL, or null when it could not say. */
  const answered = (id, cards) => {
    if (asking?.id !== id) return;
    clearTimeout(asking.timer);
    const at = Date.now();
    if (cards) for (const u of asking.urls) known.set(u, { at, card: cards[u] || null });
    else quietUntil = at + TIMEOUT_MS;
    asking = null;
    pass();
  };
  window.__pabricaPrRows = answered;

  const start = () => {
    // Observers run before the next paint, so a re-rendered row never shows without its strip.
    new MutationObserver(pass).observe(document.documentElement, {
      childList: true, subtree: true, attributes: true, attributeFilter: ['href'],
    });
    setInterval(() => document.hidden || pass(), 15000);
    document.addEventListener('visibilitychange', () => document.hidden || pass());
    pass();
  };
  if (document.readyState === 'complete') start();
  else window.addEventListener('load', start);
})();
