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

// lines, and under them the body in a soft tone of the same colour
const PATHS = {
  folder: ['M3 8a3 3 0 0 1 3-3h2.6a2 2 0 0 1 1.5.7L11.3 7H18a3 3 0 0 1 3 3v6a3 3 0 0 1-3 3H6a3 3 0 0 1-3-3z', 1],
  file: ['M8 3h5.5L19 8.5V18a3 3 0 0 1-3 3H8a3 3 0 0 1-3-3V6a3 3 0 0 1 3-3z', 1, 'M13.5 3v3.5a2 2 0 0 0 2 2H19'],
  image: ['M6 4h12a3 3 0 0 1 3 3v10a3 3 0 0 1-3 3H6a3 3 0 0 1-3-3V7a3 3 0 0 1 3-3z', 1, 'M3.5 17l4.6-4.6a1.5 1.5 0 0 1 2.1 0L17 19.5M14 14.5l1.4-1.4a1.5 1.5 0 0 1 2.1 0L21 16.5M15.5 8.5h.01'],
  text: ['M8 3h5.5L19 8.5V18a3 3 0 0 1-3 3H8a3 3 0 0 1-3-3V6a3 3 0 0 1 3-3z', 1, 'M13.5 3v3.5a2 2 0 0 0 2 2H19M8.5 13h7M8.5 16.5h4.5'],
  archive: ['M8.5 6.5h7v.7c0 1.3 3.5 1.6 3.5 5V18a3 3 0 0 1-3 3H8a3 3 0 0 1-3-3v-5.8c0-3.4 3.5-3.7 3.5-5z', 1, 'M8.3 3h7.4M12 18v-4.5M12 15c0-2 1.2-3 3-3 0 2-1.2 3-3 3zM12 16.5c0-1.6-1-2.5-2.6-2.5 0 1.6 1 2.5 2.6 2.5z'],
  link: ['M10 14a4 4 0 0 0 6 0l3-3a4 4 0 0 0-6-6l-1 1M14 10a4 4 0 0 0-6 0l-3 3a4 4 0 0 0 6 6l1-1'],
  right: ['M9 6l6 6-6 6'], down: ['M6 9l6 6 6-6'], up: ['M6 15l6-6 6 6'],
  more: ['M5 12h.01M12 12h.01M19 12h.01'],
  close: ['M7 7l10 10M17 7L7 17'],
  plus: ['M12 5v14M5 12h14'],
  out: ['M4 13.5h3.5a1.5 1.5 0 0 1 1.4 1 3.3 3.3 0 0 0 6.2 0 1.5 1.5 0 0 1 1.4-1H20V18a3 3 0 0 1-3 3H7a3 3 0 0 1-3-3z', 1, 'M12 3v8M8.5 8l3.5 3.5L15.5 8'],
  trash: ['M6 7h12l-.8 11.2a3 3 0 0 1-3 2.8H9.8a3 3 0 0 1-3-2.8z', 1, 'M4 7h16M9 7V5a2 2 0 0 1 2-2h2a2 2 0 0 1 2 2v2M10.3 11.5l.3 5M13.7 11.5l-.3 5'],
  side: ['M15 4h3a3 3 0 0 1 3 3v10a3 3 0 0 1-3 3h-3z', 1, 'M15 4H6a3 3 0 0 0-3 3v10a3 3 0 0 0 3 3h9'],
  settings: ['M14 5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5zM9 14a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z', 1, 'M4 7.5h7.5M16.5 7.5H20M4 16.5h2.5M11.5 16.5H20'],
  repair: ['M12 3l6.7 2.5A2 2 0 0 1 20 7.4V12c0 4.8-3.5 7.9-8 9-4.5-1.1-8-4.2-8-9V7.4a2 2 0 0 1 1.3-1.9z', 1, 'M8.8 12l2.3 2.3 4.2-4.3'],
  copies: ['M11 8h7a3 3 0 0 1 3 3v7a3 3 0 0 1-3 3h-7a3 3 0 0 1-3-3v-7a3 3 0 0 1 3-3z', 1, 'M16 5a2 2 0 0 0-2-2H6a3 3 0 0 0-3 3v8a2 2 0 0 0 2 2'],
  convert: ['M4 9h15l-4-4.5M20 15H5l4 4.5'],
  sum: ['M5 9h14M5 15h14M10 4L8 20M16 4l-2 16'],
  store: ['M5 9h14v8.5a3 3 0 0 1-3 3H8a3 3 0 0 1-3-3z', 1, 'M5 4h14a1.5 1.5 0 0 1 1.5 1.5v2A1.5 1.5 0 0 1 19 9H5a1.5 1.5 0 0 1-1.5-1.5v-2A1.5 1.5 0 0 1 5 4zM10 13h4'],
  lock: ['M8 11h8a3 3 0 0 1 3 3v4a3 3 0 0 1-3 3H8a3 3 0 0 1-3-3v-4a3 3 0 0 1 3-3z', 1, 'M8.5 11V7.5a3.5 3.5 0 0 1 7 0V11M12 15v2'],
};
export function icon(name, size = 18) {
  const ns = 'http://www.w3.org/2000/svg';
  const s = document.createElementNS(ns, 'svg');
  for (const [k, v] of Object.entries({ viewBox: '0 0 24 24', width: size, height: size, fill: 'none', stroke: 'currentColor', 'stroke-width': name === 'more' ? 3 : size > 30 ? 1.2 : 1.7, 'stroke-linecap': 'round', 'stroke-linejoin': 'round', 'aria-hidden': 'true', 'data-icon': name })) s.setAttribute(k, v);
  const [body, soft, lines] = PATHS[name] ?? PATHS.file;
  for (const [d, fill] of [[body, soft], [lines]]) {
    if (!d) continue;
    const p = document.createElementNS(ns, 'path');
    p.setAttribute('d', d);
    if (fill) { p.setAttribute('fill', 'currentColor'); p.setAttribute('fill-opacity', '.26'); }
    s.append(p);
  }
  return s;
}

let families = {};
/** A file as the list shows it: archives as the jar of their format, the rest as lines. */
export function kindIcon(name, kind, size = 18) {
  const ext = /^\d{3}$/.test(name.slice(-3)) && name.at(-4) === '.' ? '001' : name.slice(name.lastIndexOf('.') + 1).toLowerCase();
  if (kind || !Object.hasOwn(families, ext)) return icon(fileIcon(name, kind), size);
  return h('img', { src: `pack/${size < 30 ? `_${families[ext]}` : ext}.svg`, width: size, height: size, alt: '', draggable: 'false' });
}

let markSource;
export async function loadMark() {
  markSource = new DOMParser().parseFromString(await (await fetch('mark.svg')).text(), 'image/svg+xml').documentElement;
  families = await (await fetch('pack/families.json')).json();
}
export function mark(size) {
  const m = document.importNode(markSource, true);
  m.setAttribute('width', size * .75);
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
