// github.com: a pabrica panel on pull request pages, and inbox colours on PR lists.
(() => {
  const P = window.pabrica;
  const prOf = (path) => {
    const m = /^\/([^/]+)\/([^/]+)\/pull\/(\d+)/.exec(path);
    return m && { provider: 'github:github.com', repo: `${m[1]}/${m[2]}`, number: Number(m[3]) };
  };

  async function prPanel(pr) {
    const body = P.panel('pabrica-pr', `pabrica · ${pr.repo}#${pr.number}`);
    const answer = P.el('div', { class: 'pabrica-answer' });
    const ask = P.el('textarea', { rows: '2', placeholder: 'Ask Claude about this PR' });
    const send = P.button('Ask Claude', async () => {
      const text = ask.value.trim();
      if (!text) return;
      const { chat } = await P.ask('chat.for', { target: { kind: 'pr', ref: pr } });
      await P.ask('chat.send', { chat: chat.id, text });
      ask.value = '';
      answer.textContent = 'Claude is answering. Drafts to post show as cards in pabrica.';
      for (let i = 0; i < 60; i++) {
        await new Promise((r) => setTimeout(r, 3000));
        const d = await P.ask('chat.get', { chat: chat.id });
        const last = d.messages.at(-1);
        if (last?.role === 'assistant' && last.text_md) answer.textContent = last.text_md;
        if (last?.role === 'assistant' && i > 1 && last.text_md === answer.dataset.prev) break;
        answer.dataset.prev = last?.text_md ?? '';
      }
    });
    const skills = P.el('div', { class: 'pabrica-row' },
      P.button('Summarise', async () => { await P.ask('pr.skill', { pr, skill: 'summary' }); P.note(body, 'pabrica started a summary.'); }),
      P.button('Review', async () => { await P.ask('pr.skill', { pr, skill: 'review' }); P.note(body, 'pabrica started a code review.'); }),
      P.button('Summary page', async () => {
        const page = await P.ask('pr.page', { pr });
        if (page?.url) window.open(page.url, '_blank', 'noopener');
      }),
    );
    const findings = P.el('ul', { class: 'pabrica-list' });
    body.append(skills, ask, send, answer, P.el('h4', { text: 'Findings' }), findings);
    const f = await P.ask('pr.findings', { pr }).catch(() => null);
    if (!f?.items?.length) findings.append(P.el('li', { text: 'No review findings yet.' }));
    for (const it of f?.items ?? []) {
      findings.append(P.el('li', {},
        P.el('span', { class: `pabrica-sev pabrica-${it.severity.toLowerCase()}`, text: it.severity }),
        P.el('b', { text: ` ${it.title}` }),
        P.el('span', { class: 'pabrica-muted', text: it.location ? ` ${it.location}` : '' }),
        P.el('div', { text: it.problem })));
    }
  }

  // PR lists: colour each PR pabrica has on its board, as gh-plus did. The list is asked for
  // at most every 30 seconds; rows are recoloured as GitHub draws them.
  let inbox = null;
  let asked = 0;
  async function colourList() {
    if (Date.now() - asked > 30000) {
      asked = Date.now();
      inbox = await P.ask('inbox.get').catch(() => null);
    }
    if (!inbox) return;
    const byUrl = new Map(inbox.map((p) => [p.url.replace(/\/$/, '').toLowerCase(), p]));
    // Classic lists have issue rows; the pulls inbox has a list item per PR.
    const rows = new Set(document.querySelectorAll('[id^="issue_"], .js-issue-row'));
    for (const a of document.querySelectorAll('li a[href*="/pull/"]')) rows.add(a.closest('li'));
    for (const row of rows) {
      const link = row.querySelector('a[href*="/pull/"]');
      const hit = link && byUrl.get(new URL(link.href).href.split(/[?#]/)[0].replace(/\/$/, '').toLowerCase());
      row.classList.forEach((c) => c.startsWith('pabrica-c-') && row.classList.remove(c));
      if (!hit) continue;
      row.classList.add(`pabrica-c-${hit.colour}`);
      row.title = `pabrica: ${hit.colour.replace('_', ' ')}${hit.stacked_on ? `, stacked on ${hit.stacked_on}` : ''}`;
    }
  }

  let last = '';
  const run = () => {
    if (location.href !== last) {
      last = location.href;
      const pr = prOf(location.pathname);
      if (pr) prPanel(pr).catch(() => {});
      else document.getElementById('pabrica-pr')?.remove();
    }
    if (/\/pulls\b/.test(location.pathname)) colourList();
  };
  run();
  // GitHub swaps pages without a reload.
  document.addEventListener('turbo:load', run);
  setInterval(run, 2000);
})();
