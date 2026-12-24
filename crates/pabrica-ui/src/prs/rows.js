// pabrica's rows on GitHub's PR lists. Rust decides each row's colour (`rows.rs`); this finds
// the rows, marks them and adds the Claude review buttons. It only ever names the PR links it
// sees on the page.
(() => {
  if (window.top !== window || window.__pabricaPrRows) return;

  const MARKS = 'data-pabrica-row';
  const ROW = 'li, tr, [role="listitem"], [role="row"], [id^="issue_"]';
  const PR = /^\/[^/]+\/[^/]+\/pull\/\d+\/?$/;
  const LIST_PAGE = /^\/(pulls|notifications|[^/]+\/[^/]+\/pulls)(\/|$)/;
  // The PR's own icon comes first in its row; a draft has its own.
  const ICON = '[class*="octicon-git-pull-request"], .octicon-git-merge, .octicon-git-merge-queue';
  const MAX_ASK = 100;
  const FRESH_MS = 60000;
  // While Claude reviews, as gh-plus.
  const BUSY_MS = 5000;
  const REVIEW = 'data-pabrica-review';
  const BAR = 'data-pabrica-bar';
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

  const post = (m) => window.ipc.postMessage(JSON.stringify(m));

  const urlOf = (a) => {
    if (a.host !== location.host || a.hash || !PR.test(a.pathname)) return null;
    return a.origin + a.pathname.replace(/\/$/, '');
  };

  const busy = (card) => ['queued', 'running'].includes(card?.review?.state);
  const stale = (k, now) => !k || now - k.at > (busy(k.card) ? BUSY_MS : FRESH_MS);
  const unreviewed = (url) => ['none', 'failed'].includes(known.get(url)?.card?.review?.state);

  /** Each PR row on the page with its PR's URL and title link. */
  const findRows = () => {
    const rows = new Map();
    if (!LIST_PAGE.test(location.pathname)) return rows;
    const root = document.querySelector('main, [role="main"]') || document.body;
    for (const a of root.querySelectorAll('a[href*="/pull/"]')) {
      const url = urlOf(a);
      if (!url) continue;
      let row = a.closest(ROW);
      // A list inside a row (labels, avatars) is part of that row.
      for (let up = row; up; up = up.parentElement?.closest(ROW)) if (rows.has(up)) row = up;
      if (!row || !root.contains(row)) continue;
      const seen = rows.get(row);
      if (!seen) rows.set(row, { url, title: a });
      // An icon may link to the PR before its title does.
      else if (seen.url === url && !seen.title.textContent.trim()) seen.title = a;
    }
    return rows;
  };

  /** GitHub's own icon tells a draft where there is one, else what pabrica knows. */
  const isDraft = (row, card) => {
    const icon = row.querySelector(ICON);
    return icon ? icon.classList.contains('octicon-git-pull-request-draft') : !!card?.marks.includes('draft');
  };

  const clear = (row) => {
    if (!row.hasAttribute(MARKS)) return;
    row.removeAttribute(MARKS);
    row.removeAttribute('title');
  };

  /** Marks one row for its colour. Touches nothing when it already has it. */
  const mark = (row, card) => {
    const marks = (card?.marks ?? []).filter((m) => m !== 'draft');
    const news = marks.includes('reset') || marks.includes('responded');
    if (!news && isDraft(row, card)) marks.unshift('draft');
    if (!marks.length) return clear(row);
    const all = marks.join(' ');
    if (row.getAttribute(MARKS) !== all) row.setAttribute(MARKS, all);
    const why = card?.why || '';
    if (row.title !== why) row.title = why;
  };

  const VIEW = {
    none: ['✦ Claude review', 'Adds a PR review row to the board, and Claude reviews the PR'],
    queued: ['Claude review queued', 'Its PR review row is on the board and waits for its turn'],
    running: ['Claude reviewing…', 'Claude works on it, on its PR review row on the board'],
    failed: ['⚠ Claude review failed', 'Click to try again'],
    done: ['✓ Claude review', 'Opens the PR, with the review beside it'],
  };

  const button = (kind, text, tip, key, off) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.setAttribute(REVIEW, kind);
    b.textContent = text;
    b.title = key ? `${tip} (${key})` : tip;
    b.disabled = off;
    return b;
  };

  /** The review button after a row's title. Touches nothing when it is already right. */
  const drawReview = (row, title, review) => {
    const have = [...row.querySelectorAll(`[${REVIEW}]`)];
    if (!review) return have.forEach((b) => b.remove());
    const [label, tip] = VIEW[review.state];
    const text = review.state === 'done' && review.count != null ? `${label} · ${review.count}` : label;
    if (have.length === 1 && have[0].textContent === text) return;
    have.forEach((b) => b.remove());
    let at = title;
    // Outside the box that cuts a long title, which would cut the button too.
    while (at.parentElement !== row && getComputedStyle(at.parentElement).overflowX !== 'visible') at = at.parentElement;
    at.after(button('one', text, tip, 'Alt+R', busy({ review })));
  };

  const count = (n) => `${n} unreviewed PR${n === 1 ? '' : 's'}`;

  /** Above the list: review every row that has no review yet. */
  const drawBar = (rows) => {
    const have = [...document.querySelectorAll(`[${BAR}]`)];
    const urls = [...new Set([...rows.values()].map((r) => r.url))];
    const states = urls.map((u) => known.get(u)?.card?.review?.state).filter(Boolean);
    if (!states.length) return have.forEach((b) => b.remove());
    const todo = urls.filter(unreviewed).length;
    const going = states.filter((s) => s === 'running').length;
    const queued = states.filter((s) => s === 'queued').length;
    const first = rows.keys().next().value;
    const list = first.closest('ul, ol, table, [role="list"], [role="grid"]') || first.parentElement;
    const sig = `${todo} ${going} ${queued}`;
    if (have.length === 1 && have[0].getAttribute(BAR) === sig && have[0].nextElementSibling === list) return;
    have.forEach((b) => b.remove());
    const bar = document.createElement('div');
    bar.setAttribute(BAR, sig);
    const text = todo ? `✦ Claude review ${count(todo)}` : 'Every PR here has a Claude review';
    bar.append(button('all', text, 'Adds a PR review row to the board for each PR here that has no Claude review yet', 'Alt+Shift+R', !todo));
    if (going || queued) bar.append(`${going} running, ${queued} queued`);
    list.before(bar);
  };

  /** Clicks on our buttons; one listener, as GitHub copies and redraws its rows. */
  const onClick = (e) => {
    const b = e.target.closest?.(`[${REVIEW}]`);
    if (!b) return;
    e.preventDefault();
    // The row's own click opens the PR.
    e.stopImmediatePropagation();
    if (b.disabled) return;
    const rows = findRows();
    if (b.getAttribute(REVIEW) === 'all') {
      const urls = [...new Set([...rows.values()].map((r) => r.url))].filter(unreviewed);
      if (urls.length) post({ kind: 'pabrica.review_prs', urls });
      return;
    }
    const url = [...rows].find(([row]) => row.contains(b))?.[1].url;
    if (!url) return;
    if (unreviewed(url)) post({ kind: 'pabrica.review_prs', urls: [url] });
    else post({ kind: 'pabrica.open', url, external: false });
  };

  /** Alt+R: the row I am on, else the first button, so there is a row to be on. */
  const press = (all) => {
    if (all) return document.querySelector(`[${REVIEW}="all"]`)?.click();
    const on = [document.activeElement, ...document.querySelectorAll('main [aria-selected="true"], main .navigation-focus')];
    const row = [...findRows().keys()].find((r) => on.some((el) => el && (r.contains(el) || (el !== document.body && el.matches('[aria-selected], .navigation-focus') && el.contains(r)))));
    const b = row?.querySelector(`[${REVIEW}]`);
    if (b) b.click();
    else document.querySelector(`[${REVIEW}="one"]:enabled`)?.focus();
  };

  const onKey = (e) => {
    if (!e.altKey || e.ctrlKey || e.metaKey || e.code !== 'KeyR' || !LIST_PAGE.test(location.pathname)) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (!e.repeat) press(e.shiftKey);
  };

  const pass = () => {
    const rows = findRows();
    for (const el of document.querySelectorAll(`[${MARKS}]`)) if (!rows.has(el)) clear(el);
    for (const el of document.querySelectorAll('[data-pabrica-review="one"]')) if (![...rows.keys()].some((r) => r.contains(el))) el.remove();
    let due = false;
    const now = Date.now();
    for (const [row, at] of rows) {
      const k = known.get(at.url);
      mark(row, k?.card);
      drawReview(row, at.title, k?.card?.review);
      due ||= stale(k, now);
    }
    drawBar(rows);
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
      .filter((u) => stale(known.get(u), now))
      .slice(0, MAX_ASK);
    if (!urls.length) return;
    const id = `r${++nextId}`;
    asking = { id, urls, timer: setTimeout(() => answered(id, null), TIMEOUT_MS) };
    post({ kind: 'pabrica.prs', id, urls });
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
  answered.press = press;
  answered.refresh = () => {
    for (const k of known.values()) k.at = 0;
    pass();
  };
  window.__pabricaPrRows = answered;
  window.addEventListener('click', onClick, true);
  window.addEventListener('keydown', onKey, true);

  const start = () => {
    // Observers run before the next paint, so a re-rendered row never shows without its colour.
    new MutationObserver(pass).observe(document.documentElement, {
      childList: true, subtree: true, attributes: true, attributeFilter: ['href'],
    });
    setInterval(() => document.hidden || pass(), BUSY_MS);
    document.addEventListener('visibilitychange', () => document.hidden || pass());
    pass();
  };
  if (document.readyState === 'complete') start();
  else window.addEventListener('load', start);
})();
