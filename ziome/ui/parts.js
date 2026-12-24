// Small things every view uses: elements, icons, menus, dialogs, texts.

/** An element. Texts are always texts: names from archives never become markup. */
export function h(tag, props, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props ?? {})) {
    if (v == null || v === false) continue;
    if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (k === 'class') e.className = v;
    else if (k === 'value' || k === 'checked' || k === 'indeterminate') e[k] = v;
    else e.setAttribute(k, v === true ? '' : v);
  }
  e.append(...children.flat(9).filter(c => c != null && c !== false));
  return e;
}

const PATHS = {
  folder: 'M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z',
  file: 'M6 3h8l4 4v14H6zM14 3v4h4',
  image: 'M4 5h16v14H4zM4 16l5-5 4 4 2-2 5 5M15 9h.01',
  text: 'M6 3h8l4 4v14H6zM14 3v4h4M9 12h6M9 16h6',
  archive: 'M6 3h12v18H6zM12 3v2M12 7v2M12 11v2M10.5 15h3v3h-3z',
  link: 'M10 14a4 4 0 0 0 6 0l3-3a4 4 0 0 0-6-6l-1 1M14 10a4 4 0 0 0-6 0l-3 3a4 4 0 0 0 6 6l1-1',
  right: 'M9 6l6 6-6 6', down: 'M6 9l6 6 6-6', up: 'M6 15l6-6 6 6',
  more: 'M5 12h.01M12 12h.01M19 12h.01',
  close: 'M6 6l12 12M18 6L6 18',
  plus: 'M12 5v14M5 12h14',
  out: 'M12 3v12M7 10l5 5 5-5M4 20h16',
  trash: 'M4 7h16M9 7V4h6v3M6 7l1 14h10l1-14',
  side: 'M4 5h16v14H4zM15 5v14',
  settings: 'M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4',
  repair: 'M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6zM9 12l2 2 4-4',
  copies: 'M8 8h12v12H8zM16 8V4H4v12h4',
  convert: 'M4 9h14l-4-4M20 15H6l4 4',
  sum: 'M5 9h14M5 15h14M10 4L8 20M16 4l-2 16',
  store: 'M4 4h16v5H4zM5 9v11h14V9M10 13h4',
  lock: 'M6 11h12v9H6zM8.5 11V8a3.5 3.5 0 0 1 7 0v3',
};
export function icon(name, size = 18) {
  const ns = 'http://www.w3.org/2000/svg';
  const s = document.createElementNS(ns, 'svg');
  for (const [k, v] of Object.entries({ viewBox: '0 0 24 24', width: size, height: size, fill: 'none', stroke: 'currentColor', 'stroke-width': name === 'more' ? 3 : 1.7, 'stroke-linecap': 'round', 'stroke-linejoin': 'round', 'aria-hidden': 'true' })) s.setAttribute(k, v);
  const p = document.createElementNS(ns, 'path');
  p.setAttribute('d', PATHS[name] ?? PATHS.file);
  s.append(p);
  return s;
}

let markSource;
export async function loadMark() {
  markSource = new DOMParser().parseFromString(await (await fetch('mark.svg')).text(), 'image/svg+xml').documentElement;
}
export function mark(size) {
  const m = document.importNode(markSource, true);
  m.setAttribute('width', size * .46);
  m.setAttribute('height', size);
  m.setAttribute('aria-hidden', 'true');
  return m;
}

export function button(label, act, { icon: i, kind = '', title, disabled, key } = {}) {
  return h('button', { type: 'button', class: `button ${kind}`, onclick: act, title: title ?? (kind.includes('icon') ? label : null), 'aria-label': kind.includes('icon') ? label : null, disabled, 'aria-keyshortcuts': key },
    i && icon(i), kind.includes('icon') ? null : label);
}

const EXT = {
  image: 'png jpg jpeg gif webp bmp svg ico avif heic tif tiff',
  archive: 'zip 7z rar alz egg tar tgz gz txz xz tzst zst tbz bz2 iso cab deb rpm zipx jar apk',
  text: 'txt md csv tsv json xml html htm css js ts rs py java c cpp h pas sql yml yaml toml ini log sh bat ps1 doc docx hwp hwpx pdf xls xlsx ppt pptx',
};
export function fileIcon(name, kind) {
  if (kind === 1) return 'folder';
  if (kind === 2) return 'link';
  const ext = name.slice(name.lastIndexOf('.') + 1).toLowerCase();
  return Object.keys(EXT).find(k => EXT[k].split(' ').includes(ext)) ?? 'file';
}

export function size(n) {
  if (n == null) return '';
  let u = 0;
  while (n >= 1024 && u < 4) { n /= 1024; u++; }
  return `${u === 0 || n >= 100 ? Math.round(n) : n.toFixed(n >= 10 ? 1 : 2)}${['B', 'KB', 'MB', 'GB', 'TB'][u]}`;
}
const DATE = new Intl.DateTimeFormat('ko-KR', { year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hour12: false });
export const date = s => s == null ? '' : DATE.format(new Date(s * 1000));
export const count = n => n.toLocaleString('ko-KR');

/** Texts beside the window's edge stay inside it. */
export function menu(at, entries) {
  document.querySelectorAll('.menu').forEach(m => m.remove());
  const m = h('div', { class: 'menu', popover: 'auto', role: 'menu' }, entries.filter(Boolean).map(e => e === '-' ? h('hr') :
    h('button', { type: 'button', role: 'menuitem', class: e.danger ? 'danger' : '', disabled: e.off, onclick: () => { m.hidePopover(); e.act(); } },
      e.icon && icon(e.icon, 16), e.label, e.key && h('kbd', null, e.key))));
  document.body.append(m);
  m.addEventListener('toggle', e => e.newState === 'closed' && m.remove());
  m.addEventListener('keydown', e => {
    const all = [...m.querySelectorAll('button:not(:disabled)')];
    const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (step) {
      e.preventDefault();
      all[(all.indexOf(document.activeElement) + step + all.length) % all.length]?.focus();
    }
  });
  m.showPopover();
  const box = at instanceof Element ? at.getBoundingClientRect() : { left: at.x, bottom: at.y, right: at.x, top: at.y };
  const mine = m.getBoundingClientRect();
  m.style.left = `${Math.max(6, Math.min(box.left, innerWidth - mine.width - 6))}px`;
  m.style.top = `${box.bottom + 4 + mine.height > innerHeight ? Math.max(6, box.top - mine.height - 4) : box.bottom + 4}px`;
  m.querySelector('button:not(:disabled)')?.focus();
}

/**
 * A modal. `buttons`: [label, value, kind]; `value` may be a function that gives the result, or undefined to stay open.
 * Closed another way the result is null.
 */
export function dialog({ title, body, buttons, wide, onopen, onclose, first }) {
  return new Promise(done => {
    let result = null;
    const id = `t${Math.random().toString(36).slice(2)}`;
    const main = buttons?.findLast(b => b[2]?.includes('main')) ?? buttons?.at(-1);
    const press = async b => {
      const v = typeof b[1] === 'function' ? await b[1](d) : b[1];
      if (v === undefined) return;
      result = v;
      d.close();
    };
    const d = h('dialog', { class: wide ? 'wide' : '', 'aria-labelledby': id },
      h('h2', { id }, title),
      h('div', { class: 'body' }, body),
      h('div', { class: 'foot' }, first, buttons.map(b => h('button', { type: 'button', class: `button ${b[2] ?? ''}`, autofocus: b === main && !body?.querySelector?.('[autofocus]') && !body?.autofocus, onclick: () => press(b) }, b[0]))));
    d.addEventListener('keydown', e => {
      if (e.key === 'Enter' && !e.isComposing && e.target.matches('input:not([type=checkbox])')) { e.preventDefault(); press(main); }
      e.stopPropagation();
    });
    d.addEventListener('close', () => { d.remove(); onclose?.(); done(result); });
    document.body.append(d);
    d.showModal();
    onopen?.(d);
  });
}

export function toast(text, action, act) {
  const box = document.getElementById('toasts');
  const t = h('div', { class: 'toast' }, h('span', null, text), action && h('button', { type: 'button', onclick: () => { gone(); act(); } }, action));
  const gone = () => { t.remove(); if (!box.children.length && box.matches(':popover-open')) box.hidePopover(); };
  box.append(t);
  while (box.children.length > 2) box.firstChild.remove();
  // shown again it is above whatever dialog is open
  if (box.matches(':popover-open')) box.hidePopover();
  box.showPopover();
  setTimeout(gone, action ? 9000 : 5000);
}

export const line = (label, ...field) => h('label', { class: 'line' }, h('span', null, label), field.length > 1 ? h('span', { class: 'with' }, field) : field[0]);
export const check = (label, name, on, hint) => h('label', { class: 'check' }, h('input', { type: 'checkbox', name, checked: on }), h('span', null, label, hint && h('br'), hint && h('small', null, hint)));
export const choice = (name, options, value) => {
  const s = h('select', { class: 'field', name }, options.map(([v, l]) => h('option', { value: v }, l)));
  s.value = value;
  return s;
};
