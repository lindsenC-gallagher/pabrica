// The robot: what pabrica works on now, what waits on you, what finished lately.
import { call } from './api.js';

const out = document.getElementById('out');
const section = (title, jobs) => {
  const h = document.createElement('h2');
  h.textContent = `${title} (${jobs.length})`;
  const ul = document.createElement('ul');
  for (const j of jobs.slice(0, 10)) {
    const li = document.createElement('li');
    li.textContent = [j.title, j.row_title, j.detail].filter(Boolean).join(' · ');
    ul.append(li);
  }
  return [h, ul];
};

call('robot.jobs')
  .then((j) => {
    out.textContent = '';
    out.className = '';
    out.append(...section('Working now', j.running), ...section('Waiting on you', j.waiting_on_me), ...section('Done lately', j.done));
  })
  .catch((e) => { out.textContent = e.message; });
