// Fact-check preview page (#/faktencheck). Built from data/factcheck_pilot.json (`btvocab claims pilot`).
// Real data: claims an LLM extracted from a small pilot sample of speeches — all UNCHECKED.
// Verdict examples are FICTIONAL (fictional speaker, clearly labelled): no verdict about a real
// person is shown before a human review exists (docs/factcheck-plan.md, personality rights).
import { h, put, fmt, pct, fmtDate, short, color, sortParties, tipHead, tipRow, tipNote, table } from './lib.js';
import { bars } from './charts.js';

const TYPE_DE = { statistik: 'Statistik', historisch: 'Historisch', rechtlich: 'Recht', zitat: 'Zitat', ereignis: 'Ereignis', vergleich: 'Vergleich' };
const STATUS = {
  ok: ['Bestätigt', 'st-ok'], vague: ['Ungenau', 'st-vague'], wrong: ['Widerlegt', 'st-wrong'],
  review: ['In Prüfung', 'st-review'], none: ['Ungeprüft', 'st-none'], na: ['Nicht prüfbar', 'st-none'],
};
const badge = (k) => h('span', { class: `status ${STATUS[k][1]}`, text: STATUS[k][0] });
const pdfUrl = (s) => `https://dserver.bundestag.de/btp/${String(s.wp).padStart(2, '0')}/${String(s.wp).padStart(2, '0')}${String(s.session).padStart(3, '0')}.pdf`;
const usd = (x) => (x == null ? '–' : x < 0.01 ? '< 0,01 $' : x < 100 ? `${fmt(x, 2)} $` : `${fmt(x, 0)} $`);
const dur = (hrs) => (hrs < 1 ? `${fmt(hrs * 60, 0)} min` : hrs < 48 ? `${fmt(hrs, 1)} h` : `${fmt(hrs / 24, 1)} Tage`);

/* Fictional verdict examples: invented speaker, real and checkable statistics. */
const EXAMPLES = [
  { status: 'ok', tier: 'B', quote: 'Die Inflationsrate lag im Jahresdurchschnitt 2023 bei 5,9 Prozent.',
    claim: 'Die jährliche Inflationsrate (Verbraucherpreisindex) betrug 2023 in Deutschland 5,9 %.',
    finding: 'Laut Statistischem Bundesamt betrug die Veränderung des Verbraucherpreisindex 2023 gegenüber dem Vorjahr +5,9 %. Abweichung: 0,0 Prozentpunkte (Toleranz ±0,2).',
    sources: [['Destatis, GENESIS-Tabelle 61111-0001 (Verbraucherpreisindex, Jahreswerte)', 'https://www-genesis.destatis.de/datenbank/online/statistic/61111/table/61111-0001']],
    review: 'Zwei Prüfende, übereinstimmend' },
  { status: 'vague', tier: 'B', quote: 'Die Preise sind 2022 um fast acht Prozent gestiegen.',
    claim: 'Die jährliche Inflationsrate betrug 2022 in Deutschland knapp 8 %.',
    finding: 'Zunächst meldete Destatis 7,9 % (Basisjahr 2015). Mit der Umstellung auf das Basisjahr 2020 im Februar 2023 wurde der Wert auf 6,9 % revidiert. Die Aussage gibt einen veralteten Stand wieder.',
    sources: [['Destatis, GENESIS-Tabelle 61111-0001 (Verbraucherpreisindex, Basis 2020)', 'https://www-genesis.destatis.de/datenbank/online/statistic/61111/table/61111-0001']],
    review: 'Zwei Prüfende, übereinstimmend' },
  { status: 'wrong', tier: 'B', quote: 'In unserem Land leben über 100 Millionen Menschen.',
    claim: 'Deutschland hat mehr als 100 Millionen Einwohnerinnen und Einwohner.',
    finding: 'Laut Bevölkerungsfortschreibung lebten Ende 2024 rund 83,6 Millionen Menschen in Deutschland. Abweichung: mehr als 16 Millionen.',
    sources: [['Destatis, GENESIS-Tabelle 12411-0001 (Bevölkerungsstand)', 'https://www-genesis.destatis.de/datenbank/online/statistic/12411/table/12411-0001']],
    review: 'Zwei Prüfende, übereinstimmend; Redner vor Veröffentlichung angeschrieben' },
  { status: 'review', tier: 'A', quote: 'Die Bundesregierung hat die Mittel für dieses Programm halbiert.',
    claim: 'Die Bundesregierung hat die Haushaltsmittel des Programms um die Hälfte gekürzt.',
    finding: 'Ein veröffentlichter Faktencheck einer Redaktion bezieht sich möglicherweise auf diese Aussage. Die Zuordnung (Person, Datum, Wortlaut) wird geprüft; bis dahin kein Urteil.',
    sources: [], review: 'Zuordnung offen' },
];

let uid = 0;
function chips(legend, options, value, onChange) {
  const n = 'fc' + ++uid;
  return h('fieldset', { class: 'ctl' }, h('legend', { text: legend }),
    h('div', { class: 'chips' }, options.map(([v, label, sw]) => h('label', { class: 'chip' },
      h('input', { type: 'radio', name: n, value: v, checked: String(v) === String(value), onchange: () => onChange(v) }),
      h('span', {}, sw ? h('i', { style: { background: sw } }) : null, label)))));
}

function claimCard(c, s, statusKey) {
  return h('article', { class: 'claim' },
    h('div', { class: 'claim-head' }, badge(statusKey), h('span', { class: 'ctype', text: TYPE_DE[c.t] || c.t || '–' }),
      c.verbatim === false ? h('span', { class: 'ctype warn', title: 'Das Zitat steht nicht wortgleich in der Rede – bei der Prüfung korrigieren.', text: 'Zitat nicht wortgleich' }) : null),
    h('blockquote', { text: `„${c.q}“` }),
    h('p', { class: 'claim-norm' }, h('b', { text: 'Prüfbare Aussage: ' }), c.c),
    c.src ? h('p', { class: 'claim-src' }, 'Mögliche Prüfquelle (Vorschlag des Modells): ', h('i', { text: c.src })) : null,
    c.suggest && statusKey === 'none' ? suggestLine(c.suggest) : null,
    h('p', { class: 'claim-meta' }, h('i', { class: 'dot', style: { background: color(s.party) } }),
      `${s.speaker} (${short(s.party)}) · ${fmtDate(s.date)} · `, h('a', { href: pdfUrl(s), text: `Plenarprotokoll ${s.wp}/${s.session}` })));
}

function exampleCard(e) {
  return h('article', { class: 'claim example' },
    h('div', { class: 'claim-head' }, badge(e.status), h('span', { class: 'ctype', text: e.tier === 'A' ? 'Ebene A: Faktencheck einer Redaktion' : 'Ebene B: amtliche Statistik' }),
      h('span', { class: 'ctype fict', text: 'Fiktives Beispiel' })),
    h('blockquote', { text: `„${e.quote}“` }),
    h('p', { class: 'claim-norm' }, h('b', { text: 'Prüfbare Aussage: ' }), e.claim),
    h('p', { class: 'claim-find' }, h('b', { text: 'Ergebnis: ' }), e.finding),
    e.sources.length ? h('p', { class: 'claim-src' }, 'Quelle: ', e.sources.map(([t, u]) => h('a', { href: u, rel: 'noopener', text: t }))) : null,
    h('p', { class: 'claim-meta' }, h('i', { class: 'dot', style: { background: 'var(--pc-other)' } }), `Erika Beispiel (fiktive Abgeordnete) · Prüfung: ${e.review}`));
}

const SUG = { 'bestätigt': 'ok', ungenau: 'vague', widerlegt: 'wrong', 'nicht prüfbar': 'na' };
const TIER_DE = { amtlich: 'amtlich', wissenschaftlich: 'Wissenschaft', 'etablierte Medien': 'Medien', sonstige: 'sonstige' };
// Date rule (check v9): verdict = truth for the reference period with today's data;
// "damals belegbar" says whether sources up to the speech date already supported it.
const KNOWN_DE = { ja: 'ja – schon am Tag der Rede belegbar', nein: 'nein – erst durch spätere Daten belegbar', unklar: 'unklar' };
const knownLine = (a) => (a.known_at_speech && a.known_at_speech !== 'unklar' ? h('p', { class: 'claim-src', title: 'Das Urteil bewertet die Aussage für ihren Bezugszeitraum mit den heute besten Daten.' },
  h('b', { text: 'Damals belegbar: ' }), KNOWN_DE[a.known_at_speech] || a.known_at_speech,
  a.ref_period ? ` · Bezugszeitraum ${a.ref_period}` : '') : null);
const confText = (g) => (g.confidence == null ? '' : `Konfidenz ${g.confidence} %`);
function sourceList(g) {
  const src = Array.isArray(g.sources) ? g.sources : (g.source_url ? [{ title: g.source_title, url: g.source_url }] : []);
  if (!src.length) return null;
  return h('ul', { class: 'srcs' }, src.map((x) => h('li', {},
    x.tier ? h('span', { class: `tier tier-${(x.tier || '').split(' ')[0]}`, text: TIER_DE[x.tier] || x.tier }) : null, ' ',
    x.url ? h('a', { href: x.url, rel: 'noopener', text: x.title || x.url }) : (x.title || ''),
    x.published ? h('span', { class: 'ctype', text: ` · ${x.published}` }) : null)));
}
function suggestBox(g) {
  return h('div', { class: 'suggest' },
    h('p', {}, h('b', { text: 'KI-Vorschlag: ' }), badge(SUG[g.verdict] || 'na'), ' ', h('span', { class: 'conf', text: confText(g) }),
      h('span', { class: 'ctype', text: ` · ${g.model}, Websuche – kein Urteil` })),
    g.value ? h('p', {}, h('b', { text: 'Wert laut Quelle: ' }), g.value) : null,
    g.note ? h('p', { text: g.note }) : null,
    sourceList(g),
    g.confidence_reason ? h('p', { class: 'claim-src' }, h('b', { text: 'Selbsteinschätzung: ' }), g.confidence_reason) : null,
    h('p', { class: 'note', text: 'Vorschläge sind oft falsch: Quelle öffnen und selbst prüfen.' }));
}
const suggestLine = (g) => h('details', { class: 'sugline' },
  h('summary', {}, 'KI-Vorschlag: ', badge(SUG[g.verdict] || 'na'), ' ', h('span', { class: 'conf', text: confText(g) })),
  suggestBox(g));

/* ---------- alpha: newest AI-checked claims per party ---------- */
function alphaCard(a, compact) {
  const st = SUG[a.verdict] || 'na';
  const state = a.review ? a.review.state : 'unconfirmed';
  const human = a.human === true;
  const label = human
    ? h('span', { class: 'status human', title: 'Ein Mensch hat die Aussage, das Urteil und die Quellen geprüft.', text: 'Von Menschen geprüft' })
    : h('span', { class: 'status unconf', title: 'Dieses Urteil hat ein Sprachmodell vorgeschlagen. Kein Mensch hat es bestätigt.', text: 'Unbestätigt – KI-Vorschlag' });
  const ai = a.ai_suggestion;
  const aiWas = ai ? h('div', { class: 'ai-was' },
    h('p', {}, h('b', { text: 'KI-Vorschlag war: ' }), badge(SUG[ai.verdict] || 'na'), ' ', h('span', { class: 'conf', text: ai.audited == null ? '' : `geprüfte Konfidenz ${ai.audited} %` })),
    ai.note ? h('p', { class: 'claim-src', text: ai.note }) : null) : null;
  const humanSrc = a.review && a.review.source_url ? h('p', {}, h('b', { text: 'Quelle der Prüfung: ' }), h('a', { href: a.review.source_url, rel: 'noopener', text: a.review.source_url })) : null;
  const HUMAN_NOTE = { confirmed: 'Das KI-Urteil wurde von einem Menschen bestätigt.', corrected: 'Das Urteil wurde von einem Menschen korrigiert.', not_checkable: 'Ein Mensch hat die Aussage als nicht prüfbar eingestuft.' };
  return h('article', { class: 'claim alpha' + (compact ? ' compact' : '') + (human ? ' reviewed' : ' unreviewed') },
    h('div', { class: 'claim-head' }, badge(st), label,
      human ? null : h('span', { class: 'conf strong', title: 'Geprüfte Konfidenz: Selbsteinschätzung des Modells, begrenzt durch eine Regelbewertung der Quellen und die automatische Belegprüfung', text: `Konfidenz ${a.audited} %` }),
      human ? h('span', { class: 'ctype', text: HUMAN_NOTE[state] || '' }) : null),
    h('blockquote', { text: `„${a.q}“` }),
    h('p', { class: 'claim-norm' }, h('b', { text: 'Prüfbare Aussage: ' }), a.c),
    faithNote(a),
    state === 'corrected' ? [a.note ? h('p', { class: 'claim-find' }, h('b', { text: 'Einordnung: ' }), a.note) : null, humanSrc, aiWas]
      : state === 'not_checkable' ? [humanSrc, aiWas]
      : compact ? null : [
        a.value ? h('p', {}, h('b', { text: 'Laut Quelle: ' }), a.value) : null,
        a.note ? h('p', { class: 'claim-find' }, h('b', { text: 'Einordnung: ' }), a.note) : null,
        knownLine(a),
        sourceList(a),
        h('p', { class: 'claim-src' }, h('b', { text: 'Selbsteinschätzung: ' }), a.confidence_reason || '–'),
        h('p', { class: 'conf-row' }, `Modell ${a.confidence ?? '–'} % · Regelbewertung ${a.rubric ?? '–'} % · Beleg automatisch gefunden: ${a.evidence ? 'ja' : 'nein'}`),
      ],
    h('p', { class: 'claim-meta' }, h('i', { class: 'dot', style: { background: color(a.party) } }),
      `${a.speaker} (${short(a.party)}) · ${fmtDate(a.date)} · `, h('a', { href: pdfUrl(a), text: `Plenarprotokoll ${a.wp}/${a.session}` })));
}

// Faithfulness check: does the extracted claim say what the speaker asserted? Shown only when it
// failed — then the verdict refers to the extraction, not to the speaker.
function faithNote(a) {
  const f = a.faith;
  if (!f || (f.asserted && f.faithful === 'ja')) return null;
  const what = !f.asserted ? 'keine eigene Tatsachenbehauptung der Rede' : f.faithful === 'nein' ? 'gibt die Rede falsch wieder' : 'gibt die Rede nur ungenau wieder';
  return h('p', { class: 'claim-warn' }, h('b', { text: `Achtung, Extraktion ${what}: ` }), f.reason || '',
    f.corrected ? [' Korrekt wäre: ', h('i', { text: f.corrected })] : null, ' Das Urteil bezieht sich daher nicht auf die Aussage der Rede.');
}

const ITER_DE = {
  2: 'Quellen nach Ansehen, Konfidenz (Ausgangsversion)', 3: 'Quellen öffnen, wörtliche Belegzitate, Checkliste, strenges „widerlegt“',
  4: 'Ersatzseiten für amtliche Quellen, mind. drei Suchen, Checkliste zur Recherche', 5: 'wie v4, eine Behauptung je Aufruf',
  6: 'v4 + nur Quellen bis zum Redetermin', 7: 'v4 + spätere Quellen nur markiert', 8: 'Wiederholung von v5 (Rauschen messen)',
};
function iterationTable(A) {
  const its = A.iterations || [];
  if (!its.length) return null;
  const P = (x) => (x == null ? '–' : pct(x));
  return h('details', { class: 'tbl' }, h('summary', { text: 'Wie die Prüfung verbessert wurde (Prompt-Versionen)' }),
    h('p', { class: 'note', text: 'Jede Version hat dieselben 33 Zahlenbehauptungen aus den Pilotreden geprüft. „Beleg gefunden“ misst unabhängig vom Modell: Wir rufen die genannten Quellen selbst ab und suchen Wert bzw. Belegzitat im Text; gezählt werden nur Quellen bis zum Tag der Rede. Ziel war, dass die Konfidenz nur steigt, wenn die Belege besser werden.' }),
    table('Prüf-Prompt-Versionen im Vergleich',
      [{ label: 'Version' }, { label: 'Änderung' }, { label: 'Beleg gefunden', right: true }, { label: 'Zitate echt', right: true }, { label: 'amtliche Quellen', right: true }, { label: 'Quellen nach der Rede', right: true }, { label: 'Konfidenz Modell / geprüft', right: true }],
      its.map((x) => [`v${x.version}`, ITER_DE[x.version] || '', P(x.evidence_pre), P(x.quotes_found), P(x.amtlich), P(x.post_date), `${fmt(x.model_conf, 0)} / ${fmt(x.audited_conf, 0)} %`])),
    h('p', { class: 'note', text: 'Ergebnis: Ab v3 gibt es keine voreiligen „widerlegt“ mehr, und die Belegzitate sind fast immer echt. Die Unterschiede zwischen v3 und v8 liegen im Zufallsbereich – v5 und seine identische Wiederholung v8 unterscheiden sich um 18 Prozentpunkte. Die Konfidenz des Modells ist über alle Versionen nicht gestiegen (52–58 %). v9 setzt die Datumsregel um: Das Urteil bewertet die Aussage für ihren Bezugszeitraum mit den heute besten Daten (spätere Quellen zählen, bei v9 auch für „Beleg gefunden“), und ein Vermerk sagt, ob sie schon am Tag der Rede belegbar war. Ergebnis auf denselben 33 Behauptungen: gleiche Urteilsverteilung wie v8, Belege 70 %.' }));
}

const humanTotal = (A) => A.parties.reduce((n, p) => n + p.claims.filter((c) => c.human).length, 0);
const unconfirmedTotal = (A) => A.parties.reduce((n, p) => n + p.claims.filter((c) => c.shown && !c.human).length, 0);

function alphaSection(A) {
  const parties = sortParties(A.parties.map((p) => p.party)).map((p) => A.parties.find((x) => x.party === p));
  const SHOWN = 3;
  return h('section', {},
    h('h2', {}, 'Neueste geprüfte Aussagen je Fraktion', h('small', { class: 'h-count', text: ` (${fmt(unconfirmedTotal(A))} davon unbestätigt)` })),
    h('p', { class: 'sub', text: `Aus den jeweils drei neuesten Debattenreden jeder Fraktion. Ein Sprachmodell (${A.model}) hat jede Behauptung mit Websuche recherchiert. Gezeigt werden Aussagen, deren Beleg die automatische Prüfung im Quelltext wiedergefunden hat, deren geprüfte Konfidenz mindestens ${A.gate} % beträgt und bei denen ein zweiter Modelldurchlauf bestätigt hat, dass die geprüfte Aussage wirklich das wiedergibt, was in der Rede behauptet wurde (keine Fragen, keine fremden Zitate, keine hinzugedichteten Details) – dieselben Regeln für alle Fraktionen. Alle übrigen stehen darunter. Hat ein Mensch eine Aussage geprüft, steht „Von Menschen geprüft“ am Urteil und gilt sein Urteil; alle anderen tragen das Etikett „Unbestätigt – KI-Vorschlag“.` }),
    h('details', { class: 'box explainer' }, h('summary', {}, h('b', { text: 'Wie entsteht die Konfidenz?' })),
      h('ul', {},
        h('li', { text: 'Modell: die Selbsteinschätzung des Sprachmodells am Ende seiner Recherche.' }),
        h('li', { text: 'Regelbewertung: von uns aus Fakten berechnet, die das Modell angibt – Rang der besten Quelle (amtlich vor Wissenschaft vor Medien), ob es die Quelle vollständig gelesen hat, ob die Daten zum Zeitpunkt der Rede passen, ob Werte abgeleitet statt abgelesen wurden.' }),
        h('li', { text: 'Belegprüfung: Wir rufen jede Quelle selbst ab und suchen den genannten Wert und das wörtliche Belegzitat im Text. Fehlt der Beleg, ist die Konfidenz höchstens 50 %.' }),
        h('li', { text: 'Angezeigt wird die geprüfte Konfidenz: der kleinere Wert aus Modell und Regelbewertung, gedeckelt ohne Beleg. So steigt sie nur, wenn die Recherche wirklich besser belegt ist.' }))),
    iterationTable(A),
    parties.map((p) => {
      const shown = p.claims.filter((c) => c.shown), rest = p.claims.filter((c) => !c.shown);
      return h('div', { class: 'alpha-party' },
        h('h3', {}, h('i', { class: 'dot', style: { background: color(p.party) } }), short(p.party),
          h('small', { text: ` ${p.checked} geprüft · ${p.shown} gezeigt` + (p.unconfirmed ? ` (${p.unconfirmed} unbestätigt)` : '') })),
        shown.length ? h('div', { class: 'claims' }, shown.slice(0, SHOWN).map((c) => alphaCard(c, false))) : h('p', { class: 'note', text: 'Keine Aussage über der Schwelle.' }),
        (shown.length > SHOWN || rest.length) ? h('details', { class: 'more-claims' },
          h('summary', { text: `Weitere ${shown.length - Math.min(SHOWN, shown.length) + rest.length} Aussagen (davon ${rest.length} unter der Schwelle oder nicht prüfbar)` }),
          h('div', { class: 'claims' }, [...shown.slice(SHOWN), ...rest].map((c) => alphaCard(c, !c.shown)))) : null);
    }));
}

/* ---------- review queue prototype (stored only in this browser) ---------- */
const QKEY = 'btvocab-fc-review-v1';
const loadQ = () => { try { return JSON.parse(localStorage.getItem(QKEY) || '{}'); } catch { return {}; } };
const saveQ = (q) => { try { localStorage.setItem(QKEY, JSON.stringify(q)); } catch { /* private mode: keep in memory */ } };

function reviewQueue(items) {
  const state = loadQ();
  let i = Math.max(0, items.findIndex((it) => !state[it.key]));
  if (i < 0) i = 0;
  const box = h('div', { class: 'queue' });
  const csv = () => {
    const rows = [['speech_id', 'claim', 'verdict', 'source_url', 'source_value', 'note', 'reviewer', 'second_reviewer', 'at']];
    for (const it of items) { const r = state[it.key]; if (r) rows.push([it.s.id, it.c.c, r.verdict, r.url, r.value, r.note, r.reviewer, r.second ? 'ja' : 'nein', r.at]); }
    const text = rows.map((r) => r.map((x) => `"${String(x ?? '').replace(/"/g, '""')}"`).join(',')).join('\n');
    const a = h('a', { href: URL.createObjectURL(new Blob([text], { type: 'text/csv' })), download: 'pruefungen.csv' });
    document.body.append(a); a.click(); a.remove();
  };
  function draw() {
    const it = items[i], prev = state[it.key] || {};
    const done = items.filter((x) => state[x.key]).length;
    const verdicts = [['ok', 'Bestätigt'], ['vague', 'Ungenau'], ['wrong', 'Widerlegt'], ['na', 'Nicht prüfbar']];
    const form = h('form', { class: 'qform', onsubmit: (e) => {
      e.preventDefault();
      const f = new FormData(form);
      const verdict = f.get('verdict');
      if (!verdict) { msg.textContent = 'Bitte ein Urteil wählen.'; return; }
      if ((verdict === 'ok' || verdict === 'vague' || verdict === 'wrong') && !String(f.get('url')).trim()) { msg.textContent = 'Ein Urteil braucht eine zitierbare Quelle (Link).'; return; }
      state[it.key] = { verdict, url: f.get('url'), value: f.get('value'), note: f.get('note'), reviewer: f.get('reviewer'), second: verdict === 'wrong', at: new Date().toISOString() };
      saveQ(state);
      i = (i + 1) % items.length; draw();
    } },
      h('fieldset', { class: 'ctl' }, h('legend', { text: 'Urteil' }),
        h('div', { class: 'chips' }, verdicts.map(([v, l]) => h('label', { class: 'chip' },
          h('input', { type: 'radio', name: 'verdict', value: v, checked: prev.verdict === v }), h('span', {}, l))))),
      h('label', { class: 'field' }, h('span', { text: 'Quelle (Link zur Datenreihe oder zum Faktencheck)' }),
        h('input', { name: 'url', type: 'url', placeholder: 'https://www-genesis.destatis.de/…', value: prev.url || '' })),
      h('label', { class: 'field' }, h('span', { text: 'Wert laut Quelle (mit Stand/Bezugsjahr)' }),
        h('input', { name: 'value', type: 'text', placeholder: 'z. B. 43,5 % (Mikrozensus 2022)', value: prev.value || '' })),
      h('label', { class: 'field' }, h('span', { text: 'Begründung (erscheint öffentlich)' }),
        h('textarea', { name: 'note', rows: 3, placeholder: 'Kurz und sachlich: was stimmt, was nicht, welche Toleranz gilt.' }, prev.note || '')),
      h('label', { class: 'field short' }, h('span', { text: 'Kürzel Prüfer/in' }), h('input', { name: 'reviewer', type: 'text', value: prev.reviewer || '', maxlength: 8 })),
      h('p', { class: 'note', text: '„Widerlegt“ geht automatisch an eine zweite Person (Vier-Augen-Prinzip) und löst vor Veröffentlichung eine Nachricht an das Abgeordnetenbüro aus.' }),
      h('div', { class: 'qbtns' },
        h('button', { type: 'submit', class: 'btn primary', text: 'Speichern & weiter' }),
        h('button', { type: 'button', class: 'btn', text: 'Überspringen', onclick: () => { i = (i + 1) % items.length; draw(); } }),
        h('button', { type: 'button', class: 'btn', text: `CSV exportieren (${done})`, onclick: csv })));
    const msg = h('p', { class: 'qmsg', role: 'status' });
    put(box,
      h('div', { class: 'qbar' }, h('span', { text: `Behauptung ${i + 1} von ${items.length}` }), h('span', { text: `${done} geprüft` }),
        h('div', { class: 'qprog' }, h('i', { style: { width: `${(done / items.length) * 100}%` } }))),
      h('div', { class: 'qgrid' },
        h('div', {},
          h('h3', { text: 'Aussage' }), claimCard(it.c, it.s, state[it.key] ? state[it.key].verdict : 'review'),
          h('h3', { text: 'Automatischer Abgleich (Ebene B)' }),
          it.c.suggest ? suggestBox(it.c.suggest) : h('dl', { class: 'qauto' },
            h('dt', { text: 'Mögliche Datenreihe' }), h('dd', { text: it.c.src || 'keine Zuordnung – manuell suchen' }),
            h('dt', { text: 'KI-Vorschlag' }), h('dd', { text: '— für diese Aussage noch keiner' }))),
        h('div', {}, h('h3', { text: 'Prüfung' }), form, msg)));
  }
  draw();
  return box;
}

export async function pageFactcheck(v, load) {
  let P, A;
  try { P = await load('factcheck_pilot.json'); } catch { P = null; }
  try { A = await load('factcheck_alpha.json'); } catch { A = null; }
  const banner = A
    ? h('div', { class: 'preview-banner', role: 'note' }, h('b', { text: 'Alpha. ' }),
      `Die Urteile unten hat ein Sprachmodell mit Websuche vorgeschlagen und eine automatische Belegprüfung begrenzt. ${humanTotal(A) ? `${fmt(humanTotal(A))} Aussagen hat bereits ein Mensch geprüft („Von Menschen geprüft“); alle anderen sind` : 'Von Menschen bestätigt ist noch keines; alle sind'} als „Unbestätigt – KI-Vorschlag“ gekennzeichnet. Maßgeblich sind immer die verlinkten Quellen und das Plenarprotokoll.`)
    : h('div', { class: 'preview-banner', role: 'note' },
      h('b', { text: 'Vorschau mit Pilotdaten. ' }),
      'Noch sind nur wenige Reden ausgewertet und keine Aussage von Menschen geprüft: Alle Behauptungen aus echten Reden sind ungeprüft; Urteile erscheinen bisher nur in fiktiven Beispielen.');
  const aiNote = (model) => h('div', { class: 'ai-note', role: 'note' },
    h('b', { text: 'KI-Hinweis: ' }),
    `Welche Aussagen einer Rede als prüfbare Tatsachenbehauptungen gelten, entscheidet ein Sprachmodell (${model}) automatisch. Es übersieht Behauptungen, hält manche Wertungen für Tatsachen und kann Aussagen beim Zusammenfassen verkürzen – maßgeblich ist immer das wörtliche Zitat im Plenarprotokoll. Die Urteile „Bestätigt“, „Ungenau“ und „Widerlegt“ sind in dieser Alpha-Phase Vorschläge eines Sprachmodells mit Websuche und, soweit nicht ausdrücklich als „Von Menschen geprüft“ gekennzeichnet, noch nicht von Menschen bestätigt; Sprachmodelle irren sich, auch bei hoher Konfidenz.`);
  const intro = [banner,
    h('h1', { text: 'Faktencheck' }),
    h('p', { class: 'lede', text: 'Wie viele überprüfbare Tatsachenbehauptungen enthalten die Reden der Fraktionen – und welche davon halten einer Prüfung stand? Hier gibt es keine „Ehrlichkeits-Rangliste“: Gezeigt werden die Faktendichte und einzelne, von Menschen geprüfte Aussagen mit Quellen.' })];
  if (!P) { put(v, ...intro, h('p', { class: 'note', text: 'Noch keine Pilotdaten (btvocab claims pilot).' })); return null; }

  const M = P.measured, sp = P.speeches;
  const all = sp.flatMap((s) => s.claims.map((c, k) => ({ c, s, k })));
  const modern = sp.filter((s) => s.wp >= 20);
  const byParty = new Map();
  for (const s of modern) { const e = byParty.get(s.party) || { claims: 0, words: 0, n: 0 }; e.claims += s.claims.length; e.words += s.words; e.n += 1; byParty.set(s.party, e); }
  const parties = sortParties([...byParty.keys()]);
  const densBox = h('div', { class: 'chart' });
  const BLOC_DE = { Regierung: 'Regierung', Opposition: 'Opposition' };
  const blocs = (P.density_by_bloc || []).slice().sort((a, b) => (a.bloc === 'Regierung' ? -1 : 1));
  const blocParties = (b) => sortParties([...new Set(sp.filter((s) => s.bloc === b).map((s) => short(s.party)))].map((x) => x)).join(', ');
  const blocBox = h('div', { class: 'chart' });
  const typeCounts = {};
  for (const { c } of all) typeCounts[c.t] = (typeCounts[c.t] || 0) + 1;
  const typeBox = h('div', { class: 'chart' });

  // Overview of the AI check (Tier C test): verdict × confidence, also pooled by bloc.
  function sugSummary() {
    const withS = all.filter(({ c }) => c.suggest);
    if (!withS.length) return null;
    const order = ['bestätigt', 'ungenau', 'widerlegt', 'nicht prüfbar'];
    const row = (label, items) => {
      const n = items.length;
      return [label, fmt(n), ...order.map((v) => { const k = items.filter(({ c }) => c.suggest.verdict === v).length; return n ? `${k} (${pct(k / n)})` : '–'; }),
        n ? `${fmt(items.reduce((a, { c }) => a + (c.suggest.confidence || 0), 0) / n, 0)} %` : '–'];
    };
    const hi = withS.filter(({ c }) => (c.suggest.confidence || 0) >= 70);
    return h('section', {},
      h('h2', { text: 'KI-Prüfung der Pilotbehauptungen (Test)' }),
      h('p', { class: 'sub', text: `Ein Sprachmodell (${withS[0].c.suggest.model}) mit Websuche hat ${fmt(withS.length)} Behauptungen recherchiert: Quellen nach Ansehen (amtlich vor Wissenschaft vor Medien), Maßstab ist der Datenstand am Tag der Rede, am Ende eine selbstkritische Konfidenz in Prozent. Das sind Vorschläge für die menschliche Prüfung, keine Urteile.` }),
      table('KI-Vorschläge nach Urteil', [{ label: 'Gruppe' }, { label: 'Behauptungen', right: true }, ...order.map((v) => ({ label: v, right: true })), { label: 'mittlere Konfidenz', right: true }],
        [row('Alle', withS), row('davon Konfidenz ≥ 70 %', hi),
          row('Reden der Regierungsfraktionen', withS.filter(({ s }) => s.bloc === 'Regierung')), row('Reden der Opposition', withS.filter(({ s }) => s.bloc === 'Opposition'))]),
      h('p', { class: 'note', text: 'Nur 14 Reden: Die Aufteilung nach Regierung und Opposition zeigt das Format der fertigen Auswertung, ist aber nicht aussagekräftig. Für belastbare Anteile braucht es eine Zufallsstichprobe mit gleich vielen Behauptungen je Block und menschlich bestätigte Urteile.' }));
  }
  const SHOW = 12;
  const st = { party: 'all', more: false };
  const list = h('div');
  const drawList = () => {
    const sel = all.filter(({ s }) => st.party === 'all' || s.party === st.party);
    const shown = st.more ? sel : sel.slice(0, SHOW);
    put(list, h('div', { class: 'claims' }, shown.map(({ c, s }) => claimCard(c, s, 'none'))),
      sel.length > shown.length ? h('p', { class: 'after-chart' }, h('button', { type: 'button', class: 'btn', text: `Alle ${sel.length} Behauptungen anzeigen`, onclick: () => { st.more = true; drawList(); } })) : null);
  };
  // Claims with an AI suggestion first, most confident first (fast human confirmation), then the rest.
  const numeric = all.filter(({ c }) => c.t === 'statistik' || c.num);
  const queueItems = [...numeric.filter(({ c }) => c.suggest).sort((a, b) => (b.c.suggest.confidence || 0) - (a.c.suggest.confidence || 0)), ...numeric.filter(({ c }) => !c.suggest)].slice(0, 12).map(({ c, s, k }) => ({ c, s, key: `${s.id}#${k}` }));

  // One row per measured backend / setting (primary first). WP 18–21 and monthly columns.
  const runLabel = (r) => {
    if (r.model.startsWith('claude-cli/')) return `${r.model.slice(11)} über claude -p (Abo), ${r.reasoning.replace('batch', '')} Rede(n) je Aufruf`;
    return `${r.model}, ${r.reasoning === 'none' ? 'ohne Denkschritte' : `Denkschritte „${r.reasoning}“`}`;
  };
  const runRows = [P, ...(P.alternatives || [])].map((r) => {
    const wp = r.estimates[0], mo = r.estimates[r.estimates.length - 1], cli = r.model.startsWith('claude-cli/');
    return [runLabel(r), fmt(r.measured.claims_per_1000_words, 1), pct(r.measured.verbatim_share), usd(r.measured.cost_usd) + (cli ? '*' : ''),
      usd(wp.cost_usd) + (cli ? '*' : ''), dur(wp.hours), usd(mo.cost_usd) + (cli ? '*' : '')];
  });
  put(v, ...intro, aiNote(P.model),
    h('div', { class: 'tiles' },
      h('div', { class: 'tile' }, h('div', { class: 'lab', text: 'Pilotreden' }), h('div', { class: 'val', text: fmt(M.speeches) })),
      h('div', { class: 'tile' }, h('div', { class: 'lab', text: 'Prüfbare Behauptungen' }), h('div', { class: 'val', text: fmt(M.claims) })),
      h('div', { class: 'tile' }, h('div', { class: 'lab', text: 'je 1.000 Wörter' }), h('div', { class: 'val', text: fmt(M.claims_per_1000_words, 1) })),
      h('div', { class: 'tile' }, h('div', { class: 'lab', text: 'davon Zahlen/Statistik' }), h('div', { class: 'val', text: pct(M.statistical_share) })),
      h('div', { class: 'tile' }, h('div', { class: 'lab', text: 'Zitate wortgleich' }), h('div', { class: 'val', text: pct(M.verbatim_share) }))),

    h('h2', { text: 'Faktendichte nach Fraktion' }),
    h('p', { class: 'sub', text: 'Prüfbare Tatsachenbehauptungen je 1.000 Wörter (Zahlen, Ereignisse, Rechtslage, Zitate – keine Meinungen, Forderungen oder Prognosen). Die Faktendichte sagt nichts darüber, ob die Behauptungen stimmen; sie ist auch ohne Prüfung veröffentlichbar.' }),
    densBox,
    h('p', { class: 'note', text: `Pilot: nur ${fmt(modern.length)} Reden aus der 20. und 21. Wahlperiode (zwei je Fraktion) – Unterschiede sind hier Zufall. Die fertige Seite zeigt alle Reden je Wahlperiode mit 95-%-Konfidenzintervallen, wie bei den anderen Kennzahlen.` }),
    h('h2', { text: 'Regierung gegen Opposition (gepoolt)' }),
    h('p', { class: 'sub', text: 'Alle Reden der Regierungsfraktionen zusammen gegen alle Reden der Opposition – jeweils nach der Koalition am Tag der Rede. Gepoolt heißt: Behauptungen und Wörter werden über den ganzen Block summiert, große Fraktionen zählen also entsprechend ihrem Redeanteil. Fraktionslose sind nicht enthalten.' }),
    blocBox,
    h('p', { class: 'note', text: `Pilot: ${blocs.map((b) => `${BLOC_DE[b.bloc]} ${fmt(b.speeches)} Reden (${blocParties(b.bloc)})`).join(' · ')}. Die fertige Seite zeigt den Vergleich je Wahlperiode mit 95-%-Konfidenzintervall (Bootstrap über Redende) und weist Reden von Regierungsmitgliedern getrennt aus – Ministerinnen und Minister tragen Zahlen anders vor als Abgeordnete.` }),
    h('h3', { text: 'Art der Behauptungen (alle Pilotreden)' }),
    typeBox,

    A ? alphaSection(A) : [
    h('h2', { text: 'So sehen geprüfte Aussagen aus' }),
    h('p', { class: 'sub', text: 'Fiktive Beispiele mit echten, nachprüfbaren Zahlen. Ein Urteil gibt es nur mit zitierbarer Quelle und nach Prüfung durch zwei Menschen.' }),
    h('div', { class: 'claims' }, EXAMPLES.map(exampleCard)),
    ],
    h('details', { class: 'box explainer' }, h('summary', {}, h('b', { text: 'Was bedeuten die Urteile?' })),
      h('dl', {},
        h('dt', {}, badge('ok')), h('dd', { text: 'Die Aussage stimmt im Rahmen der festgelegten Toleranz (Rundung, Stand der Daten zum Zeitpunkt der Rede).' }),
        h('dt', {}, badge('vague')), h('dd', { text: 'Im Kern richtig, aber mit falschem Bezugsjahr, veraltetem Stand, falscher Bezugsgröße oder deutlich gerundet.' }),
        h('dt', {}, badge('wrong')), h('dd', { text: 'Die Quelle zeigt eindeutig etwas anderes. Vor Veröffentlichung: zweite Prüfung und Gelegenheit zur Stellungnahme.' }),
        h('dt', {}, badge('review')), h('dd', { text: 'Eine Prüfung läuft (z. B. Zuordnung zu einem veröffentlichten Faktencheck). Noch kein Urteil.' }),
        h('dt', {}, badge('none')), h('dd', { text: 'Automatisch als prüfbar erkannt, aber von niemandem geprüft – der Normalfall. Kein Hinweis darauf, dass etwas falsch ist.' }))),

    sugSummary(),
    h('h2', { text: 'Behauptungen aus den Pilotreden' }),
    h('p', { class: 'sub', text: `Von einem Sprachmodell (${P.model}) aus ${fmt(M.speeches)} echten Reden herausgezogen. Alle ungeprüft – das Modell entscheidet nur, was prüfbar ist, nicht was stimmt.` }),
    h('div', { class: 'controls' }, chips('Fraktion', [['all', 'Alle'], ...sortParties([...new Set(sp.map((s) => s.party))]).map((p) => [p, short(p), color(p)])], st.party, (x) => { st.party = x; st.more = false; drawList(); })),
    list,

    h('h2', { text: 'Prüfwarteschlange (Prototyp)' }),
    h('p', { class: 'sub', text: 'So bearbeitet die Redaktion Zahlenbehauptungen. In dieser Vorschau wird nichts veröffentlicht oder übertragen: Eingaben bleiben nur in diesem Browser und lassen sich als CSV exportieren.' }),
    queueItems.some((x) => x.c.suggest) ? h('p', { class: 'note', text: 'KI-Vorschläge: Das Modell hält sich an den Datenstand am Tag der Rede und schätzt seine Recherche ehrlich ein, etwa „PDF nicht lesbar“ oder „nur Suchausschnitt“. Die drei Vorschläge „widerlegt“ in diesem Test sind bei näherem Hinsehen zweifelhaft: einmal ein abgeleiteter statt abgelesener Indexwert, einmal eine Definitionsfrage, einmal ein einzelner Lokalzeitungsbeleg. Deshalb gilt: nur Recherchehilfe, Urteil immer durch Menschen.' }) : null,
    reviewQueue(queueItems),

    h('h2', { text: 'Aufwand und Kosten (gemessen)' }),
    h('p', { class: 'sub', text: `Jede Variante hat dieselben ${fmt(M.speeches)} Pilotreden (${fmt(M.words)} Wörter) bearbeitet; Tokens und Kosten sind gemessen und auf alle Reden hochgerechnet. Laufzeit bei ${fmt(P.concurrency)} parallelen Anfragen.` }),
    table('Behauptungen herausziehen – gemessen an denselben Pilotreden, hochgerechnet',
      [{ label: 'Modell / Einstellung' }, { label: 'je 1.000 Wörter', right: true }, { label: 'Zitate wortgleich', right: true }, { label: 'Pilot', right: true }, { label: 'WP 18–21', right: true }, { label: 'Laufzeit WP 18–21', right: true }, { label: 'pro Monat', right: true }],
      runRows),
    h('p', { class: 'note', text: '* claude -p läuft über das Claude-Abo: keine Kosten pro Aufruf, angegeben ist der Gegenwert zu API-Listenpreisen. Grenze sind die Nutzungslimits des Abos. Unterschiedliche Werte „je 1.000 Wörter“ zeigen vor allem, wie fein ein Modell Behauptungen zerlegt.' }),
    h('p', { class: 'note', text: 'Die eigentlichen Kosten des Faktenchecks sind die Prüfstunden: bei rund 2 Minuten je Zahlenbehauptung sind nur Stichproben und ausgewählte Aussagen realistisch. Details: docs/factcheck-plan.md im Quellcode.' }),

    h('section', { class: 'box' },
      h('h2', { text: 'Grenzen und Persönlichkeitsrechte' }),
      h('ul', {},
        h('li', { text: 'Keine Partei- oder Personenrangliste nach „Ehrlichkeit“. Geprüft wird immer nur ein kleiner, nicht zufälliger Teil der Aussagen; ein Vergleich der Anteile „widerlegt“ wäre irreführend.' }),
        h('li', { text: 'Die Auswahl prüfbarer Aussagen trifft ein Sprachmodell. Es übersieht Behauptungen und hält manche Wertungen für Tatsachen; die Faktendichte ist ein Näherungswert mit gemessener Fehlerquote.' }),
        h('li', { text: 'Professionelle Faktenchecks (Ebene A) wählen selbst aus, was sie prüfen – ihre Häufigkeit spiegelt auch die Schwerpunkte der Redaktionen.' }),
        h('li', { text: 'Urteile über namentlich genannte Abgeordnete erscheinen nur mit zitierbarer Quelle, nach Prüfung durch zwei Menschen und mit Gelegenheit zur Stellungnahme. Korrekturwünsche werden innerhalb einer Woche bearbeitet und dokumentiert.' }),
        h('li', { text: 'Maßstab ist der Datenstand zum Zeitpunkt der Rede. Spätere Revisionen amtlicher Zahlen machen eine damals korrekte Aussage nicht falsch.' }),
        h('li', { text: 'Ein Sprachmodell vergibt keine Urteile. Es schlägt nur vor, welche Aussagen prüfbar sind und welche Datenreihe passt.' }))));

  drawList();
  const draw = () => {
    bars(densBox, {
      items: parties.map((p) => { const e = byParty.get(p); const d = e.claims / e.words * 1000; return {
        label: short(p), v: d, c: color(p), aria: `${short(p)}: ${fmt(d, 1)} Behauptungen je 1.000 Wörter (${e.n} Reden)`,
        tip: () => [tipHead(p), tipRow(color(p), fmt(d, 1), 'Behauptungen je 1.000 Wörter'), tipNote(`${e.claims} Behauptungen in ${e.n} Reden (${fmt(e.words)} Wörter)`)] }; }),
      max: Math.max(...parties.map((p) => byParty.get(p).claims / byParty.get(p).words * 1000)), c: 'var(--accent)', dec: 1,
      aria: 'Prüfbare Behauptungen je 1.000 Wörter nach Fraktion (Pilot)',
    });
    if (blocs.length) bars(blocBox, {
      items: blocs.map((b) => ({ label: BLOC_DE[b.bloc], v: b.per_1000, c: b.bloc === 'Regierung' ? 'var(--ink)' : 'var(--ink-2)',
        aria: `${BLOC_DE[b.bloc]}: ${fmt(b.per_1000, 1)} Behauptungen je 1.000 Wörter (${b.speeches} Reden)`,
        tip: () => [tipHead(BLOC_DE[b.bloc]), tipNote(`${fmt(b.per_1000, 1)} Behauptungen je 1.000 Wörter`), tipNote(`${b.claims} Behauptungen in ${b.speeches} Reden (${fmt(b.words)} Wörter)`)] })),
      max: Math.max(...blocs.map((b) => b.per_1000)), c: 'var(--accent)', dec: 1, aria: 'Faktendichte Regierung gegen Opposition (gepoolt, Pilot)',
    });
    const types = Object.entries(typeCounts).sort((a, b) => b[1] - a[1]);
    bars(typeBox, {
      items: types.map(([t, n]) => ({ label: TYPE_DE[t] || t, v: n / all.length * 100, aria: `${TYPE_DE[t] || t}: ${n} Behauptungen`,
        tip: () => [tipHead(TYPE_DE[t] || t), tipNote(`${n} von ${all.length} Behauptungen`)] })),
      max: Math.max(...types.map(([, n]) => n / all.length * 100)), c: 'var(--accent)', dec: 0, aria: 'Art der Behauptungen in Prozent',
    });
  };
  draw();
  return { redraw: draw };
}
