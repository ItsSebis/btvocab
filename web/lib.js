// Shared helpers: DOM building, number formatting, party identity, tooltip.

const SVGNS = 'http://www.w3.org/2000/svg';

function setAttrs(el, attrs) {
  for (const k in attrs) {
    const v = attrs[k];
    if (v == null || v === false) continue;
    if (k === 'text') el.textContent = v;
    else if (k === 'style' && typeof v === 'object') for (const p in v) el.style.setProperty(p, v[p]);
    else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2), v);
    else el.setAttribute(k, v === true ? '' : v);
  }
}
function append(el, kids) {
  for (const k of kids.flat(Infinity)) {
    if (k == null || k === false) continue;
    el.append(k instanceof Node ? k : document.createTextNode(String(k)));
  }
}
/** HTML element. Text is always inserted as text nodes (data is untrusted). */
export function h(tag, attrs = {}, ...kids) {
  const el = document.createElement(tag);
  setAttrs(el, attrs); append(el, kids); return el;
}
/** replaceChildren that skips null/false (native one would print "null"). */
export function put(el, ...kids) {
  el.replaceChildren(...kids.flat(Infinity).filter((k) => k != null && k !== false));
}
/** SVG element. */
export function s(tag, attrs = {}, ...kids) {
  const el = document.createElementNS(SVGNS, tag);
  setAttrs(el, attrs); append(el, kids); return el;
}

/* ---------- numbers & dates (de-DE) ---------- */
export function fmt(x, d = 0) {
  if (x == null || !isFinite(x)) return '–';
  return x.toLocaleString('de-DE', { minimumFractionDigits: d, maximumFractionDigits: d });
}
export const pct = (x, d = 0) => fmt(x * 100, d) + ' %';
export const range = (lo, hi, d) => `${fmt(lo, d)}–${fmt(hi, d)}`;
export function fmtDate(iso) {
  const d = new Date(iso + (iso.length === 10 ? 'T12:00:00Z' : ''));
  if (isNaN(d)) return iso;
  return d.toLocaleDateString('de-DE', { day: 'numeric', month: 'long', year: 'numeric', timeZone: 'Europe/Berlin' });
}
export function fmtStamp(iso) {
  const d = new Date(iso);
  if (isNaN(d)) return iso;
  return d.toLocaleString('de-DE', { day: 'numeric', month: 'long', year: 'numeric', hour: '2-digit', minute: '2-digit', timeZone: 'Europe/Berlin' }) + ' Uhr';
}

/* ---------- parties ---------- */
// Display label + colour token per data key (colours live in style.css, light/dark).
const KNOWN = {
  'CDU/CSU': ['Union', 'union'], SPD: ['SPD', 'spd'], AfD: ['AfD', 'afd'], FDP: ['FDP', 'fdp'],
  'BÜNDNIS 90/DIE GRÜNEN': ['Grüne', 'gruene'], 'DIE LINKE': ['Linke', 'linke'], PDS: ['PDS', 'linke'], 'PDS/Linke Liste': ['PDS/LL', 'linke'], BSW: ['BSW', 'bsw'],
  GRÜNE: ['Grüne', 'gruene'], 'BÜNDNIS 90/GRÜNE': ['B90/Grüne (Ost)', 'gruene'],
  // Small parties of the early Bundestag: neutral grey (too many for distinct colours), always labelled.
  Z: ['Zentrum', 'other'], 'GB/BHE': ['GB/BHE', 'other'], 'BHE-DG': ['BHE', 'other'], 'DP/DPB': ['DP', 'other'],
  fraktionslos: ['fraktionslos', 'fl'],
  // Pooled blocs (coalition on the speech date).
  Regierung: ['Regierung', 'gov'], Opposition: ['Opposition', 'opp'],
};
let ORDER = [];
export function setPartyOrder(o) { ORDER = o || []; }
export const short = (p) => (KNOWN[p] ? KNOWN[p][0] : p);
export const color = (p) => `var(--pc-${KNOWN[p] ? KNOWN[p][1] : 'other'})`;
/** Sort by meta.party_order; unknown parties appended alphabetically. */
export function sortParties(list) {
  return [...list].sort((a, b) => {
    const i = ORDER.indexOf(a), j = ORDER.indexOf(b);
    if (i < 0 && j < 0) return a.localeCompare(b, 'de');
    if (i < 0) return 1;
    if (j < 0) return -1;
    return i - j;
  });
}

/* ---------- text measurement ---------- */
const ctx = document.createElement('canvas').getContext('2d');
let FONT = null;
export function textW(t, size = 13, weight = 400) {
  if (!FONT) FONT = getComputedStyle(document.body).fontFamily || 'sans-serif';
  ctx.font = `${weight} ${size}px ${FONT}`;
  return ctx.measureText(t).width;
}

/* ---------- nice ticks ---------- */
export function nice(a, b, n = 5) {
  if (a === b) { a -= 1; b += 1; }
  const raw = (b - a) / Math.max(1, n);
  const mag = 10 ** Math.floor(Math.log10(raw));
  const e = raw / mag;
  const step = (e >= 7.5 ? 10 : e >= 3.5 ? 5 : e >= 1.5 ? 2 : 1) * mag;
  const lo = Math.floor(a / step) * step, hi = Math.ceil(b / step) * step;
  const ticks = [];
  for (let t = lo; t <= hi + step / 2; t += step) ticks.push(+t.toFixed(10));
  return { lo, hi, ticks, dec: Math.max(0, -Math.floor(Math.log10(step) + 1e-9)) };
}

/* ---------- tooltip (one shared div) ---------- */
const tip = () => document.getElementById('tip');
export function showTip(nodes, at) {
  const t = tip();
  t.replaceChildren(...nodes);
  t.hidden = false;
  let x, y;
  const w = t.offsetWidth, hgt = t.offsetHeight;
  if (at && 'clientX' in at && at.clientX) {
    x = at.clientX + 14; y = at.clientY + 16;
    if (x + w > innerWidth - 8) x = at.clientX - w - 14;
    if (y + hgt > innerHeight - 8) y = at.clientY - hgt - 12;
  } else {
    const r = at.getBoundingClientRect();
    x = r.left + r.width / 2 - w / 2; y = r.bottom + 8;
    if (y + hgt > innerHeight - 8) y = r.top - hgt - 8;
  }
  t.style.left = Math.max(8, Math.min(x, innerWidth - w - 8)) + 'px';
  t.style.top = Math.max(8, y) + 'px';
}
export function hideTip() { tip().hidden = true; }
/** Wire hover + keyboard focus on a mark to the shared tooltip. */
export function bindTip(el, build) {
  el.addEventListener('pointermove', (e) => showTip(build(), e));
  el.addEventListener('pointerleave', hideTip);
  el.addEventListener('focus', () => showTip(build(), el));
  el.addEventListener('blur', hideTip);
}
export const tipHead = (t) => h('div', { class: 'th', text: t });
export const tipNote = (t) => h('div', { class: 'tn', text: t });
export const tipRow = (c, value, label) =>
  h('div', { class: 'tr' }, h('i', { class: 'lk', style: { background: c || 'transparent' } }), h('strong', { text: value }), h('span', { text: label }));
document.addEventListener('keydown', (e) => { if (e.key === 'Escape') hideTip(); });
addEventListener('scroll', hideTip, { passive: true });

/* ---------- table helper ---------- */
/** cols: [{label, right?}], rows: arrays of cell strings */
export function table(caption, cols, rows) {
  return h('div', { class: 'tscroll' },
    h('table', {},
      h('caption', { text: caption }),
      h('thead', {}, h('tr', {}, cols.map((c) => h('th', { scope: 'col', class: c.right ? 'r' : null, text: c.label })))),
      h('tbody', {}, rows.map((r) => h('tr', {}, r.map((v, i) => h(i === 0 ? 'th' : 'td', { scope: i === 0 ? 'row' : null, class: cols[i].right ? 'r' : null, text: v })))))));
}
