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
  const strips = () => [...document.querySelectorAll('[data-pabrica-strip]')];
  const row = (n) => [...document.querySelectorAll(`main a[href="/example/doors/pull/${n}"]`)][0].closest('li.pr, tr, .Box-row');
  const at = (n) => row(n).querySelectorAll('[data-pabrica-strip]');
  const answer = (id, map) => window.__pabricaPrRows(id, map);
  const full = Object.fromEntries(Object.entries(cards).map(([path, c]) => [location.origin + path, c]));

  await wait(300);
  check('one question for the whole page', asks.length === 1);
  check('it only names PRs', asks[0].kind === 'pabrica.prs' && Object.keys(asks[0]).join() === 'kind,id,urls');
  check('each PR once', asks[0].urls.join() === [1, 2, 3, 8, 4, 10, 11, 12, 5, 6].map((n) => `${location.origin}/example/doors/pull/${n}`).join());
  check('nothing drawn before the answer', !strips().length && !document.querySelector('[data-pabrica-tone]'));

  answer('r999', full);
  check('an answer nobody asked for is ignored', !strips().length);
  answer(asks[0].id, full);
  for (const n of [1, 2, 3, 8, 10, 12, 5, 6]) {
    check(`row ${n} has one strip`, at(n).length === 1);
    const title = row(n).querySelector('a[href$="pull/' + n + '"]').getBoundingClientRect();
    const box = at(n)[0].getBoundingClientRect();
    check(`row ${n}: the strip sits under the title`, box.top >= title.bottom - 1 && box.height > 10 && box.width > 200);
    const whole = row(n).getBoundingClientRect();
    check(`row ${n}: the strip stays in its row`, box.bottom <= whole.bottom + 1 && box.right <= whole.right + 1);
    check(`row ${n}: the title keeps its height`, title.height > 10 && title.top >= whole.top);
    check(`row ${n}: no gap above the strip`, box.top - title.bottom < 40);
  }
  check('a PR with no card stays plain', !at(4).length && !row(4).hasAttribute('data-pabrica-tone'));
  const words = (n) => [...at(n)[0].children].map((c) => c.textContent).join('|');
  check('facts GitHub shows are not repeated', words(10) === 'Team review|Behind main');
  check('a row with nothing to add stays plain', !at(11).length && !row(11).hasAttribute('data-pabrica-tone'));
  check('tasks, dates, labels and hidden columns do not count as checks or review', words(12) === 'Checks pass|Approved');
  check('lists without those columns keep the chips', words(1).startsWith('Review it|Checks pass|Needs approval|'));
  const need = at(10)[0].firstChild;
  check('the label fits its text', need.getBoundingClientRect().width < need.textContent.length * 9 + 17);
  check('the site menu stays plain', !document.querySelector('nav [data-pabrica-strip]'));
  check('text is never HTML', !document.querySelector('[data-pabrica-strip] img') && at(6)[0].textContent.includes('<img'));
  check('only web links are links', !at(6)[0].querySelector('a') && at(1)[0].querySelector('a').href.startsWith('https://tfs.example.com/'));

  let changes = 0;
  new MutationObserver((r) => (changes += r.length)).observe(document.body, { childList: true, subtree: true, attributes: true });
  await wait(1000);
  check('it settles', changes === 0);

  // GitHub draws the list again: the strips are back before the next paint, with no new question.
  const list = document.getElementById('list');
  const again = list.cloneNode(true);
  for (const s of again.querySelectorAll('[data-pabrica-strip]')) s.remove();
  list.replaceWith(again);
  await Promise.resolve();
  check('a new list gets its strips at once', at(1).length === 1 && at(2).length === 1);
  again.append(at(1)[0].cloneNode(true));
  row(1).querySelector('.col').append(at(1)[0].cloneNode(true));
  await Promise.resolve();
  check('copies are removed', at(1).length === 1 && strips().length === 8);

  // GitHub reuses a row for another PR.
  const kept = row(5);
  kept.querySelector('a').href = '/example/doors/pull/4';
  await Promise.resolve();
  check('a reused row drops the old PR', !kept.querySelector('[data-pabrica-strip]') && !kept.hasAttribute('data-pabrica-tone'));
  kept.querySelector('a').href = '/example/doors/pull/5';
  await wait(300);
  check('still one question', asks.length === 1);

  // A failed question is not asked again at once; an old answer is refreshed.
  kept.querySelector('a').href = '/example/doors/pull/7';
  await wait(300);
  check('a new PR is asked for alone', asks.length === 2 && asks[1].urls.length === 1);
  answer(asks[1].id, null);
  const nudge = () => (again.append(document.createElement('li')), wait(300));
  await nudge();
  check('no retry storm', asks.length === 2);
  check('other rows keep their strips', at(1).length === 1);
  skew = 31000;
  await nudge();
  check('it tries again later', asks.length === 3 && asks[2].urls.length === 1);
  answer(asks[2].id, {});
  skew = 62000;
  await nudge();
  check('old answers are refreshed', asks.length === 4 && asks[3].urls.length === 9);
  check('old rows show while it asks', at(1).length === 1);

  history.pushState({}, '', '/example/doors');
  again.append(document.createElement('li'));
  await Promise.resolve();
  check('off the list pages nothing is left', !strips().length && !document.querySelector('[data-pabrica-tone], [data-pabrica-wrap]'));

  await say(failed.join('; ') || 'all good');
});
