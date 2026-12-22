// TFS pages: the checks on my own work items, each with its fix (gh-plus "tfsme").
(() => {
  const P = window.pabrica;

  async function show() {
    const body = P.panel('pabrica-tfs', 'pabrica · my TFS items');
    const checks = await P.ask('workitem.checks').catch((e) => { P.note(body, e.message, true); return null; });
    if (!checks) return;
    if (!checks.length) body.append(P.el('p', { text: 'Nothing to fix on your items.' }));
    for (const c of checks) {
      const line = P.el('div', { class: 'pabrica-row' }, P.el('span', { text: `AB#${c.id} ${c.title}: ${c.kind.replace('_', ' ')}` }));
      const size = c.kind === 'estimate' ? P.el('input', { type: 'number', min: '0', step: '0.5', placeholder: 'Size' }) : null;
      if (size) line.append(size);
      // pabrica asks you in its own window before it writes to TFS.
      line.append(P.button('Fix', async () => {
        await P.ask('workitem.fix', { key: c.key, size: size ? Number(size.value) : null });
        P.note(body, `Fixed AB#${c.id}.`);
        show();
      }));
      body.append(line);
    }
  }

  if (/_workitems|_backlogs|_sprints|_boards/.test(location.pathname)) show();
})();
