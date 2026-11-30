// Admin page: progress view (#/). Data: GET /api/status; writes: POST /api/config|requeue|request.
import { h, s, put, fmt, pct, bindTip, tipHead, tipRow, tipNote } from './lib.js';
import { mountReview } from './review.js';

const TZ = 'Europe/Berlin';
const view = document.getElementById('view');
let state = null;
let formDirty = false;
let nodes = null;
let active = 'progress';
let unmountReview = null;

/* ---------- helpers ---------- */
const parse = (iso) => { const d = new Date(iso); return isNaN(d) ? null : d; };
const when = (iso) => {
  const d = iso && parse(iso);
  return d ? d.toLocaleString('de-DE', { weekday: 'short', day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit', timeZone: TZ }) : '–';
};
const clock = (iso) => { const d = iso && parse(iso); return d ? d.toLocaleTimeString('de-DE', { hour: '2-digit', minute: '2-digit', timeZone: TZ }) : '–'; };
const usd = (x) => (x == null ? '–' : '$' + fmt(x, 2));
const mins = (sec) => (sec == null ? '–' : fmt(sec / 60, 0));
const tok = (x) => (x == null ? '–' : x >= 1e6 ? fmt(x / 1e6, 1) + ' M' : x >= 1e3 ? fmt(x / 1e3, 0) + ' k' : fmt(x));
const STAGE = { extract: 'Extraktion', faith: 'Treue-Prüfung', check: 'Faktenprüfung' };
const REASON = { window_end: 'Fensterende', budget: 'Budget', limit: 'Limit', weekly_cap: 'Wochen-Cap', user_active: 'Nutzer aktiv', error: 'Fehlerrate', done: 'fertig', killed: 'abgebrochen' };

async function api(path, body) {
  const opt = body === undefined ? {} : { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) };
  const r = await fetch(path, opt);
  if (r.status === 401) { location.replace('/login' + location.hash); throw new Error('Anmeldung nötig'); }
  let j = null;
  try { j = await r.json(); } catch (e) { /* not JSON */ }
  if (!r.ok) throw new Error((j && j.error) || `HTTP ${r.status}`);
  return j;
}

function bar(label, done, total, extra) {
  const p = total > 0 ? Math.min(1, done / total) : 0;
  return h('div', {},
    h('div', { class: 'pbar' },
      h('span', { class: 'wp', text: label }),
      h('div', { class: 'track', role: 'progressbar', 'aria-valuenow': Math.round(p * 100), 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-label': label },
        h('div', { class: 'fill', style: { width: p * 100 + '%' } })),
      h('span', { class: 'num', text: `${fmt(done)} / ${fmt(total)} (${pct(p, p < 0.1 && p > 0 ? 1 : 0)})` })),
    extra ? h('div', { class: 'sub-line', text: extra }) : null);
}

function etaText(e) {
  if (!e || e.remaining === 0) return e && e.remaining === 0 ? 'nichts offen' : '–';
  if (e.nights_lo == null) return 'noch keine Daten';
  const lo = Math.max(1, e.nights_lo), hi = Math.max(lo, e.nights_hi);
  const approx = Math.round(hi) === Math.round(lo);
  if (approx) return hi >= 14 ? `≈ ${fmt(hi / 7, 0)} Wochen` : `≈ ${fmt(Math.ceil(hi))} Nächte`;
  if (hi >= 14) return `≈ ${fmt(lo / 7, 0)}–${fmt(hi / 7, 0)} Wochen`;
  return `≈ ${fmt(Math.ceil(lo))}–${fmt(Math.ceil(hi))} Nächte`;
}

/* ---------- sections ---------- */
function statusLine(st) {
  const r = st.runner;
  let cls = r.state, head, meta = '';
  if (r.state === 'running') { head = 'Läuft'; meta = `seit ${clock(r.started_at)} Uhr (Lauf ${r.run_id})`; }
  else if (r.state === 'paused') { head = 'Pausiert (Nutzer aktiv)'; meta = `seit ${clock(r.paused_since)} Uhr`; }
  else if (r.state === 'frozen') { head = 'Eingefroren'; meta = 'Konfiguration: frozen – der Runner startet nicht'; }
  else {
    const reason = r.last_stop_reason;
    cls = reason === 'limit' || reason === 'error' ? reason : 'waiting';
    head = 'Wartet auf das Zeitfenster';
    meta = `nächster Start ${r.next_start || '–'}`;
    if (reason) meta += ` · letzter Stopp: ${REASON[reason] || reason}` + (r.limit_message ? ` – ${r.limit_message}` : '');
  }
  return h('div', { class: 'status-line', role: 'status' }, h('span', { class: 'dot ' + cls }), h('b', { text: head }), h('span', { class: 'meta', text: meta }));
}

function progressSection(st) {
  const v = st.versions;
  const stage = (title, ver, rows) => h('div', {}, h('h3', {}, title, h('span', { class: 'ver', text: ver })), rows);
  const P = st.progress;
  return h('div', { class: 'grid2' },
    stage('Extraktion', v.extract, P.map((w) => bar('WP ' + w.wp, w.extracted, w.eligible))),
    stage('Treue-Prüfung (Redenzahl mit Urteil)', v.faith, P.map((w) => bar('WP ' + w.wp, w.faith_done, w.faith_total, w.faith_total === 0 ? 'noch keine Reden in der Warteschlange' : null))),
    stage('Faktenprüfung – Stichprobe', v.check, P.map((w) => bar('WP ' + w.wp, w.checked_sample, w.sample_target,
      `+ ${fmt(w.checked_new)} neue, ${fmt(w.checked_manual)} manuell geprüfte Aussagen`))),
    humanBox(st));
}

function humanBox(st) {
  const r = st.review, o = r.overall;
  return h('div', {}, h('h3', {}, 'Von Menschen geprüft'),
    bar('Geprüft', o.n, r.checked, `${fmt(r.skipped)} übersprungen · ${fmt(o.agree)} bestätigt, ${fmt(o.disagree)} korrigiert, ${fmt(o.bad_extraction)} Extraktion falsch, ${fmt(o.not_checkable)} nicht prüfbar`),
    h('p', {}, h('a', { href: '#/review', text: 'Zur Review-Ansicht →' })));
}

function agreementSection(st) {
  const r = st.review;
  if (r.overall.n === 0) return h('p', { class: 'note', text: 'Noch keine Reviews. Die Übereinstimmung von KI und Mensch je Vertrauensstufe erscheint nach den ersten Entscheidungen in der Review-Ansicht.' });
  const row = (x) => [x.label, fmt(x.n), fmt(x.agree), fmt(x.disagree), fmt(x.bad_extraction), fmt(x.not_checkable), x.rate == null ? '–' : pct(x.rate, 0)];
  const tbl = (cap, first, rows) => h('div', { class: 'tscroll' }, h('table', {},
    h('caption', { text: cap }),
    h('thead', {}, h('tr', {}, [first, 'Reviews', 'bestätigt', 'korrigiert', 'Extraktion falsch', 'nicht prüfbar', 'Übereinstimmung'].map((c, i) => h('th', { scope: 'col', class: i ? 'r' : null, text: c })))),
    h('tbody', {}, rows.map((x) => h('tr', {}, row(x).map((v, i) => h(i ? 'td' : 'th', { class: i ? 'r' : null, scope: i ? null : 'row', text: v })))))));
  return h('div', {}, h('h3', {}, 'KI vs. Mensch'),
    tbl('Nach geprüfter Konfidenz der KI (Übersprungene zählen nicht; Übereinstimmung = bestätigt ÷ (bestätigt + korrigiert))', 'Geprüfte Konfidenz', [...r.buckets, r.overall]),
    h('div', { class: 'after-chart' }),
    tbl('Nach KI-Urteil', 'KI-Urteil', r.verdicts));
}


function nightChart(nights, budget) {
  const data = [...nights].reverse();
  if (!data.length) return h('p', { class: 'note', text: 'Noch keine Nächte.' });
  const W = Math.max(260, Math.min((nodes && nodes.dyn.chart.clientWidth) || view.clientWidth || 600, 720)), H = 190, L = 44, T = 10, B = 26, R = 8;
  const max = Math.max(budget * 1.15, ...data.map((n) => n.cost_equiv || 0), 1);
  const bw = Math.min(28, ((W - L - R) / data.length) * 0.7), step = (W - L - R) / data.length;
  const Y = (v) => T + (1 - v / max) * (H - T - B);
  const svg = s('svg', { width: W, height: H, viewBox: `0 0 ${W} ${H}`, role: 'group', 'aria-label': 'Kosten pro Nacht im Vergleich zum Budget' });
  for (const t of [0, max / 2, max]) {
    svg.append(s('line', { class: 'grid-line', x1: L, x2: W - R, y1: Y(t), y2: Y(t) }), s('text', { class: 'tick', x: L - 6, y: Y(t) + 4, 'text-anchor': 'end', text: '$' + fmt(t, t < 10 ? 1 : 0) }));
  }
  data.forEach((n, i) => {
    const x = L + i * step + (step - bw) / 2, v = n.cost_equiv || 0, y = Y(v), hgt = Math.max(1, H - B - y);
    const over = v > budget;
    const g = s('g', { class: 'mark', tabindex: 0, role: 'img', 'aria-label': `${when(n.started_at)}: ${usd(v)}` },
      s('rect', { class: 'hit', x: L + i * step, y: T, width: step, height: H - T - B }),
      s('rect', { x, y, width: bw, height: hgt, rx: 3, style: { fill: over ? 'var(--pc-opp)' : 'var(--accent)' } }),
      s('text', { class: 'tick', x: x + bw / 2, y: H - 8, 'text-anchor': 'middle', text: new Date(n.started_at).toLocaleDateString('de-DE', { day: '2-digit', month: '2-digit', timeZone: TZ }) }));
    bindTip(g, () => [tipHead(when(n.started_at)), tipRow('var(--accent)', usd(v), 'Kosten (Listenpreis-Äquivalent)'), tipRow(null, fmt(n.calls || 0), 'Aufrufe'), tipNote(REASON[n.stop_reason] || n.stop_reason || 'läuft')]);
    svg.append(g);
  });
  svg.append(s('line', { x1: L, x2: W - R, y1: Y(budget), y2: Y(budget), stroke: 'var(--ink)', 'stroke-width': 1.5, 'stroke-dasharray': '5 4' }),
    s('text', { class: 'tick', x: W - R, y: Y(budget) - 5, 'text-anchor': 'end', text: 'Budget ' + usd(budget) }));
  return h('div', { class: 'chart' }, svg);
}

function weeklyBar(w) {
  const top = Math.max(w.ceiling, w.cap, w.spend) || 1;
  const pc = (x) => Math.min(100, (x / top) * 100) + '%';
  return h('div', {},
    h('p', { class: 'note', text: `Diese Woche (7 Tage): ${usd(w.spend)} von Cap ${usd(w.cap)} (Obergrenze ${usd(w.ceiling)})` }),
    h('div', { class: 'track', style: { position: 'relative', height: '14px', borderRadius: '7px', border: '1px solid var(--grid)', background: 'var(--surface-alt)', overflow: 'visible' }, role: 'img', 'aria-label': `Wochenverbrauch ${usd(w.spend)} von ${usd(w.cap)}` },
      h('div', { style: { height: '100%', width: pc(w.spend), borderRadius: '7px', background: w.spend > w.cap ? 'var(--pc-opp)' : 'var(--accent)' } }),
      h('div', { title: 'Wochen-Cap', style: { position: 'absolute', top: '-3px', bottom: '-3px', left: pc(w.cap), width: '2px', background: 'var(--ink)' } })));
}

function nightsTable(st) {
  const cols = ['Start', 'Ende', 'Stopp', 'Aufrufe', '$', 'Tokens', 'Extr.', 'Treue', 'Prüf.', 'Fehler', 'Pause min', 'CLI'];
  const R = new Set([3, 4, 5, 6, 7, 8, 9, 10]);
  const body = st.nights.map((n) => [when(n.started_at), n.ended_at ? clock(n.ended_at) : 'läuft', REASON[n.stop_reason] || n.stop_reason || '–', fmt(n.calls || 0), usd(n.cost_equiv),
    tok((n.input_tokens || 0) + (n.output_tokens || 0)), fmt(n.done_extract || 0), fmt(n.done_faith || 0), fmt(n.done_check || 0), fmt(n.failed || 0), mins(n.paused_seconds), n.cli_version || '–']);
  if (!body.length) return h('p', { class: 'note', text: 'Noch keine Nächte.' });
  return h('div', { class: 'tscroll' }, h('table', {},
    h('caption', { text: 'Letzte 14 Nächte (Zeiten Europe/Berlin)' }),
    h('thead', {}, h('tr', {}, cols.map((c, i) => h('th', { scope: 'col', class: R.has(i) ? 'r' : null, text: c })))),
    h('tbody', {}, body.map((r, k) => h('tr', { title: st.nights[k].limit_message || null }, r.map((v, i) => h('td', { class: (R.has(i) ? 'r ' : '') + 'nowrap', text: v })))))));
}

function queueSection(st, onAction) {
  const q = st.queue;
  const tbl = h('div', { class: 'tscroll' }, h('table', {},
    h('caption', { text: 'Offene Jobs (pending + running) je Priorität' }),
    h('thead', {}, h('tr', {}, ['Stufe', 'P1 neu', 'P2 manuell', 'P3 Stichprobe', 'P4 Rückstand'].map((c, i) => h('th', { scope: 'col', class: i ? 'r' : null, text: c })))),
    h('tbody', {}, q.map((r) => h('tr', {}, h('th', { scope: 'row', text: STAGE[r.stage] }), [r.p1, r.p2, r.p3, r.p4].map((n) => h('td', { class: 'r', text: fmt(n) })))))));
  const f = st.failed;
  const failedBox = f.length === 0 ? h('p', { class: 'note', text: 'Keine fehlgeschlagenen Jobs.' }) : h('div', {},
    h('p', {}, h('b', { text: `${fmt(f.length)} fehlgeschlagene Jobs` }), ' ', h('button', { type: 'button', onclick: () => onAction('/api/requeue', { target: 'failed' }, 'neu eingereiht') }, 'alle fehlgeschlagenen neu einreihen')),
    h('div', { class: 'tscroll' }, h('table', {},
      h('thead', {}, h('tr', {}, ['Job', 'Stufe', 'Objekt', 'Fehler', ''].map((c) => h('th', { scope: 'col', text: c })))),
      h('tbody', {}, f.slice(0, 50).map((j) => h('tr', {}, h('td', { class: 'num', text: j.id }), h('td', { text: STAGE[j.stage] || j.stage }), h('td', { class: 'mono', text: j.item }), h('td', { class: 'err', text: (j.error || '').slice(0, 300) }),
        h('td', {}, h('button', { type: 'button', class: 'small', onclick: () => onAction('/api/requeue', { target: String(j.id) }, 'neu eingereiht') }, 'neu einreihen'))))))),
    f.length > 50 ? h('p', { class: 'note', text: `… und ${f.length - 50} weitere (nur die ersten 50 gezeigt).` }) : null);
  return h('div', {}, tbl, h('div', { class: 'after-chart' }), failedBox);
}

const VERDICT = { 'bestätigt': 'var(--pc-gruene)', 'widerlegt': 'var(--pc-spd)', 'ungenau': 'var(--pc-fdp)', 'nicht prüfbar': 'var(--pc-fl)' };
function qualitySection(st) {
  const q = st.quality, f = q.faith;
  const tiles = [
    ['Treue-Quote (behauptet & treu)', f.rate == null ? '–' : pct(f.rate, 1), `${fmt(f.passed)} von ${fmt(f.n)} Aussagen`],
  ];
  if (q.audit) {
    tiles.push(['Quellen-Belege (Audit)', pct(q.audit.evidence_rate, 0), `${fmt(q.audit.evidence_ok)} von ${fmt(q.audit.n)} geprüft`]);
    tiles.push(['Audit: auf der Seite gezeigt (≥ 60)', pct(q.audit.shown_on_site / q.audit.n, 0), `Ø Vertrauen ${fmt(q.audit.mean_audited_conf, 0)}`]);
  }
  const total = q.verdicts.reduce((a, v) => a + v.n, 0);
  const palette = ['var(--accent)', 'var(--pc-opp)', 'var(--pc-gruene)', 'var(--pc-linke)', 'var(--pc-bsw)', 'var(--pc-fl)', 'var(--pc-fdp)'];
  const mix = total === 0 ? h('p', { class: 'note', text: 'Noch keine Prüfungsergebnisse für ' + q.check_model + ' v' + q.check_version + '.' }) : h('div', {},
    h('div', { class: 'stack', role: 'img', 'aria-label': 'Verteilung der Urteile' }, q.verdicts.map((v, i) => h('i', { style: { width: (v.n / total) * 100 + '%', background: VERDICT[v.verdict] || palette[i % palette.length] }, title: `${v.verdict}: ${v.n}` }))),
    h('ul', { class: 'legend' }, q.verdicts.map((v, i) => h('li', {}, h('i', { class: 'sq', style: { background: VERDICT[v.verdict] || palette[i % palette.length] } }), `${v.verdict} ${fmt(v.n)} (${pct(v.n / total, 0)})`))));
  return h('div', {},
    h('div', { class: 'tiles' }, tiles.map((t) => h('div', { class: 'tile' }, h('div', { class: 'lab', text: t[0] }), h('div', { class: 'val', text: t[1] }), h('div', { class: 'lab', text: t[2] })))),
    h('h3', {}, 'Urteilsmix', h('span', { class: 'ver', text: `${q.check_model} v${q.check_version}` })), mix,
    agreementSection(st));
}

function pauseSection(st) {
  if (!st.pauses.length) return h('p', { class: 'note', text: 'Keine Pausen protokolliert.' });
  return h('div', { class: 'tscroll' }, h('table', {},
    h('thead', {}, h('tr', {}, ['Lauf', 'Beginn', 'Ende', 'Minuten'].map((c, i) => h('th', { scope: 'col', class: i === 3 ? 'r' : null, text: c })))),
    h('tbody', {}, st.pauses.map((p) => h('tr', {}, h('td', { text: p.run_id }), h('td', { text: when(p.started_at) }), h('td', { text: p.ended_at ? when(p.ended_at) : 'läuft' }), h('td', { class: 'r', text: mins(p.seconds) }))))));
}

function logSection(st) {
  if (!st.config_log.length) return h('p', { class: 'note', text: 'Noch keine Änderungen.' });
  return h('div', { class: 'tscroll' }, h('table', {},
    h('thead', {}, h('tr', {}, ['Zeit', 'Feld', 'alt', 'neu', 'Quelle'].map((c) => h('th', { scope: 'col', text: c })))),
    h('tbody', {}, st.config_log.map((l) => h('tr', {}, h('td', { class: 'nowrap', text: when(l.at) }), h('td', { class: 'mono', text: l.field }), h('td', { text: l.old ?? '–' }), h('td', { text: l.new ?? '–' }), h('td', { text: l.reason || '' }))))));
}

/* ---------- forms (built once; values synced while not being edited) ---------- */
const CFG_FIELDS = [
  ['budget', 'Nacht-Budget ($)', 'number', '0.5'], ['weekly_cap', 'Wochen-Cap ($)', 'number', '1'], ['weekly_ceiling', 'Wochen-Obergrenze ($)', 'number', '1'],
  ['start', 'Fensterbeginn (HH:MM)', 'text'], ['until', 'Fensterende (HH:MM)', 'text'], ['check_share', 'Anteil Prüfungen (0–1)', 'number', '0.05'], ['jobs', 'Parallele Jobs', 'select', ['1', '2', 'auto']],
];
function buildForm() {
  const msg = h('div', { class: 'msg', role: 'status' });
  const inputs = {};
  const fields = CFG_FIELDS.map(([k, label, type, extra]) => {
    const el = type === 'select' ? h('select', { name: k }, extra.map((o) => h('option', { value: o, text: o }))) : h('input', { name: k, type, step: type === 'number' ? extra : null, min: type === 'number' ? 0 : null, inputmode: type === 'number' ? 'decimal' : null });
    inputs[k] = el;
    return h('label', {}, label, el);
  });
  for (const [k, label] of [['pause_when_active', 'Pausieren, wenn ich aktiv bin'], ['frozen', 'Eingefroren (Runner startet nicht)']]) {
    const el = h('input', { type: 'checkbox', name: k });
    inputs[k] = el;
    fields.push(h('label', { class: 'chk' }, el, label));
  }
  const form = h('form', { onsubmit: async (e) => {
    e.preventDefault();
    const body = {};
    for (const [k, el] of Object.entries(inputs)) body[k] = el.type === 'checkbox' ? el.checked : el.type === 'number' ? el.value : el.value.trim();
    try {
      const r = await api('/api/config', body);
      formDirty = false;
      put(msg, h('span', { class: 'ok', text: r.changed.length ? 'Gespeichert: ' + r.changed.join(', ') : 'Keine Änderung.' }));
      msg.className = 'msg ok';
      refresh();
    } catch (err) { msg.className = 'msg err'; msg.textContent = 'Fehler: ' + err.message; }
  } }, h('div', { class: 'cfg' }, fields), h('button', { type: 'submit', class: 'primary' }, 'Speichern'), msg);
  form.addEventListener('input', () => { formDirty = true; });
  return { form, inputs };
}
function syncForm(cfg) {
  if (formDirty) return;
  for (const [k, el] of Object.entries(nodes.inputs)) {
    const v = cfg[k];
    if (el.type === 'checkbox') el.checked = !!v; else el.value = v;
  }
}

function buildRequest() {
  const ta = h('textarea', { placeholder: 'xml:ID2112345600\nxml:ID2112345700', 'aria-label': 'Reden-IDs', spellcheck: 'false' });
  const msg = h('div', { class: 'msg', role: 'status' });
  const form = h('form', { onsubmit: async (e) => {
    e.preventDefault();
    const ids = ta.value.split(/[\s,;]+/).filter(Boolean);
    if (!ids.length) { msg.className = 'msg err'; msg.textContent = 'Bitte mindestens eine Reden-ID eingeben.'; return; }
    try {
      const r = await api('/api/request', { speech_ids: ids });
      msg.className = 'msg ok';
      msg.textContent = `${r.requested} neu eingereiht (Priorität 2), ${r.already_requested} schon vorgemerkt` + (r.unknown.length ? `, unbekannt: ${r.unknown.join(', ')}` : '') + '.';
      ta.value = '';
      refresh();
    } catch (err) { msg.className = 'msg err'; msg.textContent = 'Fehler: ' + err.message; }
  } }, ta, h('div', {}, h('button', { type: 'submit', class: 'primary' }, 'Rede prüfen lassen')), msg);
  return form;
}


/* ---------- live panel (GET /api/live every 2 s while a run is going, else every 15 s) ---------- */
let live = null, liveAt = 0, liveTimer = null, liveBusy = false;
const hhmm = (d) => d.toLocaleTimeString('de-DE', { hour: '2-digit', minute: '2-digit', timeZone: TZ });
const dur = (sec) => {
  if (sec == null || !isFinite(sec)) return '–';
  sec = Math.max(0, Math.round(sec));
  if (sec < 90) return `${sec} s`;
  if (sec < 5400) return `${Math.round(sec / 60)} min`;
  return `${fmt(sec / 3600, 1)} h`;
};
const liveBar = (label, frac, text) => h('div', { class: 'pbar' }, h('span', { class: 'wp', text: label }),
  h('div', { class: 'track', role: 'progressbar', 'aria-label': label, 'aria-valuenow': Math.round(Math.min(1, frac) * 100), 'aria-valuemin': 0, 'aria-valuemax': 100 },
    h('div', { class: 'fill' + (frac > 1 ? ' over' : ''), style: { width: Math.min(1, Math.max(0, frac)) * 100 + '%' } })),
  h('span', { class: 'num', text }));

function defaultEnd() {
  const d = new Date(Date.now() + 2 * 3600e3);
  d.setMinutes(Math.ceil(d.getMinutes() / 15) * 15, 0, 0);
  return hhmm(d);
}

function startForm(l) {
  const until = h('input', { type: 'text', value: defaultEnd(), inputmode: 'numeric', pattern: '[0-2][0-9]:[0-5][0-9]', 'aria-label': 'Ende (HH:MM)' });
  const budget = h('input', { type: 'number', step: '0.5', min: '0.5', value: String(Math.min(2, l.window.night_budget || 2) || 2), 'aria-label': 'Budget ($)' });
  const nopause = h('input', { type: 'checkbox', checked: true });
  const msg = h('div', { class: 'msg', role: 'status' });
  const btn = h('button', { type: 'submit', class: 'primary' }, 'Jetzt starten');
  return h('form', { class: 'start-form', onsubmit: async (e) => {
    e.preventDefault();
    btn.disabled = true;
    try {
      const r = await api('/api/start', { until: until.value.trim(), budget: Number(budget.value), no_pause: nopause.checked });
      msg.className = 'msg ok'; msg.textContent = 'Gestartet: ' + r.how;
      setTimeout(pollLive, 1500);
    } catch (err) { msg.className = 'msg err'; msg.textContent = 'Fehler: ' + err.message; } finally { btn.disabled = false; }
  } },
  h('div', { class: 'cfg' },
    h('label', {}, 'Ende (HH:MM, deutsche Zeit)', until),
    h('label', {}, 'Budget für diesen Lauf ($)', budget),
    h('label', { class: 'chk' }, nopause, 'Nicht pausieren, wenn ich Claude benutze')),
  h('p', { class: 'note', text: 'Manueller Lauf: zählt nicht als geplanter Nachtlauf, ändert die Kalibrierung nicht. Wochen-Cap gilt weiter.' }),
  btn, msg);
}

function liveRun(l) {
  const r = l.run, w = l.window;
  const elapsed = (Date.now() - liveAt) / 1000;
  const startD = parse(r.started_at), endD = r.until_at ? parse(r.until_at) : null;
  const total = endD ? (endD - startD) / 1000 : null, gone = (Date.now() - startD) / 1000;
  const stop = h('button', { type: 'button', onclick: async () => {
    if (!confirm('Lauf stoppen? Der laufende Job wird noch fertig gemacht.')) return;
    try { const x = await api('/api/stop', {}); alert(x.note || 'Stopp angefordert.'); } catch (e) { alert('Fehler: ' + e.message); }
    pollLive();
  } }, 'Stoppen');
  return h('div', {},
    h('p', {}, h('b', { text: `Lauf ${r.id}${r.manual ? ' (manuell)' : ''}` }), ` seit ${clock(r.started_at)} Uhr, Ende ${endD ? hhmm(endD) : '–'} Uhr · ${r.calls} Aufrufe · `,
      r.paused_since ? h('b', { text: `pausiert seit ${clock(r.paused_since)} Uhr (Claude in Benutzung)` }) : 'aktiv', ' ', stop),
    liveBar('Budget', r.budget ? r.cost / r.budget : 0, `${usd(r.cost)} / ${usd(r.budget)}`),
    total ? liveBar('Zeit', gone / total, `noch ${dur(total - gone)}`) : null,
    h('p', { class: 'sub-line', text: `erledigt in diesem Lauf: ${fmt(r.done.extract)} Extraktionen, ${fmt(r.done.faith)} Treue-Prüfungen, ${fmt(r.done.check)} Faktenprüfungen` }),
    l.jobs.length ? h('div', {}, h('h3', { text: 'Gerade in Arbeit' }), l.jobs.map((j) => {
      const el = j.elapsed + elapsed;
      return liveBar(STAGE[j.stage] || j.stage, el / j.expected, `${dur(el)} von ~${dur(j.expected)}`);
    }), h('p', { class: 'note', text: l.jobs.map((j) => j.item).join(', ') })) : h('p', { class: 'note', text: 'Kein Job in Arbeit (zwischen zwei Jobs oder pausiert).' }));
}

function liveEta(l) {
  return h('div', { class: 'eta' }, ['extract', 'faith', 'check'].map((k) => {
    const e = l.eta[k];
    let val, sub;
    if (e.remaining === 0) { val = 'nichts offen'; sub = ''; }
    else if (e.within_run && e.eta_at) { val = `heute ≈ ${clock(e.eta_at)} Uhr`; sub = `in ${dur(e.hours * 3600)}`; }
    else if (e.nights != null) {
      const n = e.nights;
      val = n < 1 ? '< 1 Nacht' : n >= 14 ? `≈ ${fmt(n / 7, 0)} Wochen` : `≈ ${fmt(Math.ceil(n))} Nächte`;
      sub = e.eta_at ? `bis ca. ${parse(e.eta_at).toLocaleDateString('de-DE', { day: '2-digit', month: '2-digit', year: 'numeric', timeZone: TZ })}` : '';
    } else { val = 'kein Budget'; sub = ''; }
    const rate = `${fmt(e.rate_per_hour, e.rate_per_hour < 10 ? 1 : 0)} Jobs/h ${e.source === 'live' ? '(live)' : '(Median)'}`;
    const lim = e.remaining === 0 ? '' : ` · begrenzt durch ${e.limited_by === 'budget' ? 'Budget' : 'Zeit'}`;
    return h('div', { class: 'tile' + (e.source === 'live' ? ' live' : '') },
      h('div', { class: 'lab', text: STAGE[k] }),
      h('div', { class: 'val', text: val }),
      h('div', { class: 'lab', text: [sub, `${fmt(e.remaining)} offen`, rate].filter(Boolean).join(' · ') + lim }));
  }));
}

function renderLive() {
  if (!nodes || !live) return;
  const l = live;
  put(nodes.dyn.live, l.active ? liveRun(l) : h('div', {},
    h('p', {}, 'Kein Lauf aktiv. Nächster geplanter Start: ', h('b', { text: l.window.next_start }), ` · Fenster ${l.window.start}–${l.window.until} Uhr`),
    nodes.startForm || (nodes.startForm = startForm(l))));
  put(nodes.dyn.eta, liveEta(l));
  const m = document.getElementById('live-stamp');
  if (m) m.textContent = `live, Stand ${hhmm(new Date(liveAt))} Uhr` + (l.active ? ' · alle 2 s' : ' · alle 15 s');
}

async function pollLive() {
  clearTimeout(liveTimer);
  if (active !== 'progress') return;
  let wasActive = live && live.active;
  if (!liveBusy) {
    liveBusy = true;
    try {
      live = await api('/api/live');
      liveAt = Date.now();
      if (live.active) nodes && (nodes.startForm = null);
      renderLive();
      if (wasActive !== live.active) refresh(); // run started/stopped: full status too
    } catch (e) {
      const m = document.getElementById('live-stamp');
      if (m) m.textContent = 'Live-Daten fehlen: ' + e.message;
    } finally { liveBusy = false; }
  }
  liveTimer = setTimeout(pollLive, live && live.active ? 2000 : 15000);
}
// the job timers tick every second between polls
setInterval(() => { if (live && live.active && active === 'progress' && nodes) put(nodes.dyn.live, liveRun(live)); }, 1000);

/* ---------- page ---------- */
const section = (title, ...kids) => h('section', {}, h('h2', { text: title }), kids);

function build() {
  const f = buildForm();
  nodes = { inputs: f.inputs, form: f.form, req: buildRequest(), dyn: {} };
  const dyn = (k) => (nodes.dyn[k] = h('div'));
  const quiet = (title, k, open) => h('details', { class: 'tbl', open: open || null }, h('summary', { text: title }), dyn(k));
  put(view,
    h('h1', { text: 'Nächtliche Faktenprüfung' }),
    dyn('status'),
    section('Jetzt', dyn('live'), h('p', { class: 'note', id: 'live-stamp' })),
    section('Geschätzte Restdauer', dyn('eta'), h('p', { class: 'note', text: 'Durchsatz live aus dem laufenden Lauf (Pausen abgezogen), sonst Median-Dauer pro Job × Zeitanteil des Schritts. Nächte = das Strengere aus Zeit (Fensterlänge) und Budget (Nachtbudget, höchstens Wochen-Cap ÷ 7).' }), dyn('eta7')),
    section('Fortschritt', dyn('progress')),
    section('Nächte', h('div', { class: 'grid2' }, h('div', {}, h('h3', { text: 'Kosten pro Nacht' }), dyn('chart')), h('div', {}, h('h3', { text: 'Wochenverbrauch' }), dyn('weekly'))), dyn('nights')),
    section('Warteschlange', dyn('queue')),
    section('Qualität', dyn('quality')),
    section('Konfiguration', h('p', { class: 'note', text: 'Gilt ab dem nächsten Job, ohne Neustart. Der Nachtlauf liest die Werte vor jedem Job neu.' }), nodes.form, quiet('Änderungsprotokoll (letzte 30)', 'log')),
    section('Rede prüfen lassen', h('p', { class: 'note', text: 'Reden-IDs (eine pro Zeile) werden mit Priorität 2 für die nächste Nacht vorgemerkt: Extraktion, Treue-Prüfung und Faktenprüfung.' }), nodes.req),
    section('Pausenprotokoll', dyn('pauses')),
    h('p', { class: 'note after-chart', id: 'stamp' }));
}

function render(st) {
  state = st;
  const d = nodes.dyn;
  put(d.status, statusLine(st));
  put(d.progress, progressSection(st));
  put(d.eta7, h('p', { class: 'note' }, 'Zum Vergleich, Durchsatz der letzten 7 Nächte: ',
    ['extract', 'faith', 'check'].map((k, i) => `${i ? ' · ' : ''}${STAGE[k]} ${etaText(st.eta[k])}`).join(''),
    (st.stale || []).some((x) => x.n > 0) ? ` · nicht gezählt (alte Version): ${st.stale.map((x) => `${x.version} ${fmt(x.n)}`).join(', ')}` : '',
    st.reuse && st.reuse.reused > 0 ? ` · wiederverwendete Prüfungen: ${fmt(st.reuse.reused)} (≈ ${usd(st.reuse.saved_equiv)} gespart)` : ''));
  renderLive();
  put(d.chart, nightChart(st.nights, st.config.budget));
  put(d.weekly, weeklyBar(st.weekly));
  put(d.nights, nightsTable(st));
  put(d.queue, queueSection(st, act));
  put(d.quality, qualitySection(st));
  put(d.log, logSection(st));
  put(d.pauses, pauseSection(st));
  syncForm(st.config);
  document.getElementById('stamp').textContent = 'Stand: ' + when(st.now) + ' Uhr · aktualisiert sich alle 30 s';
}

async function act(path, body, okText) {
  try { const r = await api(path, body); alert(`${r.requeued ?? ''} ${okText}`.trim()); } catch (e) { alert('Fehler: ' + e.message); }
  refresh();
}

let busy = false;
async function refresh() {
  if (busy || active !== 'progress') return;
  busy = true;
  try {
    const st = await api('/api/status');
    if (active !== 'progress') return;
    if (!nodes) build();
    render(st);
  } catch (e) {
    if (!nodes) put(view, h('p', { class: 'error', text: 'Status konnte nicht geladen werden: ' + e.message }));
    else { const m = document.getElementById('stamp'); if (m) m.textContent = 'Aktualisierung fehlgeschlagen: ' + e.message; }
  } finally { busy = false; }
}

function initTheme() {
  const btn = document.getElementById('theme-btn');
  const mq = matchMedia('(prefers-color-scheme: dark)');
  const eff = () => document.documentElement.dataset.theme || (mq.matches ? 'dark' : 'light');
  const sync = () => btn.setAttribute('aria-label', eff() === 'dark' ? 'Helles Farbschema einschalten' : 'Dunkles Farbschema einschalten');
  btn.addEventListener('click', () => {
    const t = eff() === 'dark' ? 'light' : 'dark';
    document.documentElement.dataset.theme = t;
    try { localStorage.setItem('btvocab-theme', t); } catch (e) { /* ignore */ }
    sync();
  });
  mq.addEventListener('change', sync);
  sync();
}

function route() {
  const review = location.hash.startsWith('#/review');
  const next = review ? 'review' : 'progress';
  if (unmountReview) { unmountReview(); unmountReview = null; }
  active = next;
  nodes = null;
  for (const a of document.querySelectorAll('nav a')) {
    if (a.getAttribute('href') === (review ? '#/review' : '#/')) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
  }
  document.title = review ? 'btvocab – Admin: Review' : 'btvocab – Admin';
  if (review) unmountReview = mountReview(view);
  else { put(view, h('p', { class: 'loading', text: 'Daten werden geladen …' })); live = null; refresh().then(pollLive); }
}

initTheme();
addEventListener('hashchange', route);
route();
setInterval(refresh, 30000);
let rz;
addEventListener('resize', () => { clearTimeout(rz); rz = setTimeout(() => state && nodes && put(nodes.dyn.chart, nightChart(state.nights, state.config.budget)), 150); });
