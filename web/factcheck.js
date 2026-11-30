// Fact-check page (#/faktencheck). Everything comes from data/factcheck.json (`btvocab night page`),
// which is built from the night pipeline's tables after every night run: extractions, faithfulness
// checks, AI checks with audit, human reviews (admin page), run costs. No pilot or example data.
import { h, put, fmt, pct, fmtDate, fmtStamp, short, color, sortParties, tipHead, tipRow, tipNote, table } from './lib.js';
import { bars, dotPlot } from './charts.js';

const TYPE_DE = { statistik: 'Statistik', historisch: 'Historisch', rechtlich: 'Recht', zitat: 'Zitat', ereignis: 'Ereignis', vergleich: 'Vergleich' };
const STATUS = {
  ok: ['Bestätigt', 'st-ok'], vague: ['Ungenau', 'st-vague'], wrong: ['Widerlegt', 'st-wrong'],
  na: ['Nicht prüfbar', 'st-none'],
};
const badge = (k) => h('span', { class: `status ${STATUS[k][1]}`, text: STATUS[k][0] });
const pdfUrl = (s) => `https://dserver.bundestag.de/btp/${String(s.wp).padStart(2, '0')}/${String(s.wp).padStart(2, '0')}${String(s.session).padStart(3, '0')}.pdf`;
const usd = (x) => (x == null ? '–' : x < 0.01 ? '< 0,01 $' : x < 100 ? `${fmt(x, 2)} $` : `${fmt(x, 0)} $`);
const dur = (hrs) => (hrs < 1 ? `${fmt(hrs * 60, 0)} min` : hrs < 48 ? `${fmt(hrs, 1)} h` : `${fmt(hrs / 24, 1)} Tage`);

let uid = 0;
function chips(legend, options, value, onChange) {
  const n = 'fc' + ++uid;
  return h('fieldset', { class: 'ctl' }, h('legend', { text: legend }),
    h('div', { class: 'chips' }, options.map(([v, label, sw]) => h('label', { class: 'chip' },
      h('input', { type: 'radio', name: n, value: v, checked: String(v) === String(value), onchange: () => onChange(v) }),
      h('span', {}, sw ? h('i', { style: { background: sw } }) : null, label)))));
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
      h('span', { class: 'ctype', title: a.sample ? 'Zufällig gezogen aus allen Aussagen dieser Fraktion in dieser Wahlperiode' : 'Aus einer der neuesten Reden der Fraktion', text: a.sample ? 'Stichprobe' : 'neue Rede' }),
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
  9: 'Datumsregel: Bezugszeitraum mit heutigen Daten, Vermerk „damals belegbar“',
};
// Conclusion of the iteration log, computed from the table (no hand-typed numbers).
function iterNote(its) {
  const by = Object.fromEntries(its.map((x) => [x.version, x]));
  const confs = its.map((x) => x.model_conf).filter((x) => x != null);
  const parts = [];
  if (by[5] && by[8] && by[5].evidence_pre != null && by[8].evidence_pre != null)
    parts.push(`v8 ist eine identische Wiederholung von v5; beide unterscheiden sich bei „Beleg gefunden“ um ${fmt(Math.abs(by[5].evidence_pre - by[8].evidence_pre) * 100, 0)} Prozentpunkte – so groß ist das Zufallsrauschen bei dieser Menge.`);
  if (confs.length > 1) parts.push(`Die mittlere Konfidenz des Modells lag über alle Versionen zwischen ${fmt(Math.min(...confs), 0)} und ${fmt(Math.max(...confs), 0)} %.`);
  if (by[9]) parts.push(`v9 (in Betrieb) setzt die Datumsregel um: Das Urteil bewertet die Aussage für ihren Bezugszeitraum mit den heute besten Daten, spätere Quellen zählen auch für „Beleg gefunden“ (${by[9].evidence_pre == null ? '–' : pct(by[9].evidence_pre)}); ein Vermerk sagt, ob sie schon am Tag der Rede belegbar war.`);
  return parts.length ? h('p', { class: 'note', text: parts.join(' ') }) : null;
}
function iterationTable(A) {
  const its = A.iterations || [];
  if (!its.length) return null;
  const P = (x) => (x == null ? '–' : pct(x));
  return h('div', {},
    h('p', { class: 'note', text: `Jede Version hat dieselben ${fmt(Math.max(...its.map((x) => x.n)))} Zahlenbehauptungen einer festen Entwicklungsmenge (Pilotreden) geprüft – nicht die Aussagen oben. „Beleg gefunden“ misst unabhängig vom Modell: Wir rufen die genannten Quellen selbst ab und suchen Wert bzw. Belegzitat im Text; bis v8 zählen nur Quellen bis zum Tag der Rede. Ziel war, dass die Konfidenz nur steigt, wenn die Belege besser werden.` }),
    table('Prüf-Prompt-Versionen im Vergleich',
      [{ label: 'Version' }, { label: 'Änderung' }, { label: 'Beleg gefunden', right: true }, { label: 'Zitate echt', right: true }, { label: 'amtliche Quellen', right: true }, { label: 'Quellen nach der Rede', right: true }, { label: 'Konfidenz Modell / geprüft', right: true }],
      its.map((x) => [`v${x.version}`, ITER_DE[x.version] || '', P(x.evidence_pre), P(x.quotes_found), P(x.amtlich), P(x.post_date), `${fmt(x.model_conf, 0)} / ${fmt(x.audited_conf, 0)} %`])),
    iterNote(its));
}


// "claude-cli/haiku (batch5)" -> "Claude Haiku"
const modelName = (m) => (m || '').replace(/^claude-cli\//, '').replace(/\s*\(.*\)$/, '').replace(/^(\w)(\w*)$/, (_, a, b) => `Claude ${a.toUpperCase()}${b}`);
const usdJob = (x) => (x == null ? '–' : x < 0.01 ? `${fmt(x, 4)} $` : usd(x));
const MIN_WP_SPEECHES = 100;
const STAGE_DE = { extract: 'Aussagen herausziehen', faith: 'Treue-Prüfung', check: 'Faktenprüfung' };
const VERDICTS = ['bestätigt', 'ungenau', 'widerlegt', 'nicht prüfbar'];

/* ---------- checked claims per party ---------- */
function claimsSection(A) {
  const parties = sortParties(A.parties.map((p) => p.party)).map((p) => A.parties.find((x) => x.party === p));
  const SHOWN = 3;
  const P = A.progress;
  return h('section', {},
    h('h2', {}, 'Geprüfte Aussagen je Fraktion', h('small', { class: 'h-count', text: ` (${fmt(P.checked)} geprüft, ${fmt(A.unconfirmed)} davon gezeigt und unbestätigt)` })),
    h('p', { class: 'sub', text: `Zwei Quellen: die neuesten Reden jeder Fraktion (bis zu drei je Fraktion und Woche, alle prüfbaren Aussagen) und eine Zufallsstichprobe aus allen ausgewerteten Reden (je Fraktion und Wahlperiode bis zu ${fmt(P.per_stratum)} Aussagen). Ein Sprachmodell (${modelName(A.model)}) hat jede Aussage mit Websuche recherchiert. Gezeigt werden Aussagen, deren Beleg die automatische Prüfung im Quelltext wiedergefunden hat, deren geprüfte Konfidenz mindestens ${A.gate} % beträgt und bei denen ein zweiter Modelldurchlauf bestätigt hat, dass die geprüfte Aussage wirklich das wiedergibt, was in der Rede behauptet wurde – dieselben Regeln für alle Fraktionen. Alle übrigen stehen aufgeklappt darunter. Hat ein Mensch eine Aussage geprüft, steht „Von Menschen geprüft“ am Urteil und gilt sein Urteil.` }),
    h('details', { class: 'box explainer' }, h('summary', {}, h('b', { text: 'Wie entsteht die Konfidenz?' })),
      h('ul', {},
        h('li', { text: 'Modell: die Selbsteinschätzung des Sprachmodells am Ende seiner Recherche.' }),
        h('li', { text: 'Regelbewertung: von uns aus Fakten berechnet, die das Modell angibt – Rang der besten Quelle (amtlich vor Wissenschaft vor Medien), ob es die Quelle vollständig gelesen hat, ob die Daten zum Bezugszeitraum passen, ob Werte abgeleitet statt abgelesen wurden.' }),
        h('li', { text: 'Belegprüfung: Wir rufen jede Quelle selbst ab und suchen den genannten Wert und das wörtliche Belegzitat im Text. Fehlt der Beleg, ist die Konfidenz höchstens 50 %.' }),
        h('li', { text: 'Angezeigt wird die geprüfte Konfidenz: der kleinere Wert aus Modell und Regelbewertung, gedeckelt ohne Beleg. So steigt sie nur, wenn die Recherche wirklich besser belegt ist.' }))),
    parties.length ? parties.map((p) => {
      const shown = p.claims.filter((c) => c.shown), rest = p.claims.filter((c) => !c.shown);
      return h('div', { class: 'alpha-party' },
        h('h3', {}, h('i', { class: 'dot', style: { background: color(p.party) } }), short(p.party),
          h('small', { text: ` ${fmt(p.checked)} geprüft · ${fmt(p.shown)} gezeigt` + (p.unconfirmed ? ` (${fmt(p.unconfirmed)} unbestätigt)` : '') })),
        shown.length ? h('div', { class: 'claims' }, shown.slice(0, SHOWN).map((c) => alphaCard(c, false))) : h('p', { class: 'note', text: 'Keine Aussage über der Schwelle.' }),
        (shown.length > SHOWN || rest.length) ? h('details', { class: 'more-claims' },
          h('summary', { text: `Weitere ${fmt(shown.length - Math.min(SHOWN, shown.length) + rest.length)} Aussagen (davon ${fmt(rest.length)} unter der Schwelle oder nicht prüfbar)` }),
          h('div', { class: 'claims' }, [...shown.slice(SHOWN), ...rest].map((c) => alphaCard(c, !c.shown)))) : null,
        p.omitted ? h('p', { class: 'note', text: `${fmt(p.omitted)} ältere geprüfte Aussagen sind hier nicht aufgeführt (sie zählen in den Tabellen mit).` }) : null);
    }) : h('p', { class: 'note', text: 'Noch keine Aussage geprüft.' }));
}

/* ---------- verdict distribution ---------- */
function verdictSection(A) {
  const rows = A.verdicts || [];
  if (!rows.length) return null;
  const P = A.progress;
  const GROUP = { sample: 'Stichprobe', new: 'Neueste Reden' };
  const line = (r) => [`${GROUP[r.group]}, ${r.wp}. WP, ${r.bloc}`, fmt(r.n),
    ...VERDICTS.map((v) => { const k = (r.counts || {})[v] || 0; return `${fmt(k)} (${pct(k / r.n)})`; }),
    `${fmt(r.mean_audited, 0)} %`];
  const order = (a, b) => (a.group === b.group ? 0 : a.group === 'sample' ? -1 : 1) || b.wp - a.wp || (a.bloc === 'Regierung' ? -1 : 1);
  return h('section', {},
    h('h2', { text: 'KI-Urteile nach Regierung und Opposition' }),
    h('p', { class: 'sub', text: 'Verteilung der KI-Urteile aller geprüften Aussagen, getrennt nach Herkunft (Zufallsstichprobe oder neueste Reden), Wahlperiode und Block am Tag der Rede. Das sind Vorschläge eines Sprachmodells, keine Urteile – und kein Maß für die Ehrlichkeit einer Fraktion.' }),
    table('KI-Urteile je Gruppe', [{ label: 'Gruppe' }, { label: 'Aussagen', right: true }, ...VERDICTS.map((v) => ({ label: v, right: true })), { label: 'mittlere geprüfte Konfidenz', right: true }],
      rows.slice().sort(order).map(line)),
    h('p', { class: 'note', text: `Stichprobe: ${fmt(P.sample_checked)} von ${fmt(P.sample_target)} geplanten Aussagen geprüft (${fmt(P.per_stratum)} je Fraktion und Wahlperiode, ${fmt(P.strata)} Gruppen). Solange einzelne Gruppen nur wenige Aussagen haben, sind Unterschiede Zufall. Nur die Stichprobe ist für Vergleiche gedacht; die neuesten Reden sind nicht zufällig ausgewählt.` }));
}

/* ---------- progress and cost ---------- */
function progressSection(A) {
  const P = A.progress, C = A.costs;
  const st = Object.fromEntries((C.stages || []).map((x) => [x.stage, x]));
  const steps = [
    ['Aussagen herausziehen', `${fmt(P.extracted)} von ${fmt(P.eligible)} Reden (${pct(P.extracted / P.eligible, 1)}) · ${fmt(P.claims)} prüfbare Aussagen`, `${modelName(A.extract_model)} markiert in jeder Rede die Sätze mit überprüfbaren Tatsachenbehauptungen und formuliert sie als eigenständige Aussage.`],
    ['Treue-Prüfung', `${fmt(P.faith_claims)} Aussagen geprüft · ${fmt(P.faith_ok)} treu wiedergegeben`, `Ein zweiter Durchlauf (${modelName(A.faith_model)}) prüft, ob die Aussage wirklich vom Redner behauptet wurde (keine Frage, kein fremdes Zitat) und ohne hinzugedichtete Details wiedergegeben ist. Nur solche Aussagen werden geprüft.`],
    ['Faktenprüfung', `${fmt(P.checked)} Aussagen · davon ${fmt(P.sample_checked)} aus der Stichprobe`, `${modelName(A.model)} recherchiert mit Websuche und gibt Urteil, Quellen und Belegzitate an; wir rufen die Quellen selbst ab und begrenzen die Konfidenz, wenn der Beleg fehlt.`],
    ['Menschliche Prüfung', `${fmt(P.human)} ${P.human === 1 ? 'Aussage' : 'Aussagen'}`, 'In einer internen Ansicht: bestätigen, korrigieren (mit Quelle), als nicht prüfbar oder als falsch herausgezogen markieren. Das Ergebnis erscheint an der Aussage als „Von Menschen geprüft“.'],
  ];
  const stageRow = (k) => {
    const x = st[k];
    if (!x) return null;
    return [STAGE_DE[k], fmt(x.done) + (x.reused ? ` (${fmt(x.reused)} wiederverwendet)` : ''), x.median_seconds == null ? '–' : `${fmt(x.median_seconds, 0)} s`,
      usdJob(x.median_cost), usd(x.cost), fmt(x.pending), !x.pending || x.remaining_cost == null ? '–' : `≈ ${usd(x.remaining_cost)}`];
  };
  const STOP = { budget: 'Budget erreicht', window_end: 'Fensterende', done: 'nichts mehr offen', shutdown: 'gestoppt', limit: 'Abo-Limit', weekly_cap: 'Wochenbudget', user_active: 'pausiert', error: 'Fehler' };
  return h('section', {},
    h('h2', { text: 'Wie geprüft wird – und wie weit es ist' }),
    h('p', { class: 'sub', text: `Die Auswertung läuft nachts automatisch über die Reden der ${P.wps[0]}. bis ${P.wps[P.wps.length - 1]}. Wahlperiode: neue Reden zuerst, dann die Stichprobe, dann rückwärts der Rest. Diese Seite wird nach jedem Lauf neu erzeugt.` }),
    h('ol', { class: 'steps' }, steps.map(([t, n, d]) => h('li', {}, h('b', { text: t }), h('span', { class: 'num', text: ` · ${n}` }), h('br'), h('span', { class: 'note', text: d })))),
    h('h3', { text: 'Aufwand und Kosten (gemessen)' }),
    table('Arbeitsschritte der Nachtläufe',
      [{ label: 'Schritt' }, { label: 'erledigt', right: true }, { label: 'Dauer (Median)', right: true }, { label: 'Kosten je Job (Median)*', right: true }, { label: 'Summe*', right: true }, { label: 'offen', right: true }, { label: 'Rest geschätzt*', right: true }],
      ['extract', 'faith', 'check'].map(stageRow).filter(Boolean)),
    st.check && st.check.median_cost != null && P.sample_target > P.sample_checked ? h('p', { class: 'note', text: `Noch nicht als Job angelegt: ${fmt(P.sample_target - P.sample_checked)} Faktenprüfungen der Stichprobe (sie entstehen nach der Treue-Prüfung), ≈ ${usd((P.sample_target - P.sample_checked) * st.check.median_cost)}* bei den bisherigen Median-Kosten.` }) : null,
    h('p', { class: 'note', text: `${fmt(C.runs)} Läufe seit ${C.since ? fmtDate(C.since.slice(0, 10)) : '–'}, zusammen ${dur(C.hours)} Laufzeit und ${usd(C.total_cost)}*. Ein Job ist eine Rede (Herausziehen, Treue-Prüfung) bzw. eine Aussage (Faktenprüfung); ${fmt(C.batch)} Reden teilen sich einen Aufruf. Budget je Nacht ${usd(C.night_budget)}*, je Woche ${usd(C.weekly_cap)}*.` }),
    C.last_runs && C.last_runs.length ? table('Letzte Läufe',
      [{ label: 'Beginn' }, { label: 'Dauer', right: true }, { label: 'Reden', right: true }, { label: 'Treue', right: true }, { label: 'Prüfungen', right: true }, { label: 'Kosten*', right: true }, { label: 'Ende' }],
      C.last_runs.map((r) => [fmtStamp(r.started_at) + (r.manual ? ' (manuell)' : ''), dur((new Date(r.ended_at) - new Date(r.started_at)) / 3600e3),
        fmt(r.extract), fmt(r.faith), fmt(r.check), usd(r.cost), STOP[r.stop_reason] || r.stop_reason || '–'])) : null,
    h('p', { class: 'note', text: '* Die Modelle laufen über ein Claude-Abo (claude -p): keine Kosten pro Aufruf; angegeben ist der Gegenwert zu API-Listenpreisen. Grenze sind die Nutzungslimits des Abos. „Rest geschätzt“ = offene Jobs × Median-Kosten.' }));
}

/* ---------- density ---------- */
function densitySection(A, st) {
  const D = A.density || [];
  const nWp = (w) => D.filter((d) => d.wp === w).reduce((n, d) => n + d.speeches, 0);
  const allWps = [...new Set(D.map((d) => d.wp))].sort((a, b) => b - a);
  const wps = allWps.filter((w) => nWp(w) >= MIN_WP_SPEECHES), few = allWps.filter((w) => nWp(w) < MIN_WP_SPEECHES);
  const fewNote = few.length ? h('p', { class: 'note', text: `Noch zu wenige ausgewertete Reden für eine Darstellung: ${few.map((w) => `${w}. WP ${fmt(nWp(w))}`).join(', ')} (ab ${MIN_WP_SPEECHES} Reden).` }) : null;
  if (!wps.length) return { node: [h('h2', { text: 'Faktendichte nach Fraktion' }), fewNote || h('p', { class: 'note', text: 'Noch keine Rede ausgewertet.' })], draw: () => {} };
  if (!wps.includes(st.wp)) st.wp = wps[0];
  const partyBox = h('div', { class: 'chart' }), blocBox = h('div', { class: 'chart' });
  const noteP = h('p', { class: 'note' }), noteB = h('p', { class: 'note' });
  const tipFor = (label, d, c) => () => [tipHead(label), tipRow(c, fmt(d.est, 1), 'Aussagen je 1.000 Wörter'),
    tipNote(`95-%-Intervall ${fmt(d.lo, 1)}–${fmt(d.hi, 1)}`), tipNote(`${fmt(d.claims)} Aussagen in ${fmt(d.speeches)} Reden (${fmt(d.words)} Wörter)`),
    d.eligible ? tipNote(`${pct(d.speeches / d.eligible)} der ${fmt(d.eligible)} Reden dieser Wahlperiode ausgewertet`) : null,
    tipNote(`Reden vom ${fmtDate(d.from)} bis ${fmtDate(d.to)}`), d.small ? tipNote('Weniger als 30 Reden: unsicher') : null].filter(Boolean);
  const draw = () => {
    const ps = D.filter((d) => d.wp === st.wp), bs = (A.blocs || []).filter((b) => b.wp === st.wp);
    const all = [...ps, ...bs];
    const dom = [Math.min(...all.map((d) => d.lo)), Math.max(...all.map((d) => d.hi))];
    const sorted = sortParties(ps.map((d) => d.party)).map((p) => ps.find((d) => d.party === p));
    dotPlot(partyBox, { rows: sorted.map((d) => ({ party: d.party, label: short(d.party), est: d.est, lo: d.lo, hi: d.hi, small: d.small,
      aria: `${short(d.party)}: ${fmt(d.est, 1)} Aussagen je 1.000 Wörter (${fmt(d.speeches)} Reden)`, tip: tipFor(d.party, d, color(d.party)) })),
    domain: dom, dec: 1, aria: `Prüfbare Aussagen je 1.000 Wörter nach Fraktion, ${st.wp}. Wahlperiode` });
    const done = ps.reduce((n, d) => n + d.speeches, 0), elig = ps.reduce((n, d) => n + d.eligible, 0);
    const from = ps.map((d) => d.from).sort()[0], to = ps.map((d) => d.to).sort().pop();
    put(noteP, `${st.wp}. Wahlperiode: ${fmt(done)} von ${fmt(elig)} Reden ausgewertet (${pct(done / elig, 1)}), gehalten vom ${fmtDate(from)} bis ${fmtDate(to)}. ` +
      (done < elig ? 'Die Auswertung läuft von den neuesten Reden rückwärts; bis die Wahlperiode vollständig ist, gelten die Werte nur für diesen Zeitraum. ' : '') +
      'Linie = 95-%-Konfidenzintervall über Reden; hohle Punkte: weniger als 30 Reden.');
    if (bs.length) {
      dotPlot(blocBox, { rows: bs.slice().sort((a) => (a.bloc === 'Regierung' ? -1 : 1)).map((b) => ({ party: b.bloc, label: b.bloc, est: b.est, lo: b.lo, hi: b.hi, small: b.small,
        aria: `${b.bloc}: ${fmt(b.est, 1)} Aussagen je 1.000 Wörter (${fmt(b.speeches)} Reden)`, tip: tipFor(b.bloc, b, color(b.bloc)) })),
      domain: dom, dec: 1, aria: `Faktendichte Regierung gegen Opposition, ${st.wp}. Wahlperiode` });
      put(noteB, bs.map((b) => `${b.bloc}: ${fmt(b.speeches)} Reden (${b.parties.map(short).join(', ')})`).join(' · '));
    } else { put(blocBox); put(noteB); }
  };
  const node = [
    h('h2', { text: 'Faktendichte nach Fraktion' }),
    h('p', { class: 'sub', text: 'Prüfbare Tatsachenbehauptungen je 1.000 Wörter (Zahlen, Ereignisse, Rechtslage, Zitate – keine Meinungen, Forderungen oder Prognosen), über alle bisher ausgewerteten Reden. Die Faktendichte sagt nichts darüber, ob die Behauptungen stimmen.' }),
    wps.length > 1 ? h('div', { class: 'controls' }, chips('Wahlperiode', wps.map((w) => [w, `${w}. WP`]), st.wp, (x) => { st.wp = Number(x); draw(); })) : null,
    partyBox, noteP, fewNote,
    h('h3', { text: 'Regierung gegen Opposition (gepoolt)' }),
    h('p', { class: 'sub', text: 'Alle Reden der Regierungsfraktionen zusammen gegen alle Reden der Opposition – nach der Koalition am Tag der Rede. Gepoolt heißt: Aussagen und Wörter werden über den ganzen Block summiert, große Fraktionen zählen entsprechend ihrem Redeanteil.' }),
    blocBox, noteB];
  return { node, draw };
}

export async function pageFactcheck(v, load) {
  let A;
  try { A = await load('factcheck.json'); } catch { A = null; }
  const intro = [h('h1', { text: 'Faktencheck' }),
    h('p', { class: 'lede', text: 'Wie viele überprüfbare Tatsachenbehauptungen enthalten die Reden der Fraktionen – und welche davon halten einer Prüfung stand? Hier gibt es keine „Ehrlichkeits-Rangliste“: Gezeigt werden die Faktendichte und einzelne geprüfte Aussagen mit Quellen.' })];
  if (!A) { put(v, ...intro, h('p', { class: 'note', text: 'Noch keine Daten (btvocab night page).' })); return null; }
  const P = A.progress;
  const nh = P.human;
  const banner = h('div', { class: 'preview-banner', role: 'note' }, h('b', { text: 'Alpha. ' }),
    `Die Urteile unten hat ein Sprachmodell mit Websuche vorgeschlagen und eine automatische Belegprüfung begrenzt. ${nh ? `${nh === 1 ? 'Eine Aussage' : `${fmt(nh)} Aussagen`} hat bereits ein Mensch geprüft („Von Menschen geprüft“); alle anderen sind` : 'Von Menschen bestätigt ist noch keines; alle sind'} als „Unbestätigt – KI-Vorschlag“ gekennzeichnet. Maßgeblich sind immer die verlinkten Quellen und das Plenarprotokoll.`);
  const aiNote = h('div', { class: 'ai-note', role: 'note' }, h('b', { text: 'KI-Hinweis: ' }),
    `Welche Aussagen einer Rede als prüfbare Tatsachenbehauptungen gelten, entscheidet ein Sprachmodell (${modelName(A.extract_model)}) automatisch. Es übersieht Behauptungen, hält manche Wertungen für Tatsachen und kann Aussagen beim Zusammenfassen verkürzen – maßgeblich ist immer das wörtliche Zitat im Plenarprotokoll. Die Urteile „Bestätigt“, „Ungenau“ und „Widerlegt“ sind Vorschläge eines Sprachmodells (${modelName(A.model)}) mit Websuche und, soweit nicht ausdrücklich als „Von Menschen geprüft“ gekennzeichnet, nicht von Menschen bestätigt; Sprachmodelle irren sich, auch bei hoher Konfidenz.`);
  const typeBox = h('div', { class: 'chart' });
  const types = Object.entries(A.types || {}).sort((a, b) => b[1] - a[1]);
  const nTypes = types.reduce((n, [, k]) => n + k, 0);
  const st = { wp: null };
  const dens = densitySection(A, st);
  const tile = (lab, val, sub) => h('div', { class: 'tile' }, h('div', { class: 'lab', text: lab }), h('div', { class: 'val', text: val }), sub ? h('div', { class: 'lab', text: sub }) : null);

  put(v, banner, ...intro, aiNote,
    h('p', { class: 'note', text: `Stand: ${fmtStamp(A.generated)} · wird nach jedem Nachtlauf aktualisiert` }),
    h('div', { class: 'tiles' },
      tile('Reden ausgewertet', fmt(P.extracted), `von ${fmt(P.eligible)} (${P.wps[0]}.–${P.wps[P.wps.length - 1]}. WP)`),
      tile('Prüfbare Aussagen', fmt(P.claims)),
      tile('je 1.000 Wörter', fmt(P.claims / P.words * 1000, 1)),
      tile('davon Statistik', pct(P.stat / Math.max(1, P.claims))),
      tile('KI-geprüft', fmt(P.checked), `${fmt(P.sample_checked)} aus der Stichprobe`),
      tile('Von Menschen geprüft', fmt(P.human))),

    dens.node,
    h('h3', { text: 'Art der Aussagen' }),
    typeBox,

    claimsSection(A),
    verdictSection(A),

    h('details', { class: 'box explainer' }, h('summary', {}, h('b', { text: 'Was bedeuten die Urteile?' })),
      h('dl', {},
        h('dt', {}, badge('ok')), h('dd', { text: 'Die Aussage stimmt für ihren Bezugszeitraum im Rahmen üblicher Rundung – gemessen an den besten heute verfügbaren Daten.' }),
        h('dt', {}, badge('vague')), h('dd', { text: 'Im Kern richtig, aber mit falschem Bezugsjahr, falscher Bezugsgröße, veraltetem Stand oder deutlich gerundet.' }),
        h('dt', {}, badge('wrong')), h('dd', { text: 'Die Quellen zeigen eindeutig etwas anderes.' }),
        h('dt', {}, badge('na')), h('dd', { text: 'Keine belastbare Quelle gefunden, oder die Aussage ist zu unbestimmt für ein Urteil. Kein Hinweis darauf, dass etwas falsch ist.' })),
      h('p', { class: 'note', text: '„Damals belegbar“ sagt zusätzlich, ob die Aussage schon mit den Daten belegbar war, die am Tag der Rede veröffentlicht waren.' })),

    progressSection(A),

    h('details', { class: 'box explainer' }, h('summary', {}, h('b', { text: 'Methodik: wie die Prüfung entwickelt wurde' })),
      iterationTable(A)),

    h('section', { class: 'box' },
      h('h2', { text: 'Grenzen und Persönlichkeitsrechte' }),
      h('ul', {},
        h('li', { text: 'Keine Partei- oder Personenrangliste nach „Ehrlichkeit“. Die Urteile sind KI-Vorschläge; Vergleiche zwischen Fraktionen taugen nur auf Basis der Zufallsstichprobe und erst, wenn genug Aussagen von Menschen bestätigt sind.' }),
        h('li', { text: 'Die Auswahl prüfbarer Aussagen trifft ein Sprachmodell. Es übersieht Behauptungen und hält manche Wertungen für Tatsachen; die Faktendichte ist ein Näherungswert.' }),
        h('li', { text: 'Maßstab ist der Bezugszeitraum der Aussage mit den heute besten Daten. Ob die Aussage schon am Tag der Rede belegbar war, steht als eigener Vermerk dabei.' }),
        h('li', { text: 'Urteile über namentlich genannte Abgeordnete sind als KI-Vorschlag gekennzeichnet, solange kein Mensch sie geprüft hat. Korrekturwünsche werden bearbeitet und an der Aussage dokumentiert.' }))));

  const draw = () => {
    dens.draw();
    if (types.length) bars(typeBox, {
      items: types.map(([t, n]) => ({ label: TYPE_DE[t] || t, v: n / nTypes * 100, aria: `${TYPE_DE[t] || t}: ${fmt(n)} Aussagen`,
        tip: () => [tipHead(TYPE_DE[t] || t), tipNote(`${fmt(n)} von ${fmt(nTypes)} Aussagen`)] })),
      max: Math.max(...types.map(([, n]) => n / nTypes * 100)), c: 'var(--accent)', dec: 0, aria: 'Art der Aussagen in Prozent',
    });
  };
  draw();
  return { redraw: draw };
}
