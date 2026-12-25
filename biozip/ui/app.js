import { h, icon, mark, loadMark, button, kindIcon, size, date, count, menu, dialog, toast, line, check, choice } from './parts.js';

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const files = {
  open: options => invoke('plugin:dialog|open', { options }),
  save: options => invoke('plugin:dialog|save', { options }),
};
const here = window.__TAURI__.window.getCurrentWindow();
const HOME = 'https://github.com/databiome/lumiStudio-samples';
const $ = id => document.getElementById(id);

let env, settings, shown = null;
const DEFAULTS = {
  theme: 'auto', side: true, target: 'auto', onConflict: 'ask', skipSame: true, openAfter: true, deleteAfter: false,
  format: 'zip', level: 6, threads: 0, utf8: true, testAfter: false, exclude: '.DS_Store; Thumbs.db', gitignore: false, links: 'keep',
  storeFolder: '', checkUpdates: true, recent: [],
};
const LEVELS = ['저장만', '가장 빠르게', '빠르게', '빠르게', '빠르게', '보통', '보통', '높게', '높게', '가장 작게'];
const FORMATS = [['zip', 'ZIP'], ['7z', '7Z'], ['zstdzip', 'ZIP (Zstandard)'], ['exe', 'EXE (스스로 풀리는 파일)'], ['tar', 'TAR'], ['tgz', 'TAR.GZ'], ['txz', 'TAR.XZ'], ['tzst', 'TAR.ZST'], ['iso', 'ISO'], ['gz', 'GZ (파일 하나)'], ['xz', 'XZ (파일 하나)'], ['zst', 'ZST (파일 하나)']];
const FORMAT_NOTES = {
  zip: 'Windows와 Mac에서 따로 설치하지 않고 열 수 있습니다.', '7z': '더 작아지지만 받는 사람에게 압축 프로그램이 필요할 수 있습니다.',
  zstdzip: '빠르지만 탐색기와 오래된 프로그램에서는 열리지 않습니다.', exe: '압축 프로그램이 없는 사람에게 줄 때 씁니다. 메일은 EXE를 막는 경우가 많습니다.',
};
const formats = () => FORMATS.filter(f => f[0] !== 'exe' || env.canSelfExtract);
const LOCKABLE = ['zip', 'zstdzip', 'exe', '7z'];
const mac = () => env.system === 'macos';
const key = k => mac() ? k.replace('Ctrl+', '⌘').replace('Shift+', '⇧') : k;

function save() {
  invoke('save_settings', { settings }).catch(e => toast(`설정을 저장하지 못했습니다: ${e}`));
}
function theme() {
  if (settings.theme === 'auto') delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = settings.theme;
}

// ---- jobs ---------------------------------------------------------------------------------------------------------

const running = new Map();

/** Runs work in the engine. Its window comes only when it takes a while. Null: stopped or failed, and the user knows. */
async function job(op, args, title, { quiet, silent, notes } = {}) {
  const id = crypto.randomUUID();
  const bar = h('progress', { max: 1, 'aria-label': title });
  const what = h('p', { class: 'cut soft' }, ' ');
  const told = h('p', { class: 'hint' }, ' ');
  let window_, over = false, paused = false;
  const pause = button('일시 정지', () => {
    paused = !paused;
    pause.textContent = paused ? '계속' : '일시 정지';
    invoke('control', { id, what: paused ? 'pause' : 'resume' });
  }, { kind: 'first' });
  const begin = performance.now();
  let wait = 0;
  const update = p => {
    if (p.total > 0) bar.value = Math.min(.995, p.done / p.total);
    what.textContent = p.current || ' ';
    const seconds = (performance.now() - begin) / 1000;
    const left = p.done > 0 && seconds > 2 && !paused ? Math.ceil(seconds * (p.total / p.done - 1)) : 0;
    told.textContent = p.total > 0 ? `${size(Math.min(p.done, p.total))} / ${size(p.total)}${left > 0 ? ` · 약 ${left > 90 ? `${Math.round(left / 60)}분` : `${left}초`} 남음` : ''}` : ' ';
  };
  // while it asks something, the question is all there is to see
  const hold = on => {
    clearTimeout(wait);
    if (!on && !quiet && !over && !window_?.open) wait = setTimeout(open, 350);
  };
  running.set(id, { update, hold });
  const open = () => {
    if (over) return;
    dialog({
      title, body: h('div', { class: 'form' }, bar, h('div', null, what, told)), first: pause, buttons: [['중지', () => { invoke('control', { id, what: 'cancel' }); }]],
      onopen: d => { window_ = d; d.addEventListener('cancel', e => { if (!over) { e.preventDefault(); invoke('control', { id, what: 'cancel' }); } }); },
    });
  };
  hold(false);
  try {
    const r = await invoke('run_job', { id, op, args });
    end();
    if (r.problems.length && !silent) await report(title, r.problems);
    if (!silent && !notes) r.notes.forEach(n => toast(n));
    return { ...r, value: r.value ?? {} };
  } catch (e) {
    end();
    if (op === 'open' && /ZIP.*손상/.test(e?.text)) {
      if (await dialog({ title: '손상된 ZIP입니다', body: h('p', null, '압축 파일의 목록을 읽을 수 없습니다. 온전한 파일만 모아 새 ZIP으로 만들 수 있습니다. 원본은 그대로 둡니다.'), buttons: [['닫기', null], ['복구해 보기', true, 'main']] })) repair(args.path);
    } else if (!silent && e?.kind !== 'cancelled') await dialog({ title: '하지 못했습니다', body: h('p', { class: 'can-select' }, e?.text ?? String(e)), buttons: [['확인', true, 'main']] });
    return null;
  }
  function end() {
    over = true;
    clearTimeout(wait);
    running.delete(id);
    window_?.close();
  }
}

function report(title, problems) {
  return dialog({
    title: `${title}: 문제 ${count(problems.length)}개`,
    body: h('div', { class: 'form' }, h('p', null, '나머지는 처리했습니다. 아래 항목을 확인해 주세요.'),
      h('ul', { class: 'rows problems can-select' }, problems.slice(0, 500).map(p => h('li', null, p)))),
    buttons: [['확인', true, 'main']],
  });
}

async function question({ id, question: q }) {
  let value = null;
  running.get(id)?.hold(true);
  if (q.kind === 'password') {
    const field = h('input', { class: 'field', type: 'password', autofocus: true, autocomplete: 'off', 'aria-label': '암호' });
    value = await dialog({
      title: q.name ? `${q.name}의 암호` : '암호를 입력하세요',
      body: h('div', { class: 'form' }, q.wrong && h('p', { style: 'color:var(--danger)' }, '암호가 맞지 않습니다. 다시 입력해 주세요.'), field, reveal(field)),
      buttons: [['취소', null], ['확인', () => field.value || undefined, 'main']],
    });
  } else if (q.kind === 'conflict') {
    const all = h('input', { type: 'checkbox' });
    const old = [`${size(q.oldSize)}`, date(q.oldModified)].filter(Boolean).join(' · ');
    const fresh = [`${size(q.newSize)}`, date(q.newModified)].filter(Boolean).join(' · ');
    const act = action => () => ({ action, all: all.checked });
    value = await dialog({
      title: '같은 이름의 파일이 있습니다',
      body: h('div', { class: 'form' }, h('p', { class: 'can-select' }, q.path),
        h('ul', { class: 'rows' }, h('li', null, h('span', { class: 'name' }, '지금 있는 파일'), h('span', { class: 'soft' }, old)), h('li', null, h('span', { class: 'name' }, '압축 파일에 든 파일'), h('span', { class: 'soft' }, fresh))),
        h('label', { class: 'check' }, all, '나머지 파일도 같게 처리')),
      buttons: [['덮어쓰기', act('overwrite'), 'danger'], ['건너뛰기', act('skip')], ['둘 다 남기기', act('rename'), 'main']],
    });
    if (!value) invoke('control', { id, what: 'cancel' });
  }
  running.get(id)?.hold(false);
  invoke('answer', { id, value });
}

const reveal = field => h('label', { class: 'check' }, h('input', { type: 'checkbox', onchange: e => { field.type = e.target.checked ? 'text' : 'password'; } }), '암호 보기');
const sure = (title, text, act, danger = true) => dialog({ title, body: h('p', null, text), buttons: [['취소', null], [act, true, danger ? 'danger' : 'main']] });

// ---- start --------------------------------------------------------------------------------------------------------

function top(...middle) {
  $('bar').replaceChildren(h('button', { class: 'brand', type: 'button', onclick: e => appMenu(e.currentTarget), 'aria-haspopup': 'menu' }, mark(28), 'BioZip'), ...middle.filter(Boolean));
}

function appMenu(at) {
  menu(at, [
    { label: '압축 파일 열기', icon: 'archive', key: key('Ctrl+O'), act: choose },
    { label: '새로 압축', icon: 'plus', key: key('Ctrl+N'), act: () => compress([]) },
    { label: '새 창', icon: 'copies', act: () => invoke('new_window', { files: [] }) },
    '-',
    { label: '폴더 보관', icon: 'store', act: () => store() },
    { label: '다른 형식으로 변환', icon: 'convert', act: () => convert() },
    { label: 'ZIP 복구', icon: 'repair', act: repair },
    { label: '중복 파일 찾기', icon: 'copies', act: duplicates },
    { label: '체크섬', icon: 'sum', act: () => checksums() },
    '-',
    { label: '환경 설정', icon: 'settings', key: key('Ctrl+,'), act: options },
    { label: 'BioZip 정보', act: about },
  ]);
}

async function start() {
  if (shown) await invoke('run_job', { id: crypto.randomUUID(), op: 'close', args: {} });
  shown = null;
  here.setTitle('BioZip');
  $('status').hidden = true;
  top(h('span', { class: 'space', 'data-tauri-drag-region': true }), button('환경 설정', options, { icon: 'settings', kind: 'quiet icon' }));
  const recent = h('section', null);
  const tool = (label, i, act) => button(label, act, { icon: i });
  $('view').replaceChildren(h('div', { class: 'start' }, h('div', null,
    h('section', { class: 'zone' }, mark(88), h('h1', null, '압축 파일이나 압축할 파일을 여기에 놓으세요'),
      h('p', { class: 'soft' }, 'ZIP, 7Z, RAR, ALZ, EGG, TAR, ISO 등을 엽니다'),
      h('div', { class: 'with' }, button('압축 파일 열기', choose, { kind: 'main big' }), button('새로 압축', () => compress([]), { kind: 'big' }))),
    recent,
    h('section', null, h('div', { class: 'head' }, h('h2', null, '도구')), h('div', { class: 'tools' },
      tool('폴더 보관', 'store', () => store()), tool('형식 변환', 'convert', () => convert()), tool('ZIP 복구', 'repair', repair), tool('중복 파일', 'copies', duplicates))))));
  drawRecent(recent);
}

async function drawRecent(at) {
  const all = await invoke('look', { paths: settings.recent });
  if (!all.length) return at.replaceChildren();
  const forget = p => { settings.recent = p ? settings.recent.filter(r => r !== p) : []; save(); drawRecent(at); };
  at.replaceChildren(
    h('div', { class: 'head' }, h('h2', null, '최근 파일'), button('비우기', () => forget(), { kind: 'quiet' })),
    h('ul', { class: 'recent' }, all.slice(0, 8).map(f => h('li', null,
      h('button', { type: 'button', class: `open ${f.exists ? '' : 'gone'}`, title: f.path, disabled: !f.exists, onclick: () => open(f.path) },
        kindIcon(f.name, 0, 40), h('span', { style: 'min-width:0' }, h('span', { class: 'cut', style: 'display:block' }, f.name), h('span', { class: 'cut hint', style: 'display:block' }, f.exists ? f.folder : '옮겼거나 지운 파일입니다')),
        h('span', { class: 'hint' }, size(f.size))),
      h('span', { class: 'forget' }, button(`${f.name} 목록에서 빼기`, () => forget(f.path), { icon: 'close', kind: 'quiet icon' }))))));
}

async function choose() {
  const p = await files.open({ title: '압축 파일 열기', filters: [{ name: '압축 파일', extensions: ['zip', '7z', 'rar', 'alz', 'egg', 'tar', 'tgz', 'gz', 'txz', 'xz', 'tzst', 'zst', 'tbz', 'bz2', 'iso', 'cab', 'deb', 'rpm', 'zipx', 'jar', '001', 'z01', 'exe'] }, { name: '모든 파일', extensions: ['*'] }] });
  if (p) open(p);
}

async function open(path, page = 0) {
  const r = await job('open', { path, page }, '여는 중');
  if (r) show(r.value);
  else if (!shown) start();
}

// ---- an archive ---------------------------------------------------------------------------------------------------

/** Folders that no item stands for are there too. */
function tree(items) {
  const root = { name: '', path: '', kind: 1, children: new Map(), size: 0, packed: 0 };
  const folder = path => {
    let at = root, end = 0;
    if (!path) return root;
    for (const part of path.split('/')) {
      end += part.length + 1;
      let next = at.children.get(part);
      if (!next) at.children.set(part, next = { name: part, path: path.slice(0, end - 1), kind: 1, children: new Map(), size: 0, packed: 0 });
      next.children ??= new Map();
      at = next;
    }
    return at;
  };
  items.forEach(([path, kind, bytes, packed, modified, locked, method, comment, crc], index) => {
    const cut = path.lastIndexOf('/');
    const up = folder(cut < 0 ? '' : path.slice(0, cut));
    if (kind === 1) return Object.assign(folder(path), { index, modified });
    // two files of one name are both there
    let name = path.slice(cut + 1), slot = name;
    while (up.children.has(slot)) slot += '\0';
    up.children.set(slot, { name, path, kind, index, size: bytes, packed, modified, locked, method, comment, crc });
  });
  const sum = n => {
    if (n.kind !== 1) return;
    for (const c of n.children.values()) { sum(c); n.size += c.size ?? 0; n.packed += c.packed ?? 0; }
  };
  sum(root);
  return root;
}
const below = n => n.kind === 1 ? [...(n.index == null ? [] : [n.index]), ...[...n.children.values()].flatMap(below)] : [n.index];

const ORDER = {
  name: (a, b) => a.name.localeCompare(b.name, 'ko', { numeric: true, sensitivity: 'base' }), size: (a, b) => (a.size ?? 0) - (b.size ?? 0),
  packed: (a, b) => (a.packed ?? 0) - (b.packed ?? 0), date: (a, b) => (a.modified ?? 0) - (b.modified ?? 0), method: (a, b) => (a.method ?? '').localeCompare(b.method ?? ''),
};

function show(archive, folder = '') {
  const same = shown?.archive.path === archive.path;
  const root = tree(archive.items);
  if (same) folder = shown.folder;
  shown = { archive, root, folder, find: '', sort: shown?.sort ?? 'name', down: shown?.down ?? false, rows: [], chosen: new Set(), at: 0, from: 0, drawn: '' };
  if (!nodeAt(folder)) shown.folder = '';
  settings.recent = [archive.path, ...settings.recent.filter(p => p !== archive.path)].slice(0, 20);
  save();
  here.setTitle(`${archive.name} - BioZip`);
  drawArchive();
}

function nodeAt(path) {
  let at = shown.root;
  for (const part of path ? path.split('/') : []) { at = at.children?.get(part); if (!at) return null; }
  return at;
}

let list, side, extractButton;
function drawArchive() {
  const a = shown.archive;
  extractButton = button('압축 풀기', () => extract(), { icon: 'out', kind: 'main', key: 'Control+E' });
  const search = h('input', { type: 'search', class: 'field search', placeholder: '이름 찾기', 'aria-label': '압축 파일에서 이름 찾기', oninput: e => { shown.find = e.target.value.trim(); refresh(); }, onkeydown: e => { if (e.key === 'Escape') { e.target.value = shown.find = ''; refresh(); list.focus(); } e.stopPropagation(); } });
  top(
    h('span', { class: 'split' }, extractButton, button('푸는 방법', e => extractMenu(e.currentTarget), { icon: 'down', kind: 'main icon' })),
    a.canModify && button('추가', e => menu(e.currentTarget, [{ label: '파일 추가', icon: 'file', act: () => add(false) }, { label: '폴더 추가', icon: 'folder', act: () => add(true) }]), { icon: 'plus' }),
    h('span', { class: 'space', 'data-tauri-drag-region': true }), search,
    button('세부 정보', () => { settings.side = !settings.side; save(); layout(); refresh(); }, { icon: 'side', kind: 'quiet icon' }),
    button('더 보기', e => archiveMenu(e.currentTarget), { icon: 'more', kind: 'quiet icon' }));
  const column = (name, label, kind) => h('button', { type: 'button', class: `${kind}`, onclick: () => { shown.down = shown.sort === name && !shown.down; shown.sort = name; refresh(); }, 'data-sort': name }, label);
  list = h('div', { class: 'list', tabindex: 0, role: 'listbox', 'aria-multiselectable': 'true', 'aria-label': '파일', onscroll: draw, onkeydown: keys, onclick: pick, ondblclick: enter, oncontextmenu: context });
  side = h('aside', { class: 'side', 'aria-label': '세부 정보' });
  $('view').replaceChildren(h('div', { class: 'archive' },
    h('section', { class: 'files' }, h('nav', { class: 'crumbs', 'aria-label': '위치' }),
      h('div', { class: 'columns' }, column('name', '이름', ''), column('size', '크기', 'number'), column('packed', '압축 크기', 'number c-packed'), column('date', '수정한 날짜', 'c-date'), column('method', '방식', 'c-method')), list), side));
  new ResizeObserver(draw).observe(list);
  layout();
  refresh();
  list.focus();
  const total = a.items.filter(i => i[1] !== 1);
  const page = h('select', { 'aria-label': '파일 이름의 문자', title: '파일 이름이 깨져 보이면 바꿔 보세요', onchange: e => open(a.path, +e.target.value) }, env.pages.map(([v, l]) => h('option', { value: v }, `이름: ${l}`)));
  page.value = a.page;
  $('status').hidden = false;
  $('status').replaceChildren(...[h('span', null, `파일 ${count(total.length)}개`), h('span', null, `${size(shown.root.size)} → ${size(a.size)}`),
    h('span', { class: 'comment cut', title: a.comment }, a.comment), h('span', { class: 'space' }),
    a.encrypted && h('span', null, '암호'), a.split && h('span', null, '분할'), h('span', null, a.format), /^(ZIP|TAR)/.test(a.format) && page].filter(Boolean));
}
function layout() {
  document.querySelector('.archive').classList.toggle('with-side', settings.side);
  side.hidden = !settings.side;
}

function refresh() {
  const s = shown;
  const order = (a, b) => (b.kind === 1) - (a.kind === 1) || (s.down ? -1 : 1) * ORDER[s.sort](a, b) || ORDER.name(a, b);
  if (s.find) {
    const want = s.find.normalize('NFC').toLowerCase(), found = [];
    const look = n => { for (const c of n.children.values()) { if (c.name.toLowerCase().includes(want)) found.push(c); if (c.kind === 1) look(c); } };
    look(s.root);
    s.rows = found.sort(order);
  } else s.rows = [...nodeAt(s.folder).children.values()].sort(order);
  s.chosen.clear();
  s.at = s.from = 0;
  s.drawn = '';
  const parts = s.folder ? s.folder.split('/') : [];
  const step = (label, path, last) => h('button', { type: 'button', class: 'cut', 'aria-current': last && !s.find ? 'location' : null, title: label, onclick: () => go(path) }, label);
  document.querySelector('.crumbs').replaceChildren(step(s.archive.name, '', !parts.length), ...parts.flatMap((p, i) => [icon('right', 14), step(p, parts.slice(0, i + 1).join('/'), i + 1 === parts.length)]),
    ...s.find ? [h('span', { class: 'soft', style: 'margin-inline-start:auto' }, `찾은 항목 ${count(s.rows.length)}개`)] : []);
  document.querySelectorAll('.columns button').forEach(b => { b.querySelector('svg')?.remove(); if (b.dataset.sort === s.sort) b.append(icon(s.down ? 'down' : 'up', 13)); });
  list.scrollTop = 0;
  draw();
  chosen();
}
function go(path) {
  shown.folder = path;
  if (shown.find) { shown.find = ''; document.querySelector('.search').value = ''; }
  refresh();
  list.focus();
}

const ROW = 34;
/** Only the rows in sight exist: an archive may have a hundred thousand. */
function draw() {
  const s = shown;
  if (!s || !list) return;
  const first = Math.max(0, Math.floor(list.scrollTop / ROW) - 6), last = Math.min(s.rows.length, first + Math.ceil(list.clientHeight / ROW) + 14);
  const now = `${first}-${last}`;
  if (s.drawn === now) return;
  s.drawn = now;
  if (!s.rows.length) return list.replaceChildren(h('p', { class: 'empty' }, s.find ? '찾는 이름의 파일이 없습니다.' : '빈 폴더입니다.'));
  // what gives the list its height stays: without it the place scrolled to would be lost
  let all = list.querySelector('.all');
  if (!all) list.replaceChildren(all = h('div', { class: 'all', role: 'presentation' }));
  all.style.height = `${s.rows.length * ROW}px`;
  const rows = [];
  for (let i = first; i < last; i++) {
    const n = s.rows[i];
    rows.push(h('div', { class: `item ${i === s.at ? 'here' : ''}`, id: `row${i}`, role: 'option', 'aria-selected': String(s.chosen.has(i)), 'data-row': i, 'data-folder': n.kind === 1, 'aria-setsize': s.rows.length, 'aria-posinset': i + 1, style: `top:${i * ROW}px` },
      h('span', { class: 'name', title: s.find ? n.path : n.name }, kindIcon(n.name, n.kind), h('span', { class: 'cut' }, n.name), n.locked && icon('lock', 13)),
      h('span', { class: 'number soft' }, size(n.size)), h('span', { class: 'number soft c-packed' }, n.packed ? size(n.packed) : ''),
      h('span', { class: 'soft c-date' }, date(n.modified)), h('span', { class: 'soft cut c-method' }, n.method ?? '')));
  }
  all.replaceChildren(...rows);
}
function chosen() {
  const s = shown;
  list.querySelectorAll('.item').forEach(e => { const i = +e.dataset.row; e.setAttribute('aria-selected', String(s.chosen.has(i))); e.classList.toggle('here', i === s.at); });
  list.setAttribute('aria-activedescendant', `row${s.at}`);
  extractButton.lastChild.textContent = s.chosen.size ? '선택 항목 풀기' : '압축 풀기';
  clearTimeout(chosen.wait);
  chosen.wait = setTimeout(drawSide, 90);
}
const picked = () => [...shown.chosen].sort((a, b) => a - b).map(i => shown.rows[i]);

function choose_(i, e) {
  const s = shown;
  const many = e.ctrlKey || e.metaKey;
  if (e.shiftKey) {
    if (!many) s.chosen.clear();
    for (let k = Math.min(s.from, i); k <= Math.max(s.from, i); k++) s.chosen.add(k);
  } else if (many) { if (!s.chosen.delete(i)) s.chosen.add(i); s.from = i; } else { s.chosen = new Set([i]); s.from = i; }
  s.at = i;
  chosen();
}
const rowOf = e => { const r = e.target.closest('.item'); return r ? +r.dataset.row : -1; };
function pick(e) {
  const i = rowOf(e);
  if (i >= 0) choose_(i, e);
  else { shown.chosen.clear(); chosen(); }
}
function enter(e) { const i = rowOf(e); if (i >= 0) into(shown.rows[i]); }
function into(n) {
  if (n.kind === 1) return go(n.path);
  job('launch', { index: n.index }, '여는 중');
}
function keys(e) {
  const s = shown, n = s.rows.length, page = Math.max(1, Math.floor(list.clientHeight / ROW) - 1);
  const to = { ArrowDown: s.chosen.size ? s.at + 1 : s.at, ArrowUp: s.at - 1, Home: 0, End: n - 1, PageDown: s.at + page, PageUp: s.at - page }[e.key];
  if (to != null && n) {
    e.preventDefault();
    const i = Math.max(0, Math.min(n - 1, to));
    if (i * ROW < list.scrollTop) list.scrollTop = i * ROW;
    if ((i + 1) * ROW > list.scrollTop + list.clientHeight) list.scrollTop = (i + 1) * ROW - list.clientHeight;
    draw();
    return choose_(i, { shiftKey: e.shiftKey });
  }
  if (e.key === 'Enter' && s.chosen.size) into(s.rows[s.at]);
  else if (e.key === ' ' && s.chosen.size && s.rows[s.at].kind === 0) { e.preventDefault(); viewer(); }
  else if (e.key === 'Backspace' && s.folder) go(s.folder.split('/').slice(0, -1).join('/'));
  else if (e.key === 'Delete' && s.chosen.size) removeItems();
  else if (e.key === 'F2' && s.chosen.size === 1) rename();
  else if (e.key === 'a' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); s.rows.forEach((_, i) => s.chosen.add(i)); chosen(); }
}
function context(e) {
  e.preventDefault();
  const i = rowOf(e);
  if (i < 0) return archiveMenu({ x: e.clientX, y: e.clientY });
  if (!shown.chosen.has(i)) choose_(i, {});
  const one = shown.chosen.size === 1, n = shown.rows[i], can = shown.archive.canModify;
  menu({ x: e.clientX, y: e.clientY }, [
    { label: '열기', act: () => into(n), off: !one }, { label: '크게 보기', key: 'Space', act: viewer, off: !one || n.kind !== 0 }, '-',
    { label: '선택 항목 풀기', icon: 'out', act: () => extract() }, { label: '다른 위치에 풀기', act: () => extractTo() }, '-',
    { label: '이름 바꾸기', key: 'F2', act: rename, off: !one || !can }, { label: '삭제', key: mac() ? '⌫' : 'Delete', icon: 'trash', danger: true, act: removeItems, off: !can },
  ]);
}

let previews = 0;
async function drawSide() {
  if (!settings.side || !shown) return;
  const s = shown, a = s.archive, all = picked(), n = all.length === 1 ? all[0] : null;
  const facts = pairs => h('dl', null, pairs.filter(p => p[1] !== '' && p[1] != null).map(([k, v]) => k ? [h('dt', null, k), h('dd', { class: 'can-select' }, v)] : h('h3', null, v)));
  const look = h('div', { class: 'preview' });
  const turn = ++previews;
  if (!all.length) {
    look.append(h('div', { class: 'center' }, h('div', null, kindIcon(shown.archive.name, 0, 128))));
    side.replaceChildren(look, facts([['', a.name], ['형식', a.format], ['크기', size(a.size)], ['푼 크기', size(s.root.size)], ['항목', `${count(a.items.length)}개`], ['설명', a.comment]]));
  } else if (!n) {
    look.append(h('div', { class: 'center' }, icon('copies', 128)));
    side.replaceChildren(look, facts([['', `${count(all.length)}개 선택`], ['크기', size(all.reduce((t, x) => t + (x.size ?? 0), 0))]]));
  } else {
    look.append(h('div', { class: 'center' }, kindIcon(n.name, n.kind, 128)));
    side.replaceChildren(look, facts([['', n.name], ['크기', size(n.size)], ['압축 크기', n.packed ? `${size(n.packed)}${n.size ? ` (${Math.round(n.packed / n.size * 100)}%)` : ''}` : ''],
      ['날짜', date(n.modified)], ['방식', n.method], ['CRC-32', n.crc], ['설명', n.comment], ['항목', n.kind === 1 ? `${count(n.children.size)}개` : '']]));
    if (n.kind !== 0) return;
    const r = await job('preview', { index: n.index }, '미리 보기', { quiet: true, silent: true });
    if (turn === previews && r) look.replaceChildren(view(r.value));
  }
}

function view(p) {
  const center = (...c) => h('div', { class: 'center' }, ...c);
  switch (p.kind) {
    case 'image': return center(h('img', { src: p.data, alt: '' }));
    case 'text': return h('pre', null, p.text, p.more && '\n…');
    case 'hex': return h('pre', { class: 'hex' }, p.text, p.more && '\n…');
    case 'csv': return table(rowsOf(p.text, p.tab ? '\t' : null));
    case 'table': return table(p.rows);
    case 'list': return h('div', { class: 'inner' }, h('p', { class: 'soft' }, `${p.format} · ${count(p.count)}개`), h('ul', null, p.items.map(([path, kind, n]) => h('li', null, h('span', { class: 'cut' }, path), h('span', { class: 'soft' }, kind === 1 ? '' : size(n))))));
    case 'locked': return center(h('div', null, icon('lock', 40), h('p', null, '암호가 걸려 있습니다.'), button('암호 입력', async () => { if (await job('test', {}, '암호 확인 중')) drawSide(); })));
    default: return center(p.text ?? '');
  }
}
const table = rows => h('table', null, rows.slice(0, 1000).map(r => h('tr', null, r.map(c => h('td', { title: c }, c)))));
function rowsOf(text, by) {
  const head = text.slice(0, text.indexOf('\n') >>> 0);
  by ??= [',', ';', '\t'].reduce((a, b) => head.split(b).length > head.split(a).length ? b : a);
  const rows = [[]];
  let cell = '', quoted = false;
  for (let i = 0; i < text.length && rows.length <= 1000; i++) {
    const c = text[i];
    if (quoted) { if (c !== '"') cell += c; else if (text[i + 1] === '"') { cell += c; i++; } else quoted = false; }
    else if (c === '"' && !cell) quoted = true;
    else if (c === by) { rows.at(-1).push(cell); cell = ''; }
    else if (c === '\n') { rows.at(-1).push(cell.replace(/\r$/, '')); cell = ''; rows.push([]); }
    else cell += c;
  }
  if (cell || rows.at(-1).length) rows.at(-1).push(cell);
  return rows.filter(r => r.length);
}

async function viewer() {
  let n = shown.rows[shown.at];
  const body = h('div', { class: 'preview', tabindex: 0, autofocus: true });
  const load = async () => {
    n = shown.rows[shown.at];
    body.closest('dialog').querySelector('h2').textContent = n.name;
    body.replaceChildren(h('div', { class: 'center' }, kindIcon(n.name, n.kind, 128)));
    const r = await job('preview', { index: n.index, large: true }, '크게 보기', { quiet: true, silent: true });
    if (r && shown.rows[shown.at] === n) body.replaceChildren(view(r.value));
  };
  const step = by => {
    for (let i = shown.at + by; i >= 0 && i < shown.rows.length; i += by) if (shown.rows[i].kind === 0) { choose_(i, {}); return load(); }
  };
  await dialog({
    title: n.name, body, wide: true, buttons: [['이전', () => { step(-1); }], ['다음', () => { step(1); }], ['닫기', true, 'main']],
    onopen: d => { load(); d.addEventListener('keydown', e => { if (e.key === 'ArrowLeft') step(-1); if (e.key === 'ArrowRight') step(1); if (e.key === ' ' && !e.target.matches('button')) { e.preventDefault(); d.close(); } }); },
  });
  list.focus();
}

// ---- what is done with it -----------------------------------------------------------------------------------------

function extractMenu(at) {
  menu(at, [
    { label: '여기에 풀기', act: () => extract({ target: 'here' }) }, { label: '압축 파일 이름 폴더에 풀기', icon: 'folder', act: () => extract({ target: 'name' }) },
    { label: '다른 위치에 풀기...', key: key('Ctrl+Shift+E'), act: extractTo },
  ]);
}
async function extract(more = {}) {
  const some = !more.whole && shown?.chosen.size > 0;
  const args = { target: settings.target, onConflict: settings.onConflict, skipSame: settings.skipSame, deleteAfter: settings.deleteAfter && !some, ...more };
  if (some) Object.assign(args, { picks: picked().flatMap(below), base: shown.find ? '' : shown.folder, target: more.target ?? (args.target === 'auto' && shown.chosen.size > 1 ? 'name' : args.target) });
  const r = await job('extract', args, '압축 푸는 중', { notes: true });
  if (!r) return false;
  if (settings.openAfter) invoke('reveal', { path: r.value.folder });
  toast(['압축을 풀었습니다.', r.value.skipped && `이미 있던 파일 ${count(r.value.skipped)}개는 그대로 두었습니다.`, ...r.notes].filter(Boolean).join(' '), '폴더 열기', () => invoke('reveal', { path: r.value.folder }));
  if (args.deleteAfter && shown && !(await invoke('look', { paths: [shown.archive.path] }))[0].exists) start();
  return true;
}
async function extractTo() {
  const a = shown.archive;
  const parent = (await invoke('look', { paths: [a.path] }))[0].folder;
  const folder = h('input', { class: 'field', name: 'folder', value: parent, 'aria-label': '풀 폴더' });
  const f = h('form', { class: 'form' },
    line('풀 폴더', folder, button('찾아보기', async () => { const p = await files.open({ directory: true, defaultPath: folder.value }); if (p) folder.value = p; })),
    line('폴더 만들기', choice('target', [['auto', '필요할 때만'], ['name', '압축 파일 이름으로'], ['here', '만들지 않기']], settings.target)),
    line('같은 이름이 있으면', choice('onConflict', CONFLICTS, settings.onConflict)),
    check('메일용으로 바꾼 확장자 되돌리기', 'mailBack', false, '.ex_ 를 .exe 처럼 원래 이름으로 풉니다.'),
    check('다 풀면 압축 파일을 휴지통으로 옮기기', 'deleteAfter', settings.deleteAfter));
  const v = await dialog({ title: '다른 위치에 풀기', body: f, buttons: [['취소', null], ['압축 풀기', () => folder.value ? read(f) : undefined, 'main']] });
  if (v) extract(v);
}
const CONFLICTS = [['ask', '물어보기'], ['skip', '건너뛰기'], ['overwrite', '덮어쓰기'], ['rename', '둘 다 남기기'], ['newer', '더 새로운 파일만 덮어쓰기']];

/** The named fields of a form. */
function read(form) {
  const v = {};
  for (const e of form.elements) if (e.name) v[e.name] = e.type === 'checkbox' ? e.checked : e.type === 'range' || e.type === 'number' ? +e.value : e.value;
  return v;
}

const lookOf = () => ({ exclude: settings.exclude, gitignore: settings.gitignore, links: settings.links, threads: settings.threads, utf8: settings.utf8, level: settings.level });
async function add(folder, given) {
  const p = given ?? await files.open({ multiple: true, directory: folder, title: folder ? '폴더 추가' : '파일 추가' });
  if (!p?.length) return;
  const all = [p].flat(), names = new Set(nodeAt(shown.folder).children.keys());
  const same = (await invoke('look', { paths: all })).filter(f => names.has(f.name.normalize('NFC')) && !f.isFolder);
  if (same.length && !await sure('같은 이름의 파일이 있습니다', `압축 파일에 있는 ${same.map(s => s.name).slice(0, 5).join(', ')}${same.length > 5 ? ` 등 ${same.length}개` : ''}를 바꿉니다.`, '바꾸기')) return;
  const r = await job('add', { ...lookOf(), files: all, into: shown.folder }, '추가하는 중');
  if (r) { show(r.value); toast('추가했습니다.'); }
}
async function removeItems() {
  if (!shown.archive.canModify || !shown.chosen.size) return;
  const all = picked();
  if (!await sure('압축 파일에서 삭제', `${all.length === 1 ? `'${all[0].name}'` : `${count(all.length)}개 항목`}을(를) 압축 파일에서 지웁니다. 되돌릴 수 없습니다.`, '삭제')) return;
  const r = await job('delete', { picks: all.flatMap(below) }, '삭제하는 중');
  if (r) show(r.value);
}
async function rename() {
  if (!shown.archive.canModify) return;
  const n = picked()[0], field = h('input', { class: 'field', value: n.name, autofocus: true, 'aria-label': '새 이름' });
  const v = await dialog({ title: '이름 바꾸기', body: h('div', { class: 'form' }, field), buttons: [['취소', null], ['바꾸기', () => field.value.trim() && !/[\\/]/.test(field.value) ? field.value.trim() : undefined, 'main']],
    onopen: () => field.setSelectionRange(0, n.kind === 1 || n.name.lastIndexOf('.') < 1 ? n.name.length : n.name.lastIndexOf('.')) });
  if (!v || v === n.name) return;
  const r = await job('rename', { from: n.path, to: n.path.slice(0, n.path.length - n.name.length) + v }, '이름 바꾸는 중');
  if (r) show(r.value);
}

function archiveMenu(at) {
  const a = shown.archive;
  menu(at, [
    { label: '테스트', icon: 'repair', act: async () => { const r = await job('test', {}, '테스트하는 중'); if (r && !r.problems.length) toast(`이상이 없습니다. 파일 ${count(r.value.count)}개를 확인했습니다.`); } },
    { label: '폴더와 비교', icon: 'copies', act: compare }, { label: '체크섬', icon: 'sum', act: () => checksums(a.path) }, '-',
    { label: '다른 형식으로 변환', icon: 'convert', act: () => convert(a.path) }, { label: '암호 변경', icon: 'lock', act: password, off: a.split || !/^(ZIP|7Z)$/.test(a.format) },
    { label: '설명 편집', icon: 'text', act: comment, off: !a.canModify }, '-',
    { label: '폴더에서 보기', icon: 'folder', act: () => invoke('reveal', { path: a.path }) }, { label: '다른 이름으로 저장', act: saveAs, off: a.split },
    { label: '닫기', icon: 'close', key: key('Ctrl+W'), act: start }, { label: '압축 파일 삭제', icon: 'trash', danger: true, act: discard },
  ]);
}
async function comment() {
  const field = h('textarea', { class: 'field', rows: 6, value: shown.archive.comment, autofocus: true, 'aria-label': '설명' });
  const v = await dialog({ title: '설명 편집', body: field, buttons: [['취소', null], ['저장', () => ({ text: field.value }), 'main']] });
  const r = v && await job('comment', { comment: v.text }, '저장하는 중');
  if (r) show(r.value);
}
async function password() {
  const field = h('input', { class: 'field', type: 'password', autofocus: true, autocomplete: 'new-password', 'aria-label': '새 암호' });
  const v = await dialog({ title: '암호 변경', body: h('div', { class: 'form' }, line('새 암호', field), reveal(field), h('p', { class: 'hint' }, '비워 두면 암호를 없앱니다. 암호를 잊으면 파일을 꺼낼 방법이 없습니다.')), buttons: [['취소', null], ['바꾸기', () => ({ new: field.value }), 'main']] });
  const r = v && await job('password', v, '암호 바꾸는 중');
  if (r) { show(r.value); toast(v.new ? '암호를 바꿨습니다.' : '암호를 없앴습니다.'); }
}
async function saveAs() {
  const to = await files.save({ defaultPath: shown.archive.path });
  if (to && to !== shown.archive.path && await job('copy', { to }, '저장하는 중')) open(to);
}
async function discard() {
  if (await sure('압축 파일 삭제', `'${shown.archive.name}'을(를) 휴지통으로 옮깁니다.`, '휴지통으로 옮기기') && await job('discard', {}, '옮기는 중')) start();
}
async function compare() {
  const folder = await files.open({ directory: true, title: '비교할 폴더' });
  const r = folder && await job('compare', { folder }, '비교하는 중', { silent: false });
  if (!r) return;
  const v = r.value, groups = [['내용이 다른 파일', v.different], ['압축 파일에만 있는 파일', v.onlyArchive], ['폴더에만 있는 파일', v.onlyFolder], ['비교하지 못한 파일', v.failed]].filter(g => g[1].length);
  dialog({ title: groups.length ? '다른 점이 있습니다' : '모두 같습니다', body: h('div', { class: 'form' }, h('p', null, `내용이 같은 파일 ${count(v.same)}개`),
    groups.map(([name, all]) => h('section', null, h('h3', null, `${name} ${count(all.length)}개`), h('ul', { class: 'rows problems can-select' }, all.slice(0, 500).map(p => h('li', null, p)))))), buttons: [['확인', true, 'main']] });
}

// ---- making archives ----------------------------------------------------------------------------------------------

async function compress(given) {
  let all = [...given], named = false, folder = '';
  const items = h('ul', { class: 'rows', style: 'max-height:170px' });
  const target = h('input', { class: 'field', name: 'target', 'aria-label': '압축 파일 이름' });
  const place = h('span', { class: 'cut', style: 'flex:1;align-self:center' });
  const into = f => { folder = f; place.textContent = place.title = f; };
  const format = choice('format', formats(), formats().some(f => f[0] === settings.format) ? settings.format : 'zip');
  const secret = h('input', { class: 'field', type: 'password', name: 'password', autocomplete: 'new-password', placeholder: '걸지 않음' });
  const level = h('input', { type: 'range', name: 'level', min: 0, max: 9, value: settings.level, style: 'flex:1' }), told = h('output', { class: 'soft', style: 'width:78px;text-align:end' });
  const note = h('small', null), split = h('input', { class: 'field', name: 'split', list: 'sizes', placeholder: '나누지 않음' });
  const redraw = async () => {
    const seen = await invoke('look', { paths: all });
    items.hidden = rest.hidden = !all.length;
    empty.hidden = !!all.length;
    items.replaceChildren(...seen.map(f => h('li', null, kindIcon(f.name, f.isFolder ? 1 : 0), h('span', { class: 'name cut', title: f.path }, f.name), h('span', { class: 'soft' }, f.isFolder ? '폴더' : size(f.size)),
      button(`${f.name} 빼기`, () => { all = all.filter(p => p !== f.path); redraw(); }, { icon: 'close', kind: 'quiet icon' }))));
    if (!all.length) return;
    const [to] = await invoke('look', { paths: [await invoke('suggest', { files: all, format: format.value, into: folder || null })] });
    if (!folder) into(to.folder);
    if (!named) target.value = to.name;
  };
  const change = () => {
    told.textContent = LEVELS[level.value];
    note.textContent = FORMAT_NOTES[format.value] ?? '';
    secret.disabled = !LOCKABLE.includes(format.value);
    level.disabled = ['tar', 'iso'].includes(format.value);
    if (secret.disabled) secret.value = '';
  };
  const more = async directory => { const p = await files.open({ multiple: true, directory }); if (p) { all = [...new Set([...all, ...[p].flat()])]; redraw(); } };
  const ending = () => ({ zstdzip: 'zip', tgz: 'tar.gz', txz: 'tar.xz', tzst: 'tar.zst' }[format.value] ?? format.value);
  target.addEventListener('input', () => { named = true; });
  format.addEventListener('change', () => {
    change();
    if (named) target.value = target.value.replace(/(\.tar)?\.[^./\\]*$/, '') + '.' + ending();
    else redraw();
  });
  level.addEventListener('input', change);
  const rest = h('div', { class: 'form' },
    line('압축 파일 이름', target),
    line('저장할 폴더', place, button('폴더 바꾸기', async () => { const p = await files.open({ directory: true, title: '저장할 폴더', defaultPath: folder }); if (p) { into(p); redraw(); } })),
    line('형식', h('span', null, format, note)), line('압축 수준', level, told), line('암호', secret),
    h('details', null, h('summary', null, '고급 옵션'), h('div', { class: 'form' },
      line('나누기', h('span', null, split, h('datalist', { id: 'sizes' }, ['10MB', '20MB', '100MB', '700MB', '4GB'].map(v => h('option', { value: v }))))),
      line('뺄 파일', h('input', { class: 'field', name: 'exclude', value: settings.exclude, placeholder: '*.tmp; build/' })),
      line('설명', h('input', { class: 'field', name: 'comment', placeholder: 'ZIP에만 남습니다' })),
      check('.gitignore에 적힌 파일 빼기', 'gitignore', settings.gitignore), check('실행 파일 확장자를 메일용으로 바꾸기', 'mailNames', false, '압축 파일 안에서만 .exe가 .ex_로 바뀝니다.'),
      check('항목마다 압축 파일 따로 만들기', 'each', false), check('압축한 뒤 테스트', 'testAfter', settings.testAfter), check('압축한 뒤 원본을 휴지통으로 옮기기', 'deleteSources', false, '압축에 제대로 들어간 파일만 옮깁니다.'))));
  const empty = h('p', { class: 'soft' }, '압축할 파일이나 폴더를 고르세요. 이 창에 끌어다 놓아도 됩니다.');
  const f = h('form', { class: 'form' }, empty, items,
    h('div', { class: 'with' }, button('파일 추가', () => more(false), { icon: 'file' }), button('폴더 추가', () => more(true), { icon: 'folder' })), rest);
  change();
  redraw();
  compress.add = p => { all = [...new Set([...all, ...p])]; redraw(); };
  const v = await dialog({
    title: '새로 압축', body: f, onclose: () => { compress.add = null; },
    buttons: [['취소', null], ['압축 시작', async () => {
      if (!all.length) return void toast('압축할 파일을 추가해 주세요.');
      let name = target.value.trim();
      if (!name) return void target.focus();
      if (![ending(), format.value].some(e => name.toLowerCase().endsWith('.' + e))) name += '.' + ending();
      if (/[\\/]/.test(name) || (folder.includes('\\') && /[:*?"<>|]/.test(name))) return void toast('파일 이름에 쓸 수 없는 글자가 있습니다.');
      const v = read(f);
      v.target = folder + (/[\\/]$/.test(folder) ? '' : folder.includes('\\') ? '\\' : '/') + name;
      v.volume = bytes(v.split);
      if (v.volume == null) return void toast('나눌 크기를 10MB처럼 적어 주세요.');
      if (v.deleteSources && !await sure('원본을 휴지통으로 옮길까요?', '압축이 끝나면 원본 파일을 휴지통으로 옮깁니다. 휴지통이 없는 디스크의 파일은 그대로 둡니다.', '옮기기')) return;
      if (v.each || !(await invoke('look', { paths: [v.target] }))[0].exists) return v;
      const free = await invoke('unused', { path: v.target });
      // only an archive may be replaced, and never one that is to be packed itself
      const replace = !all.includes(v.target);
      const act = await dialog({
        title: '같은 이름의 파일이 이미 있습니다', body: h('p', null, `'${free.slice(folder.length).replace(/^[\\/]/, '')}'(으)로 저장하면 둘 다 남습니다.`),
        buttons: [['취소', null], ...(replace ? [['바꾸기', 'replace', 'danger']] : []), ['둘 다 남기기', 'keep', 'main']],
      });
      if (!act) return;
      if (act === 'keep') v.target = free;
      return v;
    }, 'main']],
  });
  if (!v) return;
  Object.assign(settings, { format: v.format, level: v.level });
  save();
  const r = await job('create', { ...lookOf(), ...v, files: all }, '압축하는 중');
  if (!r) return;
  const made = r.value.made;
  toast(made.length > 1 ? `압축 파일 ${made.length}개를 만들었습니다.` : '압축 파일을 만들었습니다.', '폴더 열기', () => invoke('reveal', { path: made[0] }));
  if (made.length === 1 && !v.format.match(/^(gz|xz|zst|exe)$/)) open(made[0]);
}
function bytes(text) {
  if (!text.trim()) return 0;
  const m = /^\s*([\d.]+)\s*([kmg])?b?\s*$/i.exec(text);
  return m ? Math.round(m[1] * 1024 ** ({ k: 1, m: 2, g: 3 }[m[2]?.toLowerCase()] ?? 2)) : null;
}

async function store(given) {
  const p = given ?? await files.open({ directory: true, multiple: true, title: '보관할 폴더' });
  if (!p?.length) return;
  const r = await job('store', { ...lookOf(), gitignore: false, level: 5, files: [p].flat(), storeFolder: settings.storeFolder }, '폴더 보관 중');
  if (!r) return false;
  const v = r.value;
  const n = v.reduce((t, x) => t + x.added + x.changed, 0);
  toast(n ? `파일 ${count(n)}개를 새로 담았습니다.` : '바뀐 파일이 없습니다.', '폴더 열기', () => invoke('reveal', { path: v[0].zip }));
  return true;
}
async function convert(given) {
  const p = given ?? await files.open({ title: '변환할 압축 파일' });
  if (!p) return;
  const format = choice('format', formats().filter(f => !['gz', 'xz', 'zst'].includes(f[0])), 'zip');
  const v = await dialog({ title: '다른 형식으로 변환', body: h('div', { class: 'form' }, h('p', { class: 'can-select' }, p), line('바꿀 형식', format), h('p', { class: 'hint' }, '원본은 그대로 둡니다. 암호가 걸려 있으면 새 파일에도 같은 암호를 겁니다.')), buttons: [['취소', null], ['변환 시작', () => format.value, 'main']] });
  const r = v && await job('convert', { ...lookOf(), path: p, format: v }, '변환하는 중');
  if (r) open(r.value.made[0]);
}
async function repair(given) {
  const p = typeof given === 'string' ? given : await files.open({ title: '손상된 ZIP', filters: [{ name: 'ZIP', extensions: ['zip', 'jar', 'exe'] }, { name: '모든 파일', extensions: ['*'] }] });
  const r = p && await job('repair', { path: p }, '복구하는 중');
  if (r) { toast(`온전한 파일 ${count(r.value.count)}개를 새 ZIP에 담았습니다.`); open(r.value.made[0]); }
}
async function checksums(given) {
  const p = given ?? await files.open({ title: '체크섬을 볼 파일' });
  const r = p && await job('checksums', { path: p }, '계산하는 중');
  if (!r) return;
  const field = h('input', { class: 'field', placeholder: '받은 값을 붙여 넣으면 비교합니다', 'aria-label': '비교할 값' }), told = h('p', { role: 'status' });
  field.addEventListener('input', () => {
    const v = field.value.replace(/\s/g, '').toLowerCase(), hit = r.value.sums.find(s => s[1] === v);
    told.textContent = !v ? '' : hit ? `${hit[0]} 값과 같습니다.` : '같은 값이 없습니다.';
    told.style.color = hit ? 'var(--accent)' : 'var(--danger)';
  });
  dialog({ title: '체크섬', body: h('div', { class: 'form' }, h('p', { class: 'can-select' }, p), h('ul', { class: 'rows' }, r.value.sums.map(([n, v]) => h('li', null, h('span', { class: 'soft', style: 'width:64px;flex:none' }, n), h('code', { class: 'can-select name', style: 'overflow-wrap:anywhere;font-size:12px' }, v)))), field, told), buttons: [['닫기', true, 'main']] });
}
async function duplicates() {
  const p = await files.open({ directory: true, multiple: true, title: '같은 파일을 찾을 폴더' });
  const r = p?.length && await job('duplicates', { folders: [p].flat(), min: 1 }, '같은 파일 찾는 중');
  if (!r) return;
  const groups = Object.values(r.value);
  if (!groups.length) return toast('내용이 같은 파일이 없습니다.');
  const body = h('div', { class: 'form' }, h('p', null, `같은 파일 ${count(groups.length)}묶음, 하나씩만 남기면 ${size(groups.reduce((t, g) => t + g.size * (g.paths.length - 1), 0))}를 줄일 수 있습니다.`),
    h('p', { class: 'hint' }, '지울 파일에 체크하세요. 묶음마다 하나는 남겨야 합니다. 프로그램이 설치된 폴더에서는 쓰지 마세요.'),
    groups.slice(0, 300).map((g, i) => h('fieldset', { 'data-group': i, style: 'content-visibility:auto;contain-intrinsic-height:auto 90px' }, h('legend', null, `${size(g.size)} × ${g.paths.length}`),
      g.paths.map((path, k) => h('label', { class: 'check' }, h('input', { type: 'checkbox', value: path, checked: k > 0 }), h('span', null, path))))));
  const v = await dialog({ title: '중복 파일', body, wide: false, buttons: [['닫기', null], ['선택한 파일을 휴지통으로', async () => {
    const chosen = [...body.querySelectorAll('fieldset')].map(f => { const on = [...f.querySelectorAll('input')]; return { keep: on.find(i => !i.checked)?.value, remove: on.filter(i => i.checked).map(i => i.value) }; }).filter(g => g.remove.length);
    if (chosen.some(g => !g.keep)) return void toast('묶음마다 파일 하나는 남겨 주세요.');
    const n = chosen.reduce((t, g) => t + g.remove.length, 0);
    return n && await sure('휴지통으로 옮길까요?', `파일 ${count(n)}개를 옮깁니다. 옮기기 전에 내용이 같은지 다시 확인합니다.`, '옮기기') ? chosen : undefined;
  }, 'danger']] });
  const done = v && await job('trash', { groups: v }, '옮기는 중');
  if (done) toast(`파일 ${count(Object.values(done.value).length)}개를 휴지통으로 옮겼습니다.`);
}

// ---- settings -----------------------------------------------------------------------------------------------------

async function register(menu, files) {
  try { env.integration = await invoke('integrate', { menu, files }); return true; } catch (e) { toast(`Windows에 등록하지 못했습니다: ${e}`); }
}
/** Which formats BioZip offers itself for, and the way to the page where Windows lets the user choose it. */
function fileTypes() {
  const { all, files, defaults } = env.integration;
  const boxes = all.map(e => h('input', { type: 'checkbox', value: e, checked: files.includes(e) }));
  const used = all.map(() => h('small', null));
  const chosen = () => boxes.filter(b => b.checked).map(b => b.value);
  const mark = defaults => all.forEach((e, i) => { used[i].textContent = defaults.includes(e) ? '사용 중' : ''; });
  const every = on => boxes.forEach(b => { b.checked = on; });
  mark(defaults);
  // back from Windows' page: show what was chosen there
  const back = async () => {
    if (!boxes[0].isConnected) return removeEventListener('focus', back);
    env.integration = await invoke('integration');
    mark(env.integration.defaults);
  };
  addEventListener('focus', back);
  const go = async () => {
    if (!chosen().length) return toast('아이콘을 바꿀 확장자를 먼저 고르세요.');
    if (!await register(env.integration.menu, chosen())) return;
    try { await invoke('default_apps'); } catch (e) { toast(`Windows 설정을 열지 못했습니다: ${e}`); }
  };
  return { chosen, view: [
    h('p', { class: 'hint' }, 'BioZip으로 열고 아이콘도 바꿀 확장자를 고르세요. 기본 앱 지정은 Windows 설정에서 직접 하셔야 합니다.'),
    h('div', { class: 'types' }, all.map((e, i) => h('label', null, boxes[i], kindIcon(`a.${e}`, 0, 40), h('span', null, e.toUpperCase(), used[i])))),
    h('div', { class: 'with' }, button('모두 선택', () => every(true)), button('모두 해제', () => every(false)), button('등록하고 기본 앱 설정 열기', go, { kind: 'main' })),
    h('p', { class: 'hint' }, "열린 Windows 설정에서 확장자를 누르고 BioZip을 고르면 아이콘이 바뀝니다. BioZip 화면이 바로 나오지 않으면 앱 목록에서 BioZip을 찾으세요."),
  ] };
}
async function options() {
  const s = settings, folder = h('input', { class: 'field', name: 'storeFolder', value: s.storeFolder, placeholder: '보관할 폴더 옆' });
  const group = (name, ...c) => h('fieldset', null, h('legend', null, name), c);
  if (env.integration) env.integration = await invoke('integration');
  const types = env.integration && fileTypes();
  const f = h('form', { class: 'form' },
    types && group('파일 연결과 아이콘', types.view),
    group('화면', line('색상', choice('theme', [['auto', '시스템 설정에 따름'], ['light', '밝게'], ['dark', '어둡게']], s.theme)), check('새 버전이 있으면 알리기', 'checkUpdates', s.checkUpdates)),
    group('압축 풀기', line('폴더 만들기', choice('target', [['auto', '필요할 때만'], ['name', '항상'], ['here', '만들지 않기']], s.target)), line('같은 이름이 있으면', choice('onConflict', CONFLICTS, s.onConflict)),
      check('내용이 같은 파일은 건너뛰기', 'skipSame', s.skipSame), check('다 풀면 폴더 열기', 'openAfter', s.openAfter), check('다 풀면 압축 파일을 휴지통으로 옮기기', 'deleteAfter', s.deleteAfter)),
    group('압축하기', line('CPU 스레드', h('input', { class: 'field', type: 'number', name: 'threads', min: 0, max: 256, value: s.threads, title: '0이면 모두 씁니다' })), line('뺄 파일', h('input', { class: 'field', name: 'exclude', value: s.exclude })),
      line('링크', choice('links', [['keep', mac() ? '링크로 담기' : '링크로 담기 (Windows에서는 빼기)'], ['skip', '빼기'], ['follow', '따라가서 내용 담기']], s.links)), check('.gitignore에 적힌 파일 빼기', 'gitignore', s.gitignore),
      check('ZIP 파일 이름을 유니코드로 저장', 'utf8', s.utf8, '아주 오래된 프로그램에서 한글 이름이 깨질 때만 끄세요.'), check('압축한 뒤 테스트', 'testAfter', s.testAfter)),
    group('폴더 보관', line('위치', folder, button('찾아보기', async () => { const p = await files.open({ directory: true }); if (p) folder.value = p; }))),
    env.integration && group('Windows 탐색기', check('오른쪽 단추 메뉴에 넣기', 'menu', env.integration.menu, 'Windows 11에서는 추가 옵션 표시를 누르면 나옵니다.')));
  const v = await dialog({ title: '환경 설정', body: f, buttons: [['취소', null], ['저장', () => read(f), 'main']] });
  if (!v) return;
  if (env.integration && (v.menu !== env.integration.menu || `${types.chosen()}` !== `${env.integration.files}`)) await register(v.menu, types.chosen());
  delete v.menu;
  Object.assign(settings, v);
  save();
  theme();
}
function about() {
  dialog({ title: 'BioZip', body: h('div', { class: 'form' }, h('p', null, `버전 ${env.version}`), h('p', null, 'biome과 ZIP을 합친 이름입니다. 여러 파일이 한곳에서 어울려 사는 작은 생태계라는 뜻을 담았습니다.'),
    h('p', { class: 'hint' }, 'MIT 라이선스. Youngje Ahn(civilian7)의 lumiZip을 바탕으로 Rust로 새로 만들었습니다. RAR 풀기에는 Alexander Roshal의 UnRAR 소스를 씁니다. 글꼴은 Pretendard GOV입니다.')),
    first: button('소스 보기', () => invoke('visit', { url: HOME }), { kind: 'quiet first' }), buttons: [['업데이트 확인', () => { update(true); }], ['닫기', true, 'main']] });
}
async function update(asked) {
  try {
    const all = await (await fetch('https://api.github.com/repos/databiome/lumiStudio-samples/releases?per_page=20')).json();
    const parts = v => v.split('.').map(Number), mine = parts(env.version);
    const newest = all.filter(r => r.tag_name?.startsWith('biozip-v') && !r.draft && !r.prerelease).map(r => ({ v: r.tag_name.slice(8), url: r.html_url }))[0];
    const d = newest && parts(newest.v).map((n, i) => n - mine[i]).find(n => n);
    if (d > 0) toast(`새 버전 ${newest.v}이(가) 나왔습니다.`, '보기', () => invoke('visit', { url: newest.url }));
    else if (asked) toast('가장 새로운 버전입니다.');
  } catch { if (asked) toast('업데이트를 확인하지 못했습니다. 인터넷 연결을 확인해 주세요.'); }
}

// ---- the window ---------------------------------------------------------------------------------------------------

async function dropped(paths) {
  if (!paths.length) return;
  if (compress.add) return compress.add(paths);
  if (document.querySelector('dialog[open]')) return;
  if (shown?.archive.canModify) {
    const seen = await invoke('look', { paths });
    if (!(seen.length === 1 && seen[0].archive)) return add(false, paths);
  }
  const seen = await invoke('look', { paths });
  if (seen.every(f => f.archive && !f.isFolder)) {
    open(paths[0]);
    if (paths.length > 1) invoke('new_window', { files: paths.slice(1) });
  } else compress(paths);
}

addEventListener('keydown', e => {
  if (!(e.ctrlKey || e.metaKey) || document.querySelector('dialog[open]')) return;
  const act = { o: choose, n: () => compress([]), ',': options, w: () => shown ? start() : here.close(), e: () => shown && (e.shiftKey ? extractTo() : extract()), f: () => document.querySelector('.search')?.focus() }[e.key.toLowerCase()];
  if (act) { e.preventDefault(); act(); }
});
addEventListener('contextmenu', e => { if (!e.target.closest('input, textarea, .can-select, pre')) e.preventDefault(); });

env = await invoke('startup');
settings = { ...DEFAULTS, ...env.settings };
document.documentElement.dataset.system = env.system;
theme();
await loadMark();
listen('progress', e => running.get(e.payload.id)?.update(e.payload), { target: here.label });
listen('ask', e => question(e.payload), { target: here.label });
listen('opened', e => dropped(e.payload), { target: here.label });
listen('tauri://drag-enter', () => {
  if (document.querySelector('dialog[open]') && !compress.add) return;
  $('drop').firstChild.textContent = compress.add ? '압축할 목록에 추가' : shown?.archive.canModify ? '압축 파일에 추가' : '열거나 압축하기';
  $('drop').hidden = !!compress.add;
}, { target: here.label });
listen('tauri://drag-leave', () => { $('drop').hidden = true; }, { target: here.label });
listen('tauri://drag-drop', e => { $('drop').hidden = true; dropped(e.payload.paths); }, { target: here.label });

const [first, ...rest] = env.files;
if (env.mode === 'compress') { start(); compress(env.files); }
else if (env.mode === 'store' && first) { start(); if (await store(env.files) !== false) setTimeout(() => here.close(), 2500); }
else if (env.mode.startsWith('extract') && first) {
  start();
  let fine = true;
  for (const path of env.files) fine = await extract({ path, whole: true, target: env.mode === 'extract' ? 'auto' : 'here' }) && fine;
  if (fine) setTimeout(() => here.close(), 1200);
} else {
  start();
  if (first) dropped(env.files);
}
if (settings.checkUpdates) update(false);
