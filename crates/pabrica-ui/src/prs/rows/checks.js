// Runs the row script against the fixture page and posts what failed to /result.
const cards = /*CARDS*/;
const asks = [];
let skew = 0;
const clock = Date.now;
Date.now = () => clock() + skew;
window.ipc = { postMessage: (m) => asks.push(JSON.parse(m)) };
const say = (text) => fetch('/result', { method: 'POST', body: text });
window.addEventListener('unhandledrejection', (e) => say(`threw: ${e.reason?.stack || e.reason}`));
window.addEventListener('load', async () => {
  const failed = [];
  const check = (name, ok) => ok || failed.push(name);
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const row = (n) => [...document.querySelectorAll(`main a[href="/example/doors/pull/${n}"]`)][0].closest('li.pr, tr, .Box-row');
  const marks = (n) => row(n).getAttribute('data-pabrica-row');
  const button = (n) => row(n).querySelector('[data-pabrica-review]');
  const all = () => document.querySelector('[data-pabrica-review="all"]');
  const ours = () => document.querySelectorAll('[data-pabrica-row], [data-pabrica-review], [data-pabrica-bar]').length;
  const answer = (id, map) => window.__pabricaPrRows(id, map);
  const url = (n) => `${location.origin}/example/doors/pull/${n}`;
  const full = Object.fromEntries(Object.entries(cards).map(([path, c]) => [location.origin + path, c]));

  await wait(300);
  check('one question for the whole page', asks.length === 1);
  check('it only names PRs', asks[0].kind === 'pabrica.prs' && Object.keys(asks[0]).join() === 'kind,id,urls');
  check('each PR once', asks[0].urls.join() === [1, 2, 3, 8, 4, 10, 11, 12, 13, 14, 15, 5, 6].map(url).join());
  check('a draft is grey before pabrica answers', marks(13) === 'draft' && ours() === 1);
  answer('r999', full);
  check('an answer nobody asked for is ignored', ours() === 1);
  answer(asks.shift().id, full);

  const want = { 1: 'reset', 2: 'responded', 3: 'bot', 4: null, 5: 'stacked', 6: 'bot stacked', 8: null, 13: 'draft', 14: 'draft', 15: null };
  for (const [n, m] of Object.entries(want)) check(`row ${n} is ${m}, got ${marks(n)}`, marks(n) === m);
  check('the row says why, as text', row(1).title.startsWith('<img') && row(3).title === 'Opened by a bot.' && !row(8).title);

  // Any CSS colour as [r, g, b, a], by painting it.
  const pen = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const rgba = (css) => {
    pen.clearRect(0, 0, 1, 1);
    pen.fillStyle = css;
    pen.fillRect(0, 0, 1, 1);
    return [...pen.getImageData(0, 0, 1, 1).data];
  };
  const light = (css) => {
    const [r, g, b] = rgba(css).map((v) => (v /= 255) <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const contrast = (a, b) => (Math.max(light(a), light(b)) + 0.05) / (Math.min(light(a), light(b)) + 0.05);
  for (const scheme of ['light', 'dark']) {
    document.documentElement.style.colorScheme = scheme;
    const back = (n) => getComputedStyle(row(n)).backgroundColor;
    const bar = (n) => getComputedStyle(row(n)).boxShadow;
    check(`${scheme}: five fills, all different`, new Set([1, 2, 3, 5, 14].map(back)).size === 5);
    check(`${scheme}: the whole row is filled`, [1, 2, 3, 5, 14].every((n) => rgba(back(n))[3] > 0 && back(n) !== back(8)));
    check(`${scheme}: news and bots have a left bar`, [1, 2, 3, 6].every((n) => bar(n).includes('inset')) && bar(5) === 'none');
    check(`${scheme}: stacked is yellow, and a bot keeps its bar`, back(6) === back(5) && bar(6) === bar(3));
    for (const n of [13, 14]) for (const el of row(n).querySelectorAll('a, h3, span:not(.tag)')) {
      check(`${scheme}: draft ${n}, ${el.localName}: readable`, contrast(getComputedStyle(el).color, back(n)) >= 4.5);
    }
  }
  document.documentElement.style.colorScheme = '';

  const text = (n) => button(n)?.textContent;
  check('each open PR has a review button', text(1) === '✦ Claude review' && text(8) === text(1) && text(6) === text(1));
  check('a PR pabrica cannot read has none', !button(4) && !button(13));
  check('it says how far the review is', text(10) === 'Claude reviewing…' && text(11) === '✓ Claude review · 3' && text(12) === '⚠ Claude review failed');
  check('a running one cannot be pressed', button(10).disabled && !button(12).disabled);
  check('the key is on the button', button(1).title.endsWith('(Alt+R)') && all().title.endsWith('(Alt+Shift+R)'));
  for (const n of [1, 2, 8, 5, 6]) {
    const [b, r] = [button(n).getBoundingClientRect(), row(n).getBoundingClientRect()];
    check(`row ${n}: the button is whole and in its row`, b.width > 60 && b.height > 15 && b.right <= r.right + 1 && b.bottom <= r.bottom + 1);
  }
  // 1, 2, 3, 8, 12 (failed), 14, 15, 5 and 6.
  check('the bar counts', all().textContent === '✦ Claude review 9 unreviewed PRs' && all().parentElement.textContent.endsWith('1 running, 0 queued'));
  check('one bar, above the list', document.querySelectorAll('[data-pabrica-bar]').length === 1 && all().parentElement.nextElementSibling.id === 'list');

  let opened = 0;
  document.addEventListener('click', () => opened++);
  const sent = () => asks.splice(0).filter((m) => m.kind !== 'pabrica.prs');
  sent();
  button(1).click();
  check('a click asks for that PR', JSON.stringify(sent()) === JSON.stringify([{ kind: 'pabrica.review_prs', urls: [url(1)] }]));
  button(10).click();
  check('a running one does nothing', !sent().length);
  button(11).click();
  check('a done one opens the PR', JSON.stringify(sent()) === JSON.stringify([{ kind: 'pabrica.open', url: url(11), external: false }]));
  all().click();
  check('the bar asks for every unreviewed PR', sent()[0]?.urls.join() === [1, 2, 3, 8, 12, 14, 15, 5, 6].map(url).join());
  check('the row does not open too', opened === 0);

  const key = (init) => (document.activeElement || document.body).dispatchEvent(new KeyboardEvent('keydown', { code: 'KeyR', key: 'r', altKey: true, bubbles: true, cancelable: true, ...init }));
  document.activeElement?.blur();
  key({});
  check('Alt+R with no row goes to the first button', !sent().length && document.activeElement === button(1));
  key({});
  check('Alt+R reviews the row I am on', sent()[0]?.urls.join() === url(1));
  row(8).querySelector('a').focus();
  key({});
  check('also from its title', sent()[0]?.urls.join() === url(8));
  key({ shiftKey: true });
  check('Alt+Shift+R reviews them all', sent()[0]?.urls.length === 9);
  key({ altKey: false });
  key({ ctrlKey: true });
  check('other keys are left alone', !sent().length);

  let changes = 0;
  new MutationObserver((r) => (changes += r.length)).observe(document.body, { childList: true, subtree: true, attributes: true });
  await wait(1000);
  check('it settles', changes === 0);

  // GitHub draws the list again: all is back before the next paint, with no new question.
  const list = document.getElementById('list');
  const again = list.cloneNode(true);
  for (const el of again.querySelectorAll('[data-pabrica-review]')) el.remove();
  for (const el of again.querySelectorAll('[data-pabrica-row]')) el.removeAttribute('data-pabrica-row');
  list.replaceWith(again);
  await Promise.resolve();
  check('a new list is marked at once', marks(1) === 'reset' && !!button(1) && document.querySelectorAll('[data-pabrica-bar]').length === 1);
  row(1).append(button(1).cloneNode(true));
  await Promise.resolve();
  check('copies are removed', row(1).querySelectorAll('[data-pabrica-review]').length === 1);
  button(1).click();
  check('a redrawn button works', sent()[0]?.urls.join() === url(1));

  // GitHub reuses a row for another PR.
  const kept = row(5);
  kept.querySelector('a').href = '/example/doors/pull/4';
  await Promise.resolve();
  check('a reused row drops the old PR', !kept.hasAttribute('data-pabrica-row') && !kept.querySelector('[data-pabrica-review]') && !kept.title);
  kept.querySelector('a').href = '/example/doors/pull/5';
  await wait(300);
  check('no new question', !asks.length);

  // A running review is read again soon, the rest after a minute.
  const nudge = () => (again.append(document.createElement('li')), wait(300));
  skew = 6000;
  await nudge();
  check('a running review is read again', asks.length === 1 && asks[0].urls.join() === url(10));
  answer(asks.shift().id, { [url(10)]: { ...full[url(10)], review: { state: 'done', count: 0 } } });
  check('it is done now', text(10) === '✓ Claude review · 0');

  // A failed question is not asked again at once.
  kept.querySelector('a').href = '/example/doors/pull/7';
  await wait(300);
  check('a new PR is asked for alone', asks.length === 1 && asks[0].urls.length === 1);
  answer(asks.shift().id, null);
  await nudge();
  check('no retry storm', !asks.length);
  check('other rows keep their colour', marks(1) === 'reset');
  skew = 40000;
  await nudge();
  check('it tries again later', asks.length === 1 && asks[0].urls.length === 1);
  answer(asks.shift().id, {});
  window.__pabricaPrRows.refresh();
  await wait(300);
  check('a refresh reads every row', asks.length === 1 && asks[0].urls.length === 13);
  check('old rows show while it asks', marks(1) === 'reset');

  history.pushState({}, '', '/example/doors');
  again.append(document.createElement('li'));
  await Promise.resolve();
  check('off the list pages nothing is left', !ours());

  await say(failed.join('; ') || 'all good');
});
