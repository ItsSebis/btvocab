// btvocab website: hash router + pages. All content is rendered from data/*.json.
import { h, put, fmt, pct, range, fmtDate, fmtStamp, short, color, sortParties, setPartyOrder, hideTip, tipHead, tipRow, tipNote, table } from './lib.js';
import { dotPlot, trendChart, bars, heatmap } from './charts.js';
import { pageFactcheck } from './factcheck.js';

const MIN_SPK = 5;      // groups with fewer speakers are hidden by default ("sehr unsicher")
const MIN_SPEECHES = 100; // interaction heatmap: hide parties with fewer speeches in the WP
// 'fraktionslos' is not a political group; treated like a small group (hidden by default)
const unsure = (g) => g.speakers < MIN_SPK || g.party === 'fraktionslos';
const POPS = { all: 'Alle Reden', mps: 'Nur Abgeordnete' };
// German UI text per metric key; falls back to the (English) text in summary.json for new metrics.
const MET_DE = {
  mtld: { label: 'Abwechslung im Wortgebrauch (MTLD)', short: 'MTLD', hint: 'höher = weniger Wiederholungen', group: 'Wortschatz',
    description: 'Durchschnittliche Länge der Wortfolgen, in denen das Verhältnis verschiedener Wortstämme zu allen Wörtern über 0,72 bleibt. Höher = weniger Wiederholungen im Wortgebrauch. Kaum abhängig von der Redelänge. Misst Abwechslung, nicht Qualität: Wenige „wir“-Sätze und neu gebildete, wertende Wörter heben den Wert ebenso wie Fachvokabular.' },
  hdd: { label: 'Abwechslung im Wortgebrauch (HD-D)', short: 'HD-D', hint: 'höher = abwechslungsreicher', group: 'Wortschatz',
    description: 'Erwarteter Anteil verschiedener Wortstämme in einer zufälligen Stichprobe von 42 Wörtern. Höher = abwechslungsreicher.' },
  flesch_amstad: { label: 'Lesbarkeit (Flesch-Amstad)', short: 'Flesch-DE', hint: 'höher = leichter lesbar', group: 'Lesbarkeit',
    description: 'Deutsche Anpassung des Flesch-Lesbarkeitsindex: 180 − Wörter pro Satz − 58,5 × Silben pro Wort. Höher = leichter zu lesen.' },
  wstf1: { label: 'Wiener Sachtextformel', short: 'WSTF', hint: 'höher = schwieriger', group: 'Lesbarkeit',
    description: 'Schulstufe, ab der ein Text verständlich sein sollte (1. Wiener Sachtextformel). Höher = schwieriger.' },
  avg_sentence_len: { label: 'Wörter pro Satz', short: 'Wörter/Satz', hint: 'höher = längere Sätze', group: 'Lesbarkeit',
    description: 'Durchschnittliche Satzlänge in Wörtern.' },
  pct_long_words: { label: 'Lange Wörter (%)', short: '% lange Wörter', hint: 'höher = mehr lange Wörter', group: 'Lesbarkeit',
    description: 'Anteil der Wörter mit mehr als sechs Buchstaben – zusammengesetzte Wörter (Komposita) treiben diesen Wert nach oben.' },
  pct_function: { label: 'Funktionswörter (%)', short: '% Funktionswörter', hint: 'höher = mehr Artikel, Pronomen, Hilfsverben', group: 'Redestil',
    description: 'Anteil der Wörter aus geschlossenen Wortklassen: Artikel, Pronomen, Präpositionen, Konjunktionen, Hilfs- und Modalverben, Partikeln. Diese Wörter wiederholen sich ständig – je höher ihr Anteil, desto niedriger fällt die Abwechslung (MTLD) aus.' },
  wir_rate: { label: '„wir“, „uns“, „unser“ je 1.000 Wörter', short: 'wir/1.000', hint: 'höher = mehr Sprechen über die eigene Seite', group: 'Redestil',
    description: 'Wie oft die Redenden von sich als Gruppe sprechen („Wir haben … unsere Koalition …“). Typisch für Regierungsfraktionen, die eigenes Handeln erklären; die vielen Wiederholungen senken die Abwechslung im Wortgebrauch.' },
  sie_rate: { label: '„Sie“, „Ihnen“, „Ihr“ je 1.000 Wörter', short: 'Sie/1.000', hint: 'höher = mehr direkte Anrede', group: 'Redestil',
    description: 'Großgeschriebene Anredeformen: wie oft andere direkt angesprochen werden („Sie haben versagt“). Typisch für Opposition. Satzanfänge („Sie“ = „sie“) werden mitgezählt; das verzerrt alle Fraktionen gleich.' },
  pct_rare: { label: 'Seltene Wörter (%)', short: '% seltene Wörter', hint: 'höher = mehr seltene Wortformen', group: 'Redestil',
    description: 'Anteil der Wörter, deren Wortform in der gesamten Wahlperiode höchstens dreimal vorkommt – im Deutschen oft spontan gebildete Zusammensetzungen, technische wie wertende („Windradmonster“). Nur innerhalb einer Wahlperiode vergleichen: Der Wert hängt vom Umfang der Protokolle ab.' },
  question_rate: { label: 'Fragen je 1.000 Wörter', short: '?/1.000', hint: 'höher = mehr (rhetorische) Fragen', group: 'Redestil',
    description: 'Fragezeichen je 1.000 Wörter – meist rhetorische Fragen.' },
  exclaim_rate: { label: 'Ausrufe je 1.000 Wörter', short: '!/1.000', hint: 'höher = mehr Ausrufe', group: 'Redestil',
    description: 'Ausrufezeichen je 1.000 Wörter. Die Zeichensetzung stammt von den Stenografen und gibt die Betonung im Vortrag wieder.' },
  emo_negative: { label: 'Negative Emotionen je 1.000 Wörter', short: 'Negative Emotionen/1.000', hint: 'höher = mehr negative Emotionswörter', group: 'Emotionen (Wörterbuch ed8)',
    description: 'Emotionswörter nach dem Wörterbuch ed8 (Widmann & Wich 2023) je 1.000 Wörter: Wörter für Ärger, Angst, Ekel und Traurigkeit (ein Wort zählt einmal, auch wenn es mehreren Emotionen zugeordnet ist). Verneinte Begriffe („keine Gefahr“) zählen nicht.' },
  emo_positive: { label: 'Positive Emotionen je 1.000 Wörter', short: 'Positive Emotionen/1.000', hint: 'höher = mehr positive Emotionswörter', group: 'Emotionen (Wörterbuch ed8)',
    description: 'Emotionswörter nach dem Wörterbuch ed8 (Widmann & Wich 2023) je 1.000 Wörter: Wörter für Freude, Begeisterung, Stolz und Hoffnung. Höflichkeitsformeln („Liebe Kolleginnen“, „Vielen Dank“) sind ausgenommen. Verneinte Begriffe („keine Gefahr“) zählen nicht.' },
  anger: { label: 'Ärger je 1.000 Wörter', short: 'Ärger/1.000', hint: 'höher = mehr Ärger-Wörter', group: 'Emotionen (Wörterbuch ed8)',
    description: 'Emotionswörter nach dem Wörterbuch ed8 (Widmann & Wich 2023) je 1.000 Wörter: z. B. „Skandal“, „absurd“, „Wut“, „Heuchelei“. Verneinte Begriffe („keine Gefahr“) zählen nicht.' },
  fear: { label: 'Angst je 1.000 Wörter', short: 'Angst/1.000', hint: 'höher = mehr Angst-Wörter', group: 'Emotionen (Wörterbuch ed8)',
    description: 'Emotionswörter nach dem Wörterbuch ed8 (Widmann & Wich 2023) je 1.000 Wörter: z. B. „Gefahr“, „Krise“, „Bedrohung“, „Angst“. Verneinte Begriffe („keine Gefahr“) zählen nicht.' },
  disgust: { label: 'Ekel je 1.000 Wörter', short: 'Ekel/1.000', hint: 'höher = mehr Ekel-Wörter', group: 'Emotionen (Wörterbuch ed8)',
    description: 'Emotionswörter nach dem Wörterbuch ed8 (Widmann & Wich 2023) je 1.000 Wörter: z. B. „widerlich“, „schäbig“, „verlogen“. Verneinte Begriffe („keine Gefahr“) zählen nicht.' },
  sadness: { label: 'Traurigkeit je 1.000 Wörter', short: 'Traurigkeit/1.000', hint: 'höher = mehr Traurigkeit-Wörter', group: 'Emotionen (Wörterbuch ed8)',
    description: 'Emotionswörter nach dem Wörterbuch ed8 (Widmann & Wich 2023) je 1.000 Wörter: z. B. „Armut“, „Opfer“, „leiden“. Verneinte Begriffe („keine Gefahr“) zählen nicht.' },
  joy: { label: 'Freude je 1.000 Wörter', short: 'Freude/1.000', hint: 'höher = mehr Freude-Wörter', group: 'Emotionen (Wörterbuch ed8)',
    description: 'Emotionswörter nach dem Wörterbuch ed8 (Widmann & Wich 2023) je 1.000 Wörter: z. B. „gut“, „schön“, „freue“, „Wohlstand“. Verneinte Begriffe („keine Gefahr“) zählen nicht.' },
  enthusiasm: { label: 'Begeisterung je 1.000 Wörter', short: 'Begeisterung/1.000', hint: 'höher = mehr Begeisterung-Wörter', group: 'Emotionen (Wörterbuch ed8)',
    description: 'Emotionswörter nach dem Wörterbuch ed8 (Widmann & Wich 2023) je 1.000 Wörter: z. B. „schaffen“, „stärken“, „besser“, „investieren“. Verneinte Begriffe („keine Gefahr“) zählen nicht.' },
  pride: { label: 'Stolz je 1.000 Wörter', short: 'Stolz/1.000', hint: 'höher = mehr Stolz-Wörter', group: 'Emotionen (Wörterbuch ed8)',
    description: 'Emotionswörter nach dem Wörterbuch ed8 (Widmann & Wich 2023) je 1.000 Wörter: z. B. „Freiheit“, „ehrlich“, „hervorragend“. Verneinte Begriffe („keine Gefahr“) zählen nicht.' },
  hope: { label: 'Hoffnung je 1.000 Wörter', short: 'Hoffnung/1.000', hint: 'höher = mehr Hoffnung-Wörter', group: 'Emotionen (Wörterbuch ed8)',
    description: 'Emotionswörter nach dem Wörterbuch ed8 (Widmann & Wich 2023) je 1.000 Wörter: z. B. „Sicherheit“, „Vertrauen“, „Frieden“. Verneinte Begriffe („keine Gefahr“) zählen nicht.' },
};
const STYLE_KEYS = ['pct_function', 'wir_rate', 'sie_rate', 'pct_rare'];
const isEmotion = (k) => k.startsWith('emo_') || ['anger', 'fear', 'disgust', 'sadness', 'joy', 'enthusiasm', 'pride', 'hope'].includes(k);
function emotionNote() {
  return h('details', { class: 'box explainer' },
    h('summary', {}, h('b', { text: 'Wie werden Emotionen gemessen – und was heißt das?' })),
    h('p', { text: 'Gezählt werden Wörter aus dem Wörterbuch ed8, das für deutsche politische Texte entwickelt und an Bundestagsreden geprüft wurde (Widmann & Wich 2023). Es ordnet rund 20.000 Wortformen acht Emotionen zu. Ein Wörterbuch erkennt keine Ironie und keinen Zusammenhang: „Sicherheit“ zählt als Hoffnung, „Krieg“ als Angst – auch in einer nüchternen Debatte über Verteidigung. Die Werte zeigen daher auch, über welche Themen eine Fraktion spricht.' }),
    h('ul', {},
      h('li', { text: 'Regierungsfraktionen verwenden durchweg mehr positive Emotionswörter: Sie stellen eigene Vorhaben vor („stärken“, „investieren“, „schaffen“). Die Union lag in der Opposition deutlich niedriger als in Regierungszeiten; bei Grünen und FDP ist es ebenso.' }),
      h('li', { text: 'Die meisten negativen Emotionswörter kommen von den Fraktionen am Rand: PDS bzw. Die Linke in jeder Wahlperiode seit 1998, seit 2017 auch die AfD, 2024/25 das BSW.' }),
      h('li', { text: 'Abweichung vom Original-Wörterbuch: Anreden und Höflichkeitsformeln („Liebe Kolleginnen und Kollegen“, „Vielen Dank“) werden nicht gezählt – sie sind im Parlament Ritual, keine Emotion.' }),
      h('li', { text: 'Wörterbuchwerte sind eine grobe Näherung. Ein Vergleich innerhalb gleicher Themen und eine Prüfung mit einem Sprachmodell an Stichproben sind geplant.' })));
}
const KINDS = { applause: 'Beifall', heckle: 'Zwischenrufe', laughter: 'Lachen', amusement: 'Heiterkeit', objection: 'Widerspruch', agreement: 'Zustimmung' };
const kindLabel = (k) => KINDS[k] || k;

/* ---------- data ---------- */
const cache = {};
const load = (f) => (cache[f] ||= fetch('data/' + f).then((r) => {
  if (!r.ok) throw new Error(`${f}: HTTP ${r.status}`);
  return r.json();
}));
let META, SUM;
const metrics = () => SUM.metrics.map((m) => ({ ...m, ...(MET_DE[m.key] || {}) }));
const metricBy = (k) => metrics().find((m) => m.key === k) || metrics()[0];
const allWps = () => [...new Set([...META.coverage.map((c) => c.wp), ...Object.values(SUM.populations).flat().map((g) => g.wp)])].sort((a, b) => a - b);
const cov = (wp) => META.coverage.find((c) => c.wp === wp);

/* ---------- government / opposition per Wahlperiode (meta.government, from config/coalitions.csv) ---------- */
// Shares below MIN_GOV_SHARE are caretaker weeks at the start of a term (geschäftsführende Regierung).
const MIN_GOV_SHARE = 0.1, FULL_GOV_SHARE = 0.9;
const mmYYYY = (d) => `${d.slice(5, 7)}/${d.slice(0, 4)}`;
const dmY = (d) => d.split('-').reverse().join('.');
function roleOf(party, wp) {
  const sp = ((META.government || {})[wp] || []).find((g) => g.party === party);
  if (!sp || sp.share < MIN_GOV_SHARE) return { kind: 'opp', tag: null, label: 'Opposition', detail: 'Opposition' };
  const when = `${dmY(sp.from)}–${dmY(sp.to)}`;
  if (sp.share >= FULL_GOV_SHARE) return { kind: 'gov', tag: 'Reg.', label: 'Regierung', detail: `Regierungsfraktion (${when})` };
  const c = cov(wp), later = c && sp.from > c.first_date, earlier = c && sp.to < c.last_date;
  const span = later && earlier ? `${mmYYYY(sp.from)}–${mmYYYY(sp.to)}` : later ? `ab ${mmYYYY(sp.from)}` : `bis ${mmYYYY(sp.to)}`;
  return { kind: 'part', tag: 'Reg.*', label: `Regierung ${span}`, span, detail: `Regierungsfraktion ${span} (${when}), sonst Opposition` };
}
const roleText = (party, wp) => (party === 'fraktionslos' ? '–' : roleOf(party, wp).label);
/** "Regierung: SPD, Grüne, FDP (bis 11/2024) · Opposition: Union, AfD, Linke" for the parties shown. */
function govLine(wp, parties) {
  const gov = [], opp = [];
  for (const p of sortParties([...new Set(parties)].filter((x) => x !== 'fraktionslos'))) {
    const r = roleOf(p, wp);
    if (r.kind === 'opp') opp.push(short(p)); else gov.push(r.kind === 'part' ? `${short(p)} (${r.span})` : short(p));
  }
  return h('p', { class: 'gov-line' },
    h('span', { class: 'badge gov', text: 'Regierung' }), ' ', gov.join(', ') || '–', h('span', { class: 'sep', text: ' · ' }),
    h('span', { class: 'badge', text: 'Opposition' }), ' ', opp.join(', ') || '–');
}
const roleBadge = (party, wp) => { const r = roleOf(party, wp); return r.tag ? h('small', { class: 'badge gov', title: r.detail, text: r.tag }) : null; };
const years = (wp) => { const c = cov(wp); return c ? `${c.first_date.slice(0, 4)}–${c.last_date.slice(0, 4)}` : ''; };
const downloads = (...files) => h('p', { class: 'downloads' }, 'CSV herunterladen:', files.map((f) => h('a', { href: 'data/' + f, download: f, text: f })));

/* ---------- routing & state in the hash ---------- */
function route() {
  const raw = decodeURI(location.hash.slice(1)) || '/';
  const [path, q = ''] = raw.split('?');
  return { path: path || '/', params: new URLSearchParams(q) };
}
function writeParams(path, obj) {
  const q = Object.entries(obj).filter(([, v]) => v != null && v !== '' && v !== false)
    .map(([k, v]) => `${k}=${encodeURIComponent(v).replace(/%2C/g, ',')}`).join('&');
  history.replaceState(null, '', '#' + path + (q ? '?' + q : ''));
}
let current = null; // { redraw } of the active page, called on resize

/* ---------- small UI builders ---------- */
let uid = 0;
function radioChips(legend, name, options, value, onChange, swatch) {
  const n = name + ++uid;
  return h('fieldset', { class: 'ctl' }, h('legend', { text: legend }),
    h('div', { class: 'chips' }, options.map(([v, label]) => h('label', { class: 'chip' },
      h('input', { type: 'radio', name: n, value: v, checked: String(v) === String(value), onchange: () => onChange(v) }),
      h('span', {}, swatch ? h('i', { style: { background: swatch(v) } }) : null, label)))));
}
function checkChips(legend, options, values, onChange) {
  const box = h('div', { class: 'chips' });
  const fire = () => {
    const sel = [...box.querySelectorAll('input:checked')].map((i) => i.value);
    onChange(sel);
  };
  options.forEach(([v, label]) => box.append(h('label', { class: 'chip' },
    h('input', { type: 'checkbox', value: v, checked: values.includes(String(v)), onchange: (e) => {
      if (!box.querySelector('input:checked')) e.target.checked = true; // keep at least one
      fire();
    } }), h('span', { text: label }))));
  return h('fieldset', { class: 'ctl' }, h('legend', { text: legend }), box);
}
function selectCtl(label, options, value, onChange) {
  const id = 'sel' + ++uid;
  const opt = ([v, t]) => h('option', { value: v, selected: String(v) === String(value), text: t });
  // options: [value, text, group?]; consecutive options with the same group form an <optgroup>
  const kids = [];
  for (const o of options) {
    const last = kids[kids.length - 1];
    if (!o[2]) kids.push(opt(o));
    else if (last && last.tagName === 'OPTGROUP' && last.label === o[2]) last.append(opt(o));
    else kids.push(h('optgroup', { label: o[2] }, opt(o)));
  }
  return h('div', { class: 'ctl' }, h('label', { class: 'cap', for: id, text: label }),
    h('select', { id, onchange: (e) => onChange(e.target.value) }, kids));
}
function legend(parties, line = true) {
  return h('ul', { class: 'legend', 'aria-label': 'Legende' }, parties.map((p) =>
    h('li', {}, h('i', { class: line ? 'lk' : 'sq', style: { background: color(p) } }), short(p))));
}

/* ---------- metric helpers ---------- */
function groupTip(g, met) {
  const v = g.m[met.key], d = met.decimals;
  return () => [
    tipHead(`${g.party} · ${g.wp}. WP`),
    tipRow(color(g.party), fmt(v.est, d), met.short),
    tipNote(`95-%-KI ${range(v.lo, v.hi, d)}`),
    tipNote(`${fmt(g.speakers)} Redende · ${fmt(g.speeches)} Reden`),
    g.party !== 'fraktionslos' ? tipNote(roleOf(g.party, g.wp).detail) : null,
    g.gov_share > 0 ? tipNote(`${pct(g.gov_share)} der Reden von Regierungsmitgliedern`) : null,
    unsure(g) ? tipNote(g.speakers < MIN_SPK ? 'Weniger als 5 Redende – sehr unsicher' : 'Sammelwert fraktionsloser Abgeordneter – sehr unsicher') : null,
  ].filter(Boolean);
}
function dotRows(gs, met) {
  const d = met.decimals;
  return gs.filter((g) => g.m[met.key]).sort((a, b) => b.m[met.key].est - a.m[met.key].est).map((g) => {
    const v = g.m[met.key], small = unsure(g);
    return {
      party: g.party, est: v.est, lo: v.lo, hi: v.hi, small, tag: g.party === 'fraktionslos' ? null : roleOf(g.party, g.wp).tag,
      label: short(g.party) + (small ? ` (n = ${g.speakers})` : ''),
      aria: `${short(g.party)}: ${fmt(v.est, d)}, 95-%-KI ${range(v.lo, v.hi, d)}, ${fmt(g.speakers)} Redende` + (small ? ', sehr unsicher' : ''),
      tip: groupTip(g, met),
    };
  });
}
function domainOf(gs, key) {
  let a = Infinity, b = -Infinity;
  for (const g of gs) if (g.m[key]) { a = Math.min(a, g.m[key].lo); b = Math.max(b, g.m[key].hi); }
  return [a, b];
}
function trendSeries(gs, met) {
  const by = new Map();
  for (const g of gs) {
    const v = g.m[met.key]; if (!v) continue;
    if (!by.has(g.party)) by.set(g.party, new Map());
    by.get(g.party).set(g.wp, { ...v, small: unsure(g), g });
  }
  return sortParties([...by.keys()]).map((p) => ({ party: p, pts: by.get(p) }));
}
// Trend lines only for parties present in at least 3 Wahlperioden (others clutter the chart;
// they stay in the per-WP panels and the table).
const LONG_RUN = 3;
const longRun = (series) => series.filter((se) => se.pts.size >= LONG_RUN);
function drawTrend(box, wps, series, met) {
  const d = met.decimals;
  const at = (i) => series.map((se) => se.pts.get(wps[i])).filter(Boolean).sort((a, b) => b.est - a.est);
  trendChart(box, {
    wps, series, aria: `${met.label} nach Wahlperiode, eine Linie je Fraktion mit 95-%-Konfidenzband`,
    colTip: (i) => [tipHead(`${wps[i]}. Wahlperiode · ${met.short}`),
      ...at(i).map((p) => tipRow(color(p.g.party), fmt(p.est, d), `${short(p.g.party)}${roleOf(p.g.party, p.g.wp).tag ? ' · ' + roleOf(p.g.party, p.g.wp).tag : ''} (${range(p.lo, p.hi, d)})${p.small ? ' · sehr unsicher' : ''}`)),
      tipNote('Reg. = Regierungsfraktion, * = nur zeitweise')],
    colAria: (i) => `${wps[i]}. Wahlperiode: ` + at(i).map((p) => `${short(p.g.party)} ${fmt(p.est, d)}`).join(', '),
  });
}

/* ---------- government vs opposition, pooled ---------- */
const BLOCS = ['Regierung', 'Opposition'];
const BLOC_NOTE = 'Gepoolt: alle Reden der Fraktionen, die am Tag der Rede die Bundesregierung trugen, gegen alle Reden der übrigen Fraktionen (ohne Fraktionslose). Wechselt eine Fraktion die Seite, zählt jede Rede nach ihrem Datum. Mittelwert über Redende mit 95-%-Konfidenzintervall.';
const blocGroups = (pop) => ((SUM.blocs || {})[pop] || []);
function blocInsight(wp, met) {
  const gs = blocGroups('all').filter((g) => g.wp === wp && g.m[met.key]);
  const R = gs.find((g) => g.party === 'Regierung'), O = gs.find((g) => g.party === 'Opposition');
  if (!R || !O) return null;
  const d = met.decimals, r = R.m[met.key], o = O.m[met.key], clear = r.hi < o.lo || o.hi < r.lo;
  return h('li', {}, h('b', { text: `Regierung gegen Opposition, ${wp}. WP: ` }),
    `${met.label} ${fmt(r.est, d)} bei den Regierungsfraktionen gegen ${fmt(o.est, d)} bei der Opposition (alle Reden zusammengefasst). `,
    clear ? 'Der Unterschied ist größer als die statistische Unsicherheit.' : 'Der Unterschied liegt innerhalb der statistischen Unsicherheit.');
}

/* ---------- page: Überblick ---------- */
function extremes(gs, met) {
  const r = gs.filter((g) => g.m[met.key] && !unsure(g)).sort((a, b) => b.m[met.key].est - a.m[met.key].est);
  return r.length >= 2 ? r : null;
}
function insightFor(gs, met, wp) {
  const r = extremes(gs, met); if (!r) return null;
  const d = met.decimals, top = r[0], sec = r[1], bot = r[r.length - 1];
  const v = (g) => g.m[met.key];
  const overlap = v(top).lo <= v(sec).hi;
  return h('li', {}, h('b', { text: `${met.label}, ${wp}. WP: ` }),
    `höchster Wert bei ${short(top.party)} (${fmt(v(top).est, d)}; 95-%-KI ${range(v(top).lo, v(top).hi, d)}), niedrigster bei ${short(bot.party)} (${fmt(v(bot).est, d)}). `,
    overlap
      ? `Der Abstand zu ${short(sec.party)} (${fmt(v(sec).est, d)}) liegt innerhalb der statistischen Unsicherheit – die Konfidenzintervalle überlappen.`
      : `Auch der Abstand zu ${short(sec.party)} (${fmt(v(sec).est, d)}) ist größer als die statistische Unsicherheit (Konfidenzintervalle überlappen nicht).`,
    met.hint ? ` (${met.hint[0].toUpperCase() + met.hint.slice(1)}.)` : '');
}
function govInsight(gs, wp) {
  const gov = sortParties(gs.filter((g) => g.gov_share > 0).map((g) => g.party)).map((p) => gs.find((g) => g.party === p));
  if (!gov.length) return null;
  const parts = gov.map((g) => `${pct(g.gov_share)} bei ${short(g.party)}`);
  const list = parts.length > 1 ? parts.slice(0, -1).join(', ') + ' und ' + parts.slice(-1) : parts[0];
  return h('li', {}, h('b', { text: `Regierungsreden, ${wp}. WP: ` }),
    `Von Regierungsmitgliedern stammen ${list} der Reden. Solche Reden folgen oft anderen Mustern als Oppositionsreden – Unterschiede zwischen Fraktionen sind daher nicht allein der Fraktion zuzuschreiben. Der Schalter „Nur Abgeordnete“ blendet sie aus.`);
}

async function pageOverview(v) {
  const wps = allWps(), latest = wps[wps.length - 1];
  const sum = (k) => META.coverage.reduce((a, c) => a + (c[k] || 0), 0);
  const last = META.coverage.map((c) => c.last_date).sort().pop();
  const tile = (lab, val) => h('div', { class: 'tile' }, h('div', { class: 'lab', text: lab }), h('div', { class: 'val', text: val }));
  const gsAll = SUM.populations.all || Object.values(SUM.populations)[0];
  const gsLatest = gsAll.filter((g) => g.wp === latest);
  const mk = metricBy('mtld'), read = metrics().find((m) => m.key === 'flesch_amstad');
  const dotBox = h('div', { class: 'chart' }), trendBox = h('div', { class: 'chart' });
  const shown = gsAll.filter((g) => !unsure(g));
  const series = longRun(trendSeries(shown, mk));
  put(v, 
    h('h1', { text: 'Wie sprechen die Fraktionen im Bundestag?' }),
    h('p', { class: 'lede', text: 'Diese Seite wertet die Plenarprotokolle des Deutschen Bundestags sprachlich aus: wie abwechslungsreich der Wortschatz der Reden ist, wie leicht sie zu lesen sind, welche Wörter für eine Fraktion typisch sind und wer bei wem Beifall spendet oder dazwischenruft. Alle Werte beschreiben Texte – nicht die Intelligenz von Personen oder die Qualität von Politik.' }),
    h('div', { class: 'tiles' },
      tile('Wahlperioden', wps.length > 1 ? `${wps[0]}.–${latest}.` : `${latest}.`),
      tile('Sitzungen', fmt(sum('sessions'))),
      tile('Reden', fmt(sum('speeches'))),
      tile('Zwischenrufe & Kommentare', fmt(META.comments)),
      tile('Letzte Sitzung', last ? last.split('-').reverse().join('.') : '–')),
    h('h2', { text: 'Auf einen Blick' }),
    h('ul', { class: 'insights' }, insightFor(gsLatest, mk, latest), read ? insightFor(gsLatest, read, latest) : null, blocInsight(latest, mk), govInsight(gsLatest, latest)),
    h('h2', { text: `${mk.label} in der ${latest}. Wahlperiode` }),
    h('p', { class: 'sub', text: `Mittelwert der Redenden je Fraktion mit 95-%-Konfidenzintervall; alle Reden; nur Fraktionen mit mindestens ${MIN_SPK} Redenden, ohne Fraktionslose. ${mk.hint ? mk.hint[0].toUpperCase() + mk.hint.slice(1) + '.' : ''}` }),
    govLine(latest, gsLatest.filter((g) => !unsure(g)).map((g) => g.party)),
    dotBox,
    h('h2', { text: `${mk.label} im Verlauf` }),
    h('p', { class: 'sub', text: 'Je Wahlperiode; die helle Fläche zeigt das 95-%-Konfidenzintervall. Lücken: Fraktion in dieser Wahlperiode nicht vertreten.' }),
    legend(series.map((se) => se.party)),
    trendBox,
    h('p', { class: 'after-chart' }, h('a', { class: 'more', href: `#/metriken?m=${mk.key}`, text: 'Alle Kennzahlen, Wahlperioden und Tabellen →' })),
    h('section', { class: 'box', 'aria-labelledby': 'caveats' },
      h('h2', { id: 'caveats', text: 'Was zeigt das – und was nicht' }),
      h('ul', {},
        h('li', { text: 'Die Kennzahlen beschreiben die Sprache von Reden: Abwechslung im Wortgebrauch, Satz- und Wortlänge. Sie sagen nichts über Intelligenz, Bildung oder die Qualität politischer Positionen.' }),
        h('li', {}, 'Hohe Abwechslung heißt nicht „besserer Wortschatz“: Wenige „wir“-Sätze, viel direkte Anrede und neu gebildete, wertende Wörter heben den Wert. ', h('a', { href: '#/metriken?m=mtld', text: 'Warum liegen AfD und Linke vorn?' })),
        h('li', { text: 'Regierung oder Opposition: Regierungsmitglieder halten andere Reden (Gesetzentwürfe, Berichte) als die Opposition. Der Schalter „Nur Abgeordnete“ zeigt die Werte ohne Regierungsreden.' }),
        h('li', { text: 'Themen prägen den Wortschatz: Wer viel über Haushalt, Recht oder Technik spricht, nutzt andere Wörter als in Debatten über Alltagsthemen.' }),
        h('li', { text: 'Die Protokolle sind redigiert: Versprecher, Füllwörter und Dialekt werden geglättet. Gemessen wird also der protokollierte, nicht der gesprochene Text.' }),
        h('li', { text: 'Unsicherheit: Die Intervalle zeigen, wie stark ein Wert davon abhängt, welche Abgeordneten gesprochen haben. Überlappen sie, ist ein Unterschied nicht belastbar.' }),
        h('li', {}, 'Details zu Daten und Verfahren: ', h('a', { href: '#/methode', text: 'Methode' }), '.'))));
  const draw = () => {
    dotPlot(dotBox, { rows: dotRows(gsLatest.filter((g) => !unsure(g)), mk), domain: domainOf(gsLatest.filter((g) => !unsure(g)), mk.key), dec: mk.decimals, aria: `${mk.label} je Fraktion, ${latest}. Wahlperiode` });
    drawTrend(trendBox, wps.filter((w) => series.some((se) => se.pts.has(w))), series, mk);
  };
  draw();
  current = { redraw: draw };
}

/* ---------- explainer: why do AfD and Linke lead on MTLD? ---------- */
const FINDINGS_URL = 'https://github.com/ItsSebis/btvocab/blob/main/docs/findings-afd-mtld.md';
function explainer(active) {
  const link = (k, t) => k === active ? h('b', { text: t }) : h('a', { href: `#/metriken?m=${k}`, text: t });
  return h('details', { class: 'box explainer', open: active === 'mtld' },
    h('summary', {}, h('b', { text: 'Warum liegen AfD und Linke bei der Abwechslung vorn?' })),
    h('p', { text: 'Die Abwechslung im Wortgebrauch (MTLD) misst, wie selten sich Wörter wiederholen – nicht, wie gut oder gebildet eine Rede ist. Seit der Wiedervereinigung lag in jeder Wahlperiode eine Fraktion oder Gruppe am Rand des Parlaments vorn, die nie im Bund regiert hat: zuerst PDS bzw. Die Linke (1990–94 auch Bündnis 90/Grüne aus Ostdeutschland), seit 2017 auch die AfD. Für die frühe Bundesrepublik gilt das nicht – die KPD hatte 1949–53 den niedrigsten Wert. Der Abstand bleibt bestehen, wenn man nur Reden gleicher Länge oder nur Reden zum selben Tagesordnungspunkt vergleicht. Er entsteht durch einen Redestil, der sich an diesen Kennzahlen zeigt:' }),
    h('ul', {},
      h('li', {}, link('wir_rate', 'Weniger „wir“'), ': Regierungsfraktionen erklären eigenes Handeln („Wir haben … unsere Koalition …“) und wiederholen dabei dieselben Pronomen und Hilfsverben. Wer opponiert, spricht über andere.'),
      h('li', {}, link('sie_rate', 'Mehr „Sie“'), ': Oppositionsreden sprechen die Regierung direkt an – sichtbar auch bei Union und Grünen, sobald sie in der Opposition sind.'),
      h('li', {}, link('pct_function', 'Weniger Funktionswörter'), ': Artikel, Pronomen und Hilfsverben wiederholen sich ständig; ein geringerer Anteil hebt die Abwechslung.'),
      h('li', {}, link('pct_rare', 'Mehr seltene Wörter'), ': Neben Fachbegriffen vor allem neu gebildete, wertende Zusammensetzungen („Windradmonster“, „Reichenghettos“). Im Deutschen kann man solche Wörter frei bilden – jede zählt als neues Wort.'),
      h('li', {}, 'Mehr ', link('question_rate', 'rhetorische Fragen'), ' und ', link('exclaim_rate', 'Ausrufe'), ': ein zugespitzter, auf Konfrontation angelegter Stil.')),
    h('p', {}, 'Eine hohe Abwechslung ist also kein Qualitätsurteil. Ausführliche Auswertung mit Tests (Redelänge, Themen, einzelne Redner:innen): ',
      h('a', { href: FINDINGS_URL, text: 'Analyse auf GitHub' }), '.'));
}

/* ---------- page: Wortschatz & Lesbarkeit ---------- */
async function pageMetrics(v, params) {
  const wps = allWps();
  const pops = Object.keys(SUM.populations);
  const st = {
    m: metricBy(params.get('m')).key,
    pop: pops.includes(params.get('pop')) ? params.get('pop') : pops[0],
    wp: (params.get('wp') || '').split(',').filter((w) => wps.includes(+w)),
    small: params.get('small') === '1',
  };
  if (!st.wp.length) st.wp = wps.map(String);
  const content = h('div');
  const set = (k, val) => {
    st[k] = val;
    writeParams('/metriken', { m: st.m, pop: st.pop, wp: st.wp.length === wps.length ? null : st.wp.join(','), small: st.small ? 1 : null });
    build();
  };
  put(v, 
    h('h1', { text: 'Wortschatz, Stil & Lesbarkeit' }),
    h('p', { class: 'lede', text: `${metrics().length} Kennzahlen je Fraktion und Wahlperiode. Jeder Punkt ist der Mittelwert über die Redenden einer Fraktion; die Linie daneben zeigt das 95-%-Konfidenzintervall.` }),
    h('div', { class: 'controls' },
      selectCtl('Kennzahl', metrics().map((m) => [m.key, m.label, m.group]), st.m, (x) => set('m', x)),
      radioChips('Reden', 'pop', pops.map((p) => [p, POPS[p] || p]), st.pop, (x) => set('pop', x)),
      checkChips('Wahlperioden', wps.map((w) => [String(w), `${w}.`]), st.wp, (x) => set('wp', x)),
      h('fieldset', { class: 'ctl' }, h('legend', { text: 'Kleine Gruppen' }), h('div', { class: 'chips' },
        h('label', { class: 'chip' }, h('input', { type: 'checkbox', checked: st.small, onchange: (e) => set('small', e.target.checked) }),
          h('span', { text: `< ${MIN_SPK} Redende & Fraktionslose zeigen` }))))),
    content);

  let draw = () => {};
  function build() {
    const met = metricBy(st.m), sel = st.wp.map(Number).sort((a, b) => a - b);
    const gs = SUM.populations[st.pop].filter((g) => sel.includes(g.wp) && g.m[met.key] && (st.small || !unsure(g)));
    const dom = domainOf(gs, met.key);
    const panels = sel.slice().reverse().map((wp) => ({ wp, box: h('div', { class: 'chart' }), gs: gs.filter((g) => g.wp === wp) })).filter((p) => p.gs.length);
    const allSeries = trendSeries(gs, met), series = st.small ? allSeries : longRun(allSeries);
    const trendBox = h('div', { class: 'chart' });
    const bgs = blocGroups(st.pop).filter((g) => sel.includes(g.wp) && g.m[met.key]);
    const bSeries = trendSeries(bgs, met).filter((se) => BLOCS.includes(se.party));
    const blocBox = bSeries.length === 2 ? h('div', { class: 'chart' }) : null;
    const anySmall = gs.some(unsure);
    put(content, 
      h('p', { class: 'metric-desc' }, h('b', { text: met.label + '. ' }), met.description),
      ['mtld', 'hdd', ...STYLE_KEYS].includes(met.key) ? explainer(met.key) : null,
      isEmotion(met.key) ? emotionNote() : null,
      blocBox ? [
        h('h2', { text: 'Regierung gegen Opposition' }),
        h('p', { class: 'sub', text: BLOC_NOTE + ` ${POPS[st.pop] || st.pop}.` }),
        legend(BLOCS),
        blocBox,
        h('details', { class: 'tbl' }, h('summary', { text: 'Tabelle Regierung / Opposition' }),
          table(`${met.label} – Regierung gegen Opposition, ${POPS[st.pop] || st.pop}`,
            [{ label: 'WP' }, { label: 'Block' }, { label: 'Wert', right: true }, { label: '95-%-KI', right: true }, { label: 'Redende', right: true }, { label: 'Reden', right: true }],
            sel.slice().reverse().flatMap((wp) => BLOCS.map((b) => bgs.find((g) => g.wp === wp && g.party === b)).filter(Boolean)
              .map((g) => [`${g.wp}.`, g.party, fmt(g.m[met.key].est, met.decimals), range(g.m[met.key].lo, g.m[met.key].hi, met.decimals), fmt(g.speakers), fmt(g.speeches)])))),
      ] : null,
      h('h2', { text: 'Nach Wahlperiode' }),
      h('p', { class: 'sub', text: `${POPS[st.pop] || st.pop}${st.pop === 'mps' ? ' (ohne Reden von Regierungsmitgliedern)' : ''}. Sortiert nach Wert; alle Felder teilen dieselbe Achse. Rechts der Mittelwert.` }),
      h('div', { class: 'multiples' }, panels.map((p) => h('div', { class: 'panel' },
        h('h3', {}, `${p.wp}. Wahlperiode`, h('small', { text: years(p.wp) })), govLine(p.wp, p.gs.map((g) => g.party)), p.box))),
      anySmall ? h('p', { class: 'note', text: `Hohle Punkte: weniger als ${MIN_SPK} Redende oder Fraktionslose (keine politische Gruppe) – sehr unsicher, nicht vergleichbar.` }) : null,
      h('h2', { text: 'Verlauf' }),
      h('p', { class: 'sub', text: `Eine Linie je Fraktion, helle Fläche = 95-%-Konfidenzintervall. Lücken: Fraktion in dieser Wahlperiode nicht vertreten.${allSeries.length > series.length ? ` Fraktionen, die in weniger als ${LONG_RUN} der gewählten Wahlperioden vertreten waren, sind nur oben und in der Tabelle zu sehen.` : ''}` }),
      legend(series.map((se) => se.party)),
      trendBox,
      h('details', { class: 'tbl' }, h('summary', { text: 'Tabelle mit allen Werten' }),
        table(`${met.label} – ${POPS[st.pop] || st.pop}`,
          [{ label: 'WP' }, { label: 'Fraktion' }, { label: 'Rolle' }, { label: 'Wert', right: true }, { label: '95-%-KI', right: true }, { label: 'Redende', right: true }, { label: 'Reden', right: true }, { label: 'Mittlere Länge (Wörter)', right: true }, { label: 'Regierungsanteil', right: true }],
          sel.slice().reverse().flatMap((wp) => sortParties(gs.filter((g) => g.wp === wp).map((g) => g.party)).map((p) => {
            const g = gs.find((x) => x.wp === wp && x.party === p), m = g.m[met.key];
            return [`${wp}.`, g.party + (unsure(g) ? ' (sehr unsicher)' : ''), roleText(g.party, wp), fmt(m.est, met.decimals), range(m.lo, m.hi, met.decimals), fmt(g.speakers), fmt(g.speeches), fmt(g.median_tokens), pct(g.gov_share)];
          }))),
        downloads('summary.csv', 'summary_mps.csv')));
    draw = () => {
      for (const p of panels) dotPlot(p.box, { rows: dotRows(p.gs, met), domain: dom, dec: met.decimals, aria: `${met.label} je Fraktion, ${p.wp}. Wahlperiode` });
      drawTrend(trendBox, sel, series, met);
      if (blocBox) drawTrend(blocBox, sel.filter((w) => bSeries.some((se) => se.pts.has(w))), bSeries, met);
    };
    draw();
  }
  build();
  current = { redraw: () => draw() };
}

/* ---------- page: Typische Wörter ---------- */
async function pageWords(v, params) {
  const W = await load('words.json');
  const wps = Object.keys(W.wps).map(Number).sort((a, b) => a - b);
  const st = { wp: wps.includes(+params.get('wp')) ? +params.get('wp') : wps[wps.length - 1], p: params.get('p'), n: [10, 20, 40].includes(+params.get('n')) ? +params.get('n') : 20 };
  const ctl = h('div', { class: 'controls' }), content = h('div');
  put(v, 
    h('h1', { text: 'Typische Wörter' }),
    h('p', { class: 'lede', text: 'Welche Wörter verwendet eine Fraktion deutlich häufiger – oder seltener – als alle anderen Fraktionen derselben Wahlperiode zusammen?' }),
    ctl, content,
    h('section', { class: 'box' }, h('h2', { text: 'Wie wird das berechnet?' }),
      h('p', { class: 'prose', text: 'Für jedes Wort wird das gewichtete Log-Odds-Verhältnis mit informativem Dirichlet-Prior berechnet (Monroe, Colaresi & Quinn 2008): Wie viel wahrscheinlicher ist das Wort in Reden dieser Fraktion als in Reden aller anderen? Der Prior aus dem Gesamtkorpus dämpft seltene Wörter, damit Einzelfälle nicht dominieren. Der z-Wert setzt den Unterschied ins Verhältnis zu seiner Unsicherheit: Je größer der Betrag, desto deutlicher die Abweichung; Werte über etwa 2 gelten als klar.' }),
      h('p', { class: 'prose note', text: 'Wörter werden kleingeschrieben und gegenderte Formen (z. B. „Bürger:innen“) zusammengeführt. Typische Wörter spiegeln vor allem Themen und Rollen wider (etwa Anreden in Regierungsreden) – nicht Wortschatzgröße.' })));

  function build() {
    const blocsW = (W.blocs || {})[st.wp] || {};
    const byP = { ...W.wps[st.wp], ...blocsW };
    const parties = sortParties(Object.keys(W.wps[st.wp]));
    const blocKeys = BLOCS.filter((b) => blocsW[b]);
    const isBloc = blocKeys.includes(st.p);
    if (!parties.includes(st.p) && !isBloc) st.p = parties[0];
    writeParams('/woerter', { wp: st.wp, p: st.p, n: st.n === 20 ? null : st.n });
    put(ctl, 
      radioChips('Wahlperiode', 'wp', wps.map((w) => [w, `${w}.`]), st.wp, (x) => { st.wp = +x; build(); }),
      radioChips('Fraktion', 'party', parties.map((p) => [p, [short(p), roleBadge(p, st.wp)]]), st.p, (x) => { st.p = x; build(); }, color),
      blocKeys.length === 2 ? radioChips('oder gepoolt', 'bloc', blocKeys.map((b) => [b, b]), st.p, (x) => { st.p = x; build(); }, color) : null,
      selectCtl('Anzahl', [[10, '10 Wörter'], [20, '20 Wörter'], [40, '40 Wörter']], st.n, (x) => { st.n = +x; build(); }));
    const d = byP[st.p], idx = Object.fromEntries(W.fields.map((f, i) => [f, i]));
    const row = (r) => ({ word: r[idx.word], z: r[idx.zeta], cp: r[idx.count_party], cr: r[idx.count_rest] });
    const over = d.over.slice(0, st.n).map(row), under = d.under.slice(0, st.n).map(row);
    const max = Math.max(...over.map((r) => Math.abs(r.z)), ...under.map((r) => Math.abs(r.z)));
    const name = short(st.p);
    const item = (r) => ({
      label: r.word, v: Math.abs(r.z),
      aria: `${r.word}: z ${fmt(r.z, 1)}, ${fmt(r.cp)}-mal bei ${name}, ${fmt(r.cr)}-mal bei den übrigen Fraktionen`,
      tip: () => [tipHead(r.word), tipRow(color(st.p), fmt(r.z, 2), 'z-Wert'), tipNote(`${fmt(r.cp)}-mal bei ${name}`), tipNote(`${fmt(r.cr)}-mal bei den übrigen Fraktionen`)],
    });
    const b1 = h('div', { class: 'chart' }), b2 = h('div', { class: 'chart' });
    put(content, 
      h('h2', { text: `${name} in der ${st.wp}. Wahlperiode` }),
      govLine(st.wp, parties),
      h('p', { class: 'sub', text: isBloc
        ? `Alle Reden der ${st.p === 'Regierung' ? 'Regierungsfraktionen' : 'Oppositionsfraktionen'} zusammen (Koalition am Tag der Rede, ohne Fraktionslose) gegen die der ${st.p === 'Regierung' ? 'Opposition' : 'Regierungsfraktionen'}: ${fmt(d.tokens)} Wörter. Balkenlänge = Betrag des z-Werts.`
        : `${fmt(d.tokens)} Wörter in Reden der Fraktion. Balkenlänge = Betrag des z-Werts; Häufigkeiten im Tooltip und in der Tabelle.` }),
      h('div', { class: 'two-col' },
        h('div', {}, h('h3', { text: isBloc ? `Häufiger als bei der ${st.p === 'Regierung' ? 'Opposition' : 'Regierung'}` : 'Häufiger als bei anderen' }), b1),
        h('div', {}, h('h3', { text: isBloc ? `Seltener als bei der ${st.p === 'Regierung' ? 'Opposition' : 'Regierung'}` : 'Seltener als bei anderen' }), b2)),
      h('details', { class: 'tbl' }, h('summary', { text: 'Tabelle' }),
        table(`Typische Wörter: ${st.p}, ${st.wp}. WP`,
          [{ label: 'Wort' }, { label: 'Richtung' }, { label: 'z-Wert', right: true }, { label: `Anzahl ${name}`, right: true }, { label: 'Anzahl übrige', right: true }],
          [...over.map((r) => [r.word, 'häufiger', fmt(r.z, 2), fmt(r.cp), fmt(r.cr)]), ...under.map((r) => [r.word, 'seltener', fmt(r.z, 2), fmt(r.cp), fmt(r.cr)])]),
        downloads('distinctive_words.csv')));
    draw = () => {
      bars(b1, { items: over.map(item), max, c: color(st.p), dec: 1, aria: `Wörter, die ${name} häufiger verwendet` });
      bars(b2, { items: under.map(item), max, c: color(st.p), dec: 1, aria: `Wörter, die ${name} seltener verwendet` });
    };
    draw();
  }
  let draw = () => {};
  build();
  current = { redraw: () => draw() };
}

/* ---------- page: Zwischenrufe & Beifall ---------- */
async function pageInteraction(v, params) {
  const I = await load('interactions.json');
  const wps = Object.keys(I.wps).map(Number).sort((a, b) => a - b);
  const st = { wp: wps.includes(+params.get('wp')) ? +params.get('wp') : wps[wps.length - 1], k: params.get('k') || 'applause' };
  const ctl = h('div', { class: 'controls' }), content = h('div');
  const fi = Object.fromEntries(I.fields.map((f, i) => [f, i]));
  put(v, 
    h('h1', { text: 'Zwischenrufe & Beifall' }),
    h('p', { class: 'lede', text: 'Die Protokolle vermerken Reaktionen im Saal: Beifall, Zwischenrufe, Lachen und mehr. Die Matrix zeigt, welche Fraktion bei Reden welcher Fraktion wie oft reagiert – bezogen auf 100 Reden, damit große und kleine Fraktionen vergleichbar sind.' }),
    ctl, content);
  let draw = () => {};
  function build() {
    const D = I.wps[st.wp];
    const kinds = Object.keys(D.cells).sort((a, b) => {
      const ka = Object.keys(KINDS), i = ka.indexOf(a), j = ka.indexOf(b);
      return (i < 0 ? 99 : i) - (j < 0 ? 99 : j) || a.localeCompare(b);
    });
    if (!kinds.includes(st.k)) st.k = kinds[0];
    writeParams('/interaktion', { wp: st.wp, k: st.k });
    put(ctl, 
      radioChips('Wahlperiode', 'wp', wps.map((w) => [w, `${w}.`]), st.wp, (x) => { st.wp = +x; build(); }),
      radioChips('Art der Reaktion', 'kind', kinds.map((k) => [k, kindLabel(k)]), st.k, (x) => { st.k = x; build(); }));
    const sp = D.speeches;
    const parties = sortParties(Object.keys(sp).filter((p) => sp[p] >= MIN_SPEECHES));
    const hidden = sortParties(Object.keys(sp).filter((p) => sp[p] < MIN_SPEECHES));
    const cells = new Map();
    for (const c of D.cells[st.k] || []) cells.set(c[fi.from] + '\u0000' + c[fi.to], c);
    const kl = kindLabel(st.k);
    const get = (from, to) => {
      const c = cells.get(from + '\u0000' + to), w = c ? c[fi.whole] : 0, pa = c ? c[fi.partial] : 0;
      const val = ((w + pa) / sp[to]) * 100;
      return {
        v: val, w, pa,
        aria: `${kl} von ${short(from)} bei Reden von ${short(to)}: ${fmt(val, 1)} je 100 Reden`,
        tip: () => [tipHead(`${kl}: ${short(from)} bei Reden von ${short(to)}`), tipRow(null, fmt(val, 1), 'je 100 Reden'),
          tipNote(`${fmt(w)} × ganze Fraktion · ${fmt(pa)} × Teile der Fraktion`), tipNote(`${fmt(sp[to])} Reden von ${short(to)}`)],
      };
    };
    let max = 0;
    for (const r of parties) for (const c of parties) max = Math.max(max, get(r, c).v);
    const box = h('div', { class: 'chart' });
    const B = (I.blocs || {})[st.wp];
    const bBox = B && BLOCS.every((b) => B.speeches[b]) ? h('div', { class: 'chart' }) : null;
    const bCells = new Map();
    if (bBox) for (const c of B.cells[st.k] || []) bCells.set(c[fi.from] + '\u0000' + c[fi.to], c);
    const bGet = (from, to) => {
      const c = bCells.get(from + '\u0000' + to), w = c ? c[fi.whole] : 0, pa = c ? c[fi.partial] : 0;
      const val = ((w + pa) / B.speeches[to]) * 100;
      return { v: val, aria: `${kl} der ${from} bei Reden der ${to}: ${fmt(val, 1)} je 100 Reden`,
        tip: () => [tipHead(`${kl}: ${from} bei Reden der ${to}`), tipRow(null, fmt(val, 1), 'je 100 Reden'), tipNote(`${fmt(w + pa)} Ereignisse · ${fmt(B.speeches[to])} Reden`)] };
    };
    const bMax = bBox ? Math.max(...BLOCS.flatMap((r) => BLOCS.map((c) => bGet(r, c).v)), 0.1) : 0;
    const step = (i) => fmt(((i / 8) ** 2) * max, max < 10 ? 1 : 0);
    put(content, 
      h('h2', { text: `${kl} in der ${st.wp}. Wahlperiode` }),
      govLine(st.wp, parties),
      h('p', { class: 'sub', text: 'Zeile: Fraktion, die reagiert. Spalte: Fraktion der redenden Person. Wert: Ereignisse je 100 Reden der Spaltenfraktion.' }),
      h('div', { class: 'ramp', 'aria-hidden': 'true' }, h('span', { text: step(0) }),
        h('span', { class: 'bins' }, [0, 1, 2, 3, 4, 5, 6, 7].map((i) => h('i', { style: { background: `var(--seq-${i})` } }))),
        h('span', { text: `${fmt(max, max < 10 ? 1 : 0)} je 100 Reden (Wurzelskala, damit auch kleine Werte unterscheidbar bleiben)` })),
      box,
      bBox ? [
        h('h3', { class: 'bloc-h', text: `${kl}: Regierung gegen Opposition` }),
        h('p', { class: 'sub', text: 'Alle Regierungsfraktionen bzw. alle Oppositionsfraktionen zusammengefasst (Koalition am Tag der Rede). Eine Reaktion mehrerer Fraktionen desselben Blocks („Beifall bei der CDU/CSU und der SPD“) zählt einmal. Je 100 Reden des redenden Blocks.' }),
        bBox,
      ] : null,
      h('p', { class: 'note', text: 'Das Protokoll unterscheidet, ob eine ganze Fraktion reagiert („Beifall bei der SPD“) oder nur einzelne Abgeordnete („Beifall bei Abgeordneten der SPD“). Beides zählt hier als ein Ereignis; die Aufteilung steht im Tooltip und in der Tabelle. Zwischenrufe einzelner Personen werden ihrer Fraktion zugeordnet.' }),
      hidden.length ? h('p', { class: 'note', text: `Ausgeblendet (weniger als ${MIN_SPEECHES} Reden in dieser Wahlperiode): ${hidden.map(short).join(', ')}.` }) : null,
      I.unclassified_share != null ? h('p', { class: 'note', text: `${pct(I.unclassified_share, 1)} der Kommentare im Protokoll ließen sich nicht automatisch einordnen und fehlen hier.` }) : null,
      h('details', { class: 'tbl' }, h('summary', { text: 'Tabelle' }),
        table(`${kl}, ${st.wp}. WP – je 100 Reden der redenden Fraktion`,
          [{ label: 'Reaktion von' }, { label: 'Rede von' }, { label: 'je 100 Reden', right: true }, { label: 'ganze Fraktion', right: true }, { label: 'Teile', right: true }, { label: 'Reden', right: true }],
          parties.flatMap((r) => parties.map((c) => { const g = get(r, c); return [short(r), short(c), fmt(g.v, 1), fmt(g.w), fmt(g.pa), fmt(sp[c])]; }))),
        downloads('interactions.csv')));
    draw = () => {
      heatmap(box, { rows: parties, cols: parties, get, max, aria: `${kl} je 100 Reden: Zeilen reagierende Fraktion, Spalten redende Fraktion, ${st.wp}. Wahlperiode` });
      if (bBox) heatmap(bBox, { rows: BLOCS, cols: BLOCS, get: bGet, max: bMax, aria: `${kl} je 100 Reden zwischen Regierung und Opposition, ${st.wp}. Wahlperiode` });
    };
    draw();
  }
  build();
  current = { redraw: () => draw() };
}

/* ---------- page: Methode ---------- */
async function pageMethod(v) {
  const P = META.population || {};
  const mets = metrics();
  put(v, 
    h('h1', { text: 'Methode' }),
    h('p', { class: 'lede', text: 'Wie die Zahlen auf dieser Seite entstehen – und wo ihre Grenzen liegen.' }),
    h('div', { class: 'prose' },
      h('h2', { text: 'Datenquellen' }),
      h('ul', {}, (META.sources || []).map((s) => h('li', {}, h('a', { href: s.url, text: s.name }), s.note ? ` – ${s.note}` : ''))),
      table('Abdeckung je Wahlperiode', [{ label: 'WP' }, { label: 'Zeitraum' }, { label: 'Sitzungen', right: true }, { label: 'Reden', right: true }],
        META.coverage.map((c) => [`${c.wp}.`, `${fmtDate(c.first_date)} – ${fmtDate(c.last_date)}`, fmt(c.sessions), fmt(c.speeches)])),
      h('h2', { text: 'Verarbeitung' }),
      h('ol', {},
        h('li', { text: 'Abruf der Plenarprotokolle als XML beim Bundestag; neue Sitzungen werden über die DIP-Schnittstelle gefunden.' }),
        h('li', { text: 'Zerlegung in einzelne Reden mit Redner:in, Fraktion und Rolle (Abgeordnete oder Regierungsmitglied). Kommentare im Text – Beifall, Zwischenrufe, Lachen usw. – werden abgetrennt und nach Art und Fraktion klassifiziert.' }),
        h('li', { text: `Kennzahlen je Rede: Abwechslung auf Basis von Wortstämmen, Redestil auf Basis der Wortformen (Liste der Funktionswörter im Quellcode). Reden mit weniger als ${fmt(P.min_tokens || 0)} Wörtern werden nicht ausgewertet.` }),
        h('li', { text: `Aggregation: Zuerst wird je Redner:in gemittelt, dann über alle Redenden einer Fraktion – jede Person zählt gleich, unabhängig davon, wie oft sie spricht. Das ${fmt((P.ci_level || 0.95) * 100)}-%-Konfidenzintervall stammt aus einem Bootstrap über Redende (${fmt(P.bootstrap_iters || 0)} Wiederholungen).` }),
        h('li', { text: 'Emotionen: Wörterbuch ed8 (Widmann & Wich 2023, Political Analysis 31(4), doi:10.1017/pan.2022.15; Daten CC0), exakte Wortformen, verneinte Begriffe („nicht“, „kein“ + Wort) ausgenommen, Höflichkeitsformeln ausgenommen; je 1.000 Wörter.' }),
        h('li', { text: 'Typische Wörter: gewichtete Log-Odds mit informativem Dirichlet-Prior (Monroe, Colaresi & Quinn 2008), jede Fraktion gegen alle übrigen derselben Wahlperiode.' }),
        h('li', { text: 'Export als JSON und CSV; diese Seite erzeugt alle Diagramme direkt im Browser aus diesen Dateien.' })),
      h('h2', { text: 'Kennzahlen' }),
      h('dl', {}, mets.map((m) => [h('dt', {}, h('b', { text: m.label })), h('dd', { text: m.description })])),
      h('h2', { text: 'Regierung und Opposition' }),
      h('p', { text: 'Für jede Wahlperiode ist markiert, welche Fraktionen die Bundesregierung trugen („Reg.“). Wechselte die Koalition während der Wahlperiode, steht ein Stern („Reg.*“) und der Zeitraum, etwa „Regierung bis 11/2024“. Grundlage ist eine Tabelle der Koalitionen mit Datum (im Quellcode: config/coalitions.csv). Die wenigen Wochen einer geschäftsführenden Regierung zu Beginn einer Wahlperiode zählen nicht als Regierungszeit.' }),
      h('p', { text: 'Gepoolter Vergleich „Regierung gegen Opposition“ (Kennzahlen, Emotionen, typische Wörter, Zwischenrufe, Faktencheck): Jede Rede wird nach der Koalition an ihrem Datum dem Regierungs- oder Oppositionsblock zugeordnet; Fraktionslose fehlen. Innerhalb eines Blocks wird wie bei den Fraktionen über Redende gemittelt, das Konfidenzintervall stammt aus einem Bootstrap über Redende. Reden von Regierungsmitgliedern zählen bei „Alle Reden“ zur Regierung, bei „Nur Abgeordnete“ fehlen sie.' }),
      h('h2', { text: 'Grundgesamtheiten' }),
      h('ul', {},
        h('li', { text: '„Alle Reden“: alle Reden von Mitgliedern einer Fraktion, auch wenn sie als Regierungsmitglied sprechen.' }),
        h('li', { text: '„Nur Abgeordnete“: ohne Reden in der Rolle als Regierungsmitglied (Minister:innen, Staatssekretär:innen).' }),
        h('li', { text: `Gruppen mit weniger als ${MIN_SPK} Redenden sowie fraktionslose Abgeordnete werden standardmäßig ausgeblendet; eingeblendet sind sie als „sehr unsicher“ markiert (hohle Punkte).` })),
      h('h2', { text: 'Grenzen' }),
      h('ul', {},
        h('li', { text: 'Rolle: Regierung und Opposition sprechen über andere Dinge und in anderen Formaten. Unterschiede zwischen Fraktionen können daher an der Rolle liegen.' }),
        h('li', { text: 'Themen, Redezeit und Redeformat (Debattenbeitrag, Kurzintervention, Bericht) beeinflussen alle Kennzahlen.' }),
        h('li', { text: 'Die Protokolle sind sprachlich bearbeitet; Lesbarkeitsformeln wurden für geschriebene Texte entwickelt.' }),
        h('li', { text: 'Fraktionslose Abgeordnete bilden keine politische Gruppe; ihre Werte sind ein Sammelwert.' }),
        h('li', { text: 'Kommentare sind nicht vollständig erfasst – nur was das Protokoll vermerkt, wird gezählt.' })),
      h('h2', { text: 'Lizenz & Quellcode' }),
      h('p', {}, 'Daten: Deutscher Bundestag / DIP (dip.bundestag.de); Plenarprotokolle sind amtliche Werke (§ 5 UrhG). Vergleichsdaten: CPP-BT (Fobbe), CC0. Quellcode: ',
        h('a', { href: 'https://github.com/ItsSebis/btvocab', text: 'github.com/ItsSebis/btvocab' }), '.'),
      h('p', { class: 'note', text: `Erzeugt am ${fmtStamp(META.generated)} · btvocab ${META.version}` })));
  current = null;
}

/* ---------- page: Emotionen nach Thema ---------- */
const EMO_DE = { negative: 'Negativ (gesamt)', positive: 'Positiv (gesamt)', anger: 'Ärger', fear: 'Angst', disgust: 'Ekel', sadness: 'Traurigkeit', joy: 'Freude', enthusiasm: 'Begeisterung', pride: 'Stolz', hope: 'Hoffnung' };
function validationSection(V) {
  if (!V) return null;
  const P = (x) => `${fmt(100 * x.est, 0)} % (${fmt(100 * x.lo, 0)}–${fmt(100 * x.hi, 0)})`;
  const parties = sortParties(V.parties.map((p) => p.party)).map((p) => V.parties.find((x) => x.party === p));
  return h('section', {},
    h('h2', { text: 'Wie gut misst das Wörterbuch?' }),
    h('p', { class: 'sub', text: `Prüfung an ${fmt(V.n)} zufällig gezogenen Sätzen (je ein Satz aus einer Rede, gleich viele je Fraktion und Wahlperiode). Ein Sprachmodell (${V.model}) hat jeden Satz gelesen und die ausgedrückten Emotionen bestimmt; daneben steht, was das Wörterbuch im selben Satz findet. Anteil der Sätze mit mindestens einer negativen bzw. positiven Emotion, in Klammern das 95-%-Konfidenzintervall.` }),
    table('Emotionen in Stichprobensätzen: Sprachmodell und Wörterbuch',
      [{ label: 'Fraktion' }, { label: 'Sätze', right: true }, { label: 'negativ (Modell)', right: true }, { label: 'negativ (Wörterbuch)', right: true }, { label: 'positiv (Modell)', right: true }, { label: 'positiv (Wörterbuch)', right: true }],
      parties.map((g) => [g.party, fmt(g.n), P(g.llm_neg), P(g.dict_neg), P(g.llm_pos), P(g.dict_pos)])),
    h('details', { class: 'tbl' }, h('summary', { text: 'Übereinstimmung je Emotion' }),
      table('Wörterbuch gemessen am Sprachmodell',
        [{ label: 'Emotion' }, { label: 'Modell', right: true }, { label: 'Wörterbuch', right: true }, { label: 'Treffergenauigkeit', right: true }, { label: 'Erkennungsrate', right: true }, { label: 'Cohens κ', right: true }],
        V.emotions.map((e) => [EMO_DE[e.emotion] || e.emotion, pct(e.llm), pct(e.dict), pct(e.precision), pct(e.recall), fmt(e.kappa, 2)])),
      h('p', { class: 'note', text: 'Treffergenauigkeit: Anteil der Wörterbuch-Treffer, die auch das Modell sieht. Erkennungsrate: Anteil der vom Modell gesehenen Emotionen, die das Wörterbuch findet. Cohens κ: 1 = volle Übereinstimmung, 0 = nicht besser als Zufall.' })));
}

const MIN_CELL = 20; // party × topic cells with fewer speeches are left empty
const MIN_COVERAGE = 0.5; // show results once half of the speeches have a topic
async function pageTopics(v, params) {
  let TE;
  try { TE = await load('topic_emotion.json'); } catch { TE = null; }
  const intro = [
    h('h1', { text: 'Emotionen nach Thema' }),
    h('p', { class: 'lede', text: 'Über Krieg, Migration oder Pflege wird emotionaler gesprochen als über Haushaltsrecht. Wer viel über aufgeladene Themen spricht, wirkt deshalb emotionaler – auch ohne emotionaleren Stil. Hier wird jede Rede mit dem Durchschnitt aller Reden zum selben Thema verglichen.' }),
  ];
  if (!TE) {
    put(v, ...intro, h('p', { class: 'note', text: 'Die Tagesordnungspunkte werden gerade Themen zugeordnet; die Auswertung erscheint hier, sobald Ergebnisse vorliegen. Emotionswerte ohne Themenvergleich: ' }, h('a', { href: '#/metriken?m=emo_negative', text: 'Kennzahl „Negative Emotionen“' })));
    current = null;
    return;
  }
  const share = TE.coverage.speeches_labelled / Math.max(1, TE.coverage.speeches_total);
  // Only Wahlperioden in which at least MIN_COVERAGE of the speeches have a topic.
  const covOf = (w) => TE.wps[w].speeches_with_topic / Math.max(1, TE.wps[w].speeches);
  const ready = Object.keys(TE.wps).filter((w) => covOf(w) >= MIN_COVERAGE);
  if (!ready.length) {
    put(v, ...intro, validationSection(TE.validation), h('p', { class: 'note', text: `Die Tagesordnungspunkte werden gerade von einem Sprachmodell Themen zugeordnet: bisher ${fmt(TE.coverage.titles_labelled)} von ${fmt(TE.coverage.titles_total)} (${pct(share)} der Reden). Ergebnisse erscheinen hier ab ${pct(MIN_COVERAGE)} Abdeckung. Emotionswerte ohne Themenvergleich: ` }, h('a', { href: '#/metriken?m=emo_negative', text: 'Kennzahl „Negative Emotionen“' })));
    current = null;
    return;
  }
  const wps = ready.map(Number).sort((a, b) => a - b);
  const pending = Object.keys(TE.wps).length - ready.length;
  const st = { wp: wps.includes(+params.get('wp')) ? +params.get('wp') : wps[wps.length - 1] };
  const topicName = new Map(TE.topics.map(([c, n]) => [c, n]));
  const cov = TE.coverage;
  const content = h('div');
  put(v, ...intro,
    h('p', { class: 'note', text: `Themenzuordnung: ${fmt(cov.titles_labelled)} von ${fmt(cov.titles_total)} Tagesordnungspunkten (${pct(cov.speeches_labelled / Math.max(1, cov.speeches_total))} der Reden) wurden von einem Sprachmodell (${TE.model}) einem von 21 Politikfeldern des Comparative Agendas Project zugeordnet${cov.titles_labelled < cov.titles_total ? ` – die Zuordnung läuft noch${pending ? `; ${pending} Wahlperioden erscheinen, sobald mindestens ${pct(MIN_COVERAGE)} ihrer Reden zugeordnet sind` : ''}` : ''}. Tagesordnungspunkte ohne eigenes Thema (z. B. „Befragung der Bundesregierung“) fehlen. Nur Abgeordnete. Vor 2013 stammen die Titel aus den Textprotokollen (für rund 80 % der Reden erkennbar).` }),
    h('div', { class: 'controls' }, radioChips('Wahlperiode', 'tewp', wps.map((w) => [w, `${w}.`]), st.wp, (x) => { st.wp = +x; writeParams('/emotionen', { wp: x }); build(); })),
    content);
  let draw = () => {};
  function build() {
    const W = TE.wps[st.wp];
    const parties = sortParties(W.adjusted.map((a) => a.party));
    const adjRows = (k, lab) => W.adjusted.filter((a) => a[k].n >= MIN_SPK).sort((a, b) => b[k].est - a[k].est).map((a) => ({
      party: a.party, est: a[k].est, lo: a[k].lo, hi: a[k].hi, small: false, label: short(a.party), tag: roleOf(a.party, st.wp).tag,
      aria: `${short(a.party)}: ${fmt(a[k].est, 2)} ${lab} je 1.000 Wörter gegenüber dem Themendurchschnitt, 95-%-KI ${range(a[k].lo, a[k].hi, 2)}`,
      tip: () => [tipHead(`${a.party} · ${st.wp}. WP`), tipRow(color(a.party), (a[k].est >= 0 ? '+' : '') + fmt(a[k].est, 2), `${lab} je 1.000 Wörter ggü. Themendurchschnitt`),
        tipNote(`95-%-KI ${range(a[k].lo, a[k].hi, 2)}`), tipNote(`${fmt(a.speeches)} Reden mit Thema · ${fmt(a[k].n)} Redende`), tipNote(roleOf(a.party, st.wp).detail)],
    }));
    const negRows = adjRows('neg', 'negative Emotionswörter'), posRows = adjRows('pos', 'positive Emotionswörter');
    const blocRows = (W.adjusted_blocs || []).filter((a) => BLOCS.includes(a.bloc));
    const bRows = (k, lab) => blocRows.map((a) => ({
      party: a.bloc, est: a[k].est, lo: a[k].lo, hi: a[k].hi, small: false, label: a.bloc,
      aria: `${a.bloc}: ${fmt(a[k].est, 2)} ${lab} je 1.000 Wörter gegenüber dem Themendurchschnitt, 95-%-KI ${range(a[k].lo, a[k].hi, 2)}`,
      tip: () => [tipHead(`${a.bloc} · ${st.wp}. WP`), tipRow(color(a.bloc), (a[k].est >= 0 ? '+' : '') + fmt(a[k].est, 2), `${lab} je 1.000 Wörter ggü. Themendurchschnitt`),
        tipNote(`95-%-KI ${range(a[k].lo, a[k].hi, 2)}`), tipNote(`${fmt(a.speeches)} Reden · ${fmt(a[k].n)} Redende`)],
    }));
    const bNegBox = h('div', { class: 'chart' }), bPosBox = h('div', { class: 'chart' });
    const sym = (rows) => { const m = Math.max(0.5, ...rows.flatMap((r) => [Math.abs(r.lo), Math.abs(r.hi)])); return [-m, m]; };
    const negBox = h('div', { class: 'chart' }), posBox = h('div', { class: 'chart' }), hmBox = h('div', { class: 'chart hm' });
    const level = new Map(W.topics.map(([t, n, neg, pos]) => [t, { n, neg, pos }]));
    const cells = new Map(W.cells.map(([p, t, n, s, neg, pos]) => [`${p}|${t}`, { n, s, neg, pos }]));
    const okCell = (p, t) => (cells.get(`${p}|${t}`)?.n || 0) >= MIN_CELL;
    const topics = [...level.entries()].filter(([t, l]) => l.n >= 50 && parties.some((p) => okCell(p, t))).sort((a, b) => b[1].neg - a[1].neg).map(([t]) => t);
    const hmParties = parties.filter((p) => topics.some((t) => okCell(p, t)));
    const tname = (t) => topicName.get(t) || String(t);
    const maxNeg = Math.max(...W.cells.filter((c) => c[2] >= MIN_CELL).map((c) => c[4]), 1);
    put(content,
      govLine(st.wp, parties),
      h('h2', { text: 'Negative Emotionen – im Vergleich zum selben Thema' }),
      h('p', { class: 'sub', text: 'Abweichung vom Durchschnitt aller Reden zum selben Thema in derselben Wahlperiode, in Wörtern je 1.000. 0 = so emotional wie üblich bei diesen Themen. Mittelwert über Redende mit 95-%-Konfidenzintervall.' }),
      negBox,
      h('h2', { text: 'Positive Emotionen – im Vergleich zum selben Thema' }),
      posBox,
      blocRows.length ? [
        h('h2', { text: 'Regierung gegen Opposition' }),
        h('p', { class: 'sub', text: 'Dieselbe themenbereinigte Abweichung, alle Regierungs- bzw. Oppositionsfraktionen zusammengefasst (Koalition am Tag der Rede, nur Abgeordnete).' }),
        h('div', { class: 'two-col' }, h('div', {}, h('h3', { text: 'Negative Emotionen' }), bNegBox), h('div', {}, h('h3', { text: 'Positive Emotionen' }), bPosBox)),
      ] : null,
      h('h2', { text: 'Negative Emotionswörter nach Thema' }),
      h('p', { class: 'note', text: `${pct(covOf(st.wp))} der Reden dieser Wahlperiode haben ein Thema.` }),
      h('p', { class: 'sub', text: `Je 1.000 Wörter; Themen sortiert nach dem Durchschnitt aller Fraktionen (oben = emotionalste Debatten). Leere Felder: weniger als ${MIN_CELL} Reden.` }),
      hmBox,
      h('details', { class: 'tbl' }, h('summary', { text: 'Tabelle' }),
        table(`Emotionen nach Thema, ${st.wp}. Wahlperiode`,
          [{ label: 'Fraktion' }, { label: 'Rolle' }, { label: 'Negativ ggü. Thema', right: true }, { label: '95-%-KI', right: true }, { label: 'Positiv ggü. Thema', right: true }, { label: '95-%-KI', right: true }, { label: 'Anteil Reden zu den emotionalsten Themen', right: true }, { label: 'Reden', right: true }],
          parties.map((p) => { const a = W.adjusted.find((x) => x.party === p);
            return [p, roleText(p, st.wp), fmt(a.neg.est, 2), range(a.neg.lo, a.neg.hi, 2), fmt(a.pos.est, 2), range(a.pos.lo, a.pos.hi, 2), a.hot_share == null ? '–' : pct(a.hot_share), fmt(a.speeches)]; })),
        downloads('topic_emotion.csv')),
      validationSection(TE.validation),
      h('section', { class: 'box' },
        h('h2', { text: 'Zur Einordnung' }),
        h('ul', {},
          h('li', { text: 'Die Werte in den Diagrammen stammen aus dem Wörterbuch ed8, das alle Reden abdeckt. Es zählt auch neutrale Wörter („Problem“, „Sicherheit“) und übersieht Ironie und Empörung ohne Gefühlswörter.' }),
          h('li', { text: 'Die Prüfung oben zeigt: Ein Sprachmodell, das jeden Satz liest, findet viel größere Unterschiede zwischen den Fraktionen als das Wörterbuch – und bei ihm liegt die AfD vorn, beim Wörterbuch Die Linke. Das Modell zählt Kritik und Empörung großzügig als negative Emotion; die Rangfolge ist daher belastbarer als die absoluten Anteile.' }),
          h('li', { text: 'Die Themen hat ein Sprachmodell anhand der Titel der Tagesordnungspunkte zugeordnet; eine Stichprobe von 150 Titeln war zu rund 95 % richtig.' }),
          h('li', { text: 'Regierung oder Opposition prägt den Ton stärker als die Partei: Wer regiert, stellt eigene Vorhaben vor; wer opponiert, kritisiert.' }))));
    draw = () => {
      dotPlot(negBox, { rows: negRows, domain: sym(negRows), dec: 2, aria: `Negative Emotionswörter gegenüber dem Themendurchschnitt, ${st.wp}. Wahlperiode` });
      dotPlot(posBox, { rows: posRows, domain: sym(posRows), dec: 2, aria: `Positive Emotionswörter gegenüber dem Themendurchschnitt, ${st.wp}. Wahlperiode` });
      if (blocRows.length) {
        const bn = bRows('neg', 'negative Emotionswörter'), bp = bRows('pos', 'positive Emotionswörter');
        dotPlot(bNegBox, { rows: bn, domain: sym(bn), dec: 2, aria: `Negative Emotionswörter, Regierung gegen Opposition, ${st.wp}. Wahlperiode` });
        dotPlot(bPosBox, { rows: bp, domain: sym(bp), dec: 2, aria: `Positive Emotionswörter, Regierung gegen Opposition, ${st.wp}. Wahlperiode` });
      }
      heatmap(hmBox, {
        rows: topics.map(tname), cols: hmParties, max: maxNeg,
        aria: `Negative Emotionswörter je 1.000 nach Thema (Zeilen) und Fraktion (Spalten), ${st.wp}. Wahlperiode`,
        get: (rowName, p) => {
          const t = topics.find((x) => tname(x) === rowName), c = cells.get(`${p}|${t}`);
          if (!c || c.n < MIN_CELL) return { v: null };
          const l = level.get(t);
          return { v: c.neg, aria: `${rowName}, ${short(p)}: ${fmt(c.neg, 1)} negative Emotionswörter je 1.000 (Themendurchschnitt ${fmt(l.neg, 1)}), ${fmt(c.n)} Reden`,
            tip: () => [tipHead(`${rowName} · ${short(p)}`), tipRow(color(p), fmt(c.neg, 1), 'negative Emotionswörter je 1.000'), tipNote(`Themendurchschnitt ${fmt(l.neg, 1)}`), tipNote(`${fmt(c.n)} Reden · ${fmt(c.s)} Redende`)] };
        },
      });
    };
    draw();
  }
  build();
  current = { redraw: () => draw() };
}

/* ---------- shell ---------- */
const PAGES = {
  '/': [pageOverview, 'Überblick'], '/metriken': [pageMetrics, 'Wortschatz & Stil'], '/woerter': [pageWords, 'Typische Wörter'],
  '/emotionen': [pageTopics, 'Emotionen'],
  '/faktencheck': [async (v) => { current = await pageFactcheck(v, load); }, 'Faktencheck'],
  '/interaktion': [pageInteraction, 'Zwischenrufe & Beifall'], '/methode': [pageMethod, 'Methode'],
};
let lastPath = null;
async function render() {
  hideTip();
  const { path, params } = route();
  const [page, title] = PAGES[path] || PAGES['/'];
  const view = document.getElementById('view');
  for (const a of document.querySelectorAll('nav a')) {
    if (a.getAttribute('href') === '#' + path) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
  }
  document.title = `${title} – btvocab`;
  const changed = lastPath !== null && lastPath !== path;
  lastPath = path;
  current = null;
  try {
    await page(view, params);
  } catch (e) {
    console.error(e);
    put(view, h('h1', { text: title }), h('p', { class: 'error', text: 'Die Daten konnten nicht geladen werden. Bitte später erneut versuchen.' }));
  }
  if (changed) { scrollTo(0, 0); document.getElementById('main').focus({ preventScroll: true }); }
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

async function main() {
  initTheme();
  try {
    [META, SUM] = await Promise.all([load('meta.json'), load('summary.json')]);
  } catch (e) {
    console.error(e);
    put(document.getElementById('view'), h('p', { class: 'error', text: 'Die Daten konnten nicht geladen werden.' }));
    return;
  }
  setPartyOrder(META.party_order);
  document.getElementById('generated').textContent = `Stand: ${fmtStamp(META.generated)} · v${META.version}`;
  addEventListener('hashchange', render);
  let w = innerWidth, t;
  addEventListener('resize', () => {
    clearTimeout(t);
    t = setTimeout(() => { if (innerWidth !== w && current) { w = innerWidth; current.redraw(); } }, 150);
  });
  render();
}
main();
