// Admin page: review view (#/review). Data: GET /api/review (cards), POST /api/review/<claim_key>.
import { h, put, fmt, pct, fmtDate, short, color } from './lib.js';

const VERDICTS = ['bestätigt', 'ungenau', 'widerlegt', 'nicht prüfbar'];
const ST = { 'bestätigt': 'st-ok', ungenau: 'st-vague', widerlegt: 'st-wrong', 'nicht prüfbar': 'st-none' };
const PARTIES = ['CDU/CSU', 'SPD', 'AfD', 'BÜNDNIS 90/DIE GRÜNEN', 'DIE LINKE', 'FDP', 'BSW'];
const ACTION_DE = { confirm: 'Bestätigt', correct: 'Korrigiert', bad_extraction: 'Extraktion falsch', not_checkable: 'Nicht prüfbar', skip: 'Übersprungen' };
const KNOWN_DE = { ja: 'ja – schon am Tag der Rede belegbar', nein: 'nein – erst durch spätere Daten belegbar', unklar: 'unklar' };
const TIER_DE = { amtlich: 'amtlich', wissenschaftlich: 'Wissenschaft', 'etablierte Medien': 'Medien', sonstige: 'sonstige' };
const SRC_DE = { new: 'neu', sample: 'Stichprobe', manual: 'manuell' };
const FAITH_DE = { ja: 'treu', teilweise: 'teilweise treu', nein: 'nicht treu' };

const FILTERS = [
  ['sort', 'Sortierung', [['audited', 'geprüfte Konfidenz'], ['model', 'Modell-Konfidenz'], ['date', 'Datum'], ['risk', 'Risiko (widerlegt zuerst)']]],
  ['order', 'Richtung', [['', 'Standard'], ['asc', 'aufsteigend'], ['desc', 'absteigend']]],
  ['party', 'Fraktion', [['', 'alle'], ...PARTIES.map((p) => [p, short(p)])]],
  ['wp', 'WP', [['', 'alle'], ['21', '21'], ['20', '20'], ['19', '19'], ['18', '18']]],
  ['bloc', 'Block', [['', 'alle'], ['Regierung', 'Regierung'], ['Opposition', 'Opposition']]],
  ['verdict', 'KI-Urteil', [['', 'alle'], ...VERDICTS.map((v) => [v, v])]],
  ['faith', 'Treue', [['', 'alle'], ['passed', 'bestanden'], ['failed', 'nicht bestanden']]],
  ['source', 'Herkunft', [['', 'alle'], ['new', 'neu'], ['sample', 'Stichprobe'], ['manual', 'manuell']]],
  ['shown', 'auf der Seite', [['', 'egal'], ['yes', 'ja'], ['no', 'nein']]],
  ['reviewed', 'Status', [['no', 'ungeprüft'], ['yes', 'geprüft'], ['skipped', 'übersprungen'], ['all', 'alle']]],
];

async function api(path, body) {
  const opt = body === undefined ? {} : { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) };
  const r = await fetch(path, opt);
  if (r.status === 401) { location.replace('/login' + location.hash); throw new Error('Anmeldung nötig'); }
  let j = null;
  try { j = await r.json(); } catch (e) { /* not JSON */ }
  if (!r.ok) throw new Error((j && j.error) || `HTTP ${r.status}`);
  return j;
}

const verdictBadge = (v) => h('span', { class: `status ${ST[v] || 'st-none'}`, text: v || '–' });
const tick = (ok, yes, no, unknown = 'nicht geprüft') => (ok == null
  ? h('span', { class: 'tk unk', text: `? ${unknown}` })
  : ok ? h('span', { class: 'tk ok', text: `✓ ${yes}` }) : h('span', { class: 'tk bad', text: `✗ ${no}` }));

export function mountReview(root) {
  const F = { sort: 'audited', order: '', party: '', wp: '', bloc: '', verdict: '', faith: '', source: '', shown: '', reviewed: 'no' };
  const S = { cards: [], total: 0, idx: 0, loading: false, error: null, correcting: false, saving: false };
  const sidebar = h('div', { class: 'rv-list' });
  const cardBox = h('div', { class: 'rv-card', 'aria-live': 'polite' });
  const toast = h('div', { class: 'toast', role: 'status', hidden: true });
  let toastTimer;
  const say = (text, bad) => {
    toast.textContent = text; toast.className = 'toast' + (bad ? ' bad' : ''); toast.hidden = false;
    clearTimeout(toastTimer); toastTimer = setTimeout(() => { toast.hidden = true; }, bad ? 5000 : 2200);
  };

  const query = (offset) => {
    const p = new URLSearchParams();
    for (const [k, v] of Object.entries(F)) if (v) p.set(k, v);
    p.set('limit', '50'); p.set('offset', String(offset));
    return '/api/review?' + p;
  };
  async function load(reset) {
    if (S.loading) return;
    S.loading = true; S.error = null;
    try {
      const r = await api(query(reset ? 0 : S.cards.length));
      if (reset) { S.cards = r.cards; S.idx = 0; } else {
        const seen = new Set(S.cards.map((c) => c.claim_key));
        S.cards.push(...r.cards.filter((c) => !seen.has(c.claim_key)));
      }
      S.total = r.total;
    } catch (e) { S.error = e.message; }
    S.loading = false; S.correcting = false; draw();
  }

  /* ---------- filter bar ---------- */
  const filterBar = h('form', { class: 'rv-filters', onsubmit: (e) => e.preventDefault() },
    FILTERS.map(([k, label, opts]) => h('label', {}, label,
      h('select', { name: k, onchange: (e) => { F[k] = e.target.value; load(true); } },
        opts.map(([v, t]) => h('option', { value: v, text: t, selected: F[k] === v })))))); 

  /* ---------- card ---------- */
  function contextBlock(c) {
    if (!c.context) {
      return h('div', {}, h('p', { class: 'warn-line', text: 'Das Zitat wurde im Redetext nicht gefunden (kein Kontext verfügbar).' }), h('blockquote', { class: 'ctx', text: `„${c.q}“` }));
    }
    return h('blockquote', { class: 'ctx' }, c.context.before ? '… ' : '', c.context.before, h('mark', { text: c.context.quote }), c.context.after, c.context.after ? ' …' : '');
  }
  function sourceBlock(x, v9) {
    const a = x.audit || {};
    return h('li', { class: 'rv-src' },
      h('div', {}, x.tier ? h('span', { class: `tier tier-${(x.tier || '').split(' ')[0]}`, text: TIER_DE[x.tier] || x.tier }) : null, ' ',
        h('span', { class: 'tier', text: x.read || 'Lesemodus ?' }), ' ',
        x.url ? h('a', { href: x.url, rel: 'noopener noreferrer', target: '_blank', text: x.title || x.url }) : (x.title || '–'),
        x.publisher ? h('span', { class: 'ctype', text: ` · ${x.publisher}` }) : null,
        x.published ? h('span', { class: 'ctype', text: ` · ${x.published}` }) : null,
        // v9 allows later sources (date rule): neutral hint instead of a warning.
        x.after_speech ? h('span', { class: v9 ? 'tk' : 'tk bad', text: ' · nach der Rede veröffentlicht' }) : null),
      x.evidence_quote ? h('div', { class: 'ev', text: `„${x.evidence_quote}“` }) : h('div', { class: 'ev none', text: 'kein Belegzitat' }),
      h('div', { class: 'ticks' }, tick(a.fetched, 'Seite abgerufen', 'Seite nicht lesbar', 'nicht abgerufen'),
        tick(a.value_found, 'Wert gefunden', 'Wert nicht gefunden'),
        x.evidence_quote ? tick(a.quote_found, 'Zitat gefunden', 'Zitat nicht gefunden') : null));
  }
  function reviewBox(r) {
    if (!r) return null;
    return h('div', { class: 'rv-done' }, h('b', { text: `Bereits ${ACTION_DE[r.action] || r.action}` }), ` am ${new Date(r.reviewed_at).toLocaleString('de-DE')}`,
      r.verdict ? [' · Urteil: ', verdictBadge(r.verdict)] : null, r.note ? h('div', { text: `Notiz: ${r.note}` }) : null,
      r.source_url ? h('div', {}, 'Quelle: ', h('a', { href: r.source_url, rel: 'noopener noreferrer', target: '_blank', text: r.source_url })) : null,
      h('div', { class: 'ctype', text: `KI-Stand damals: ${r.ai_verdict || '–'}, geprüfte Konfidenz ${r.ai_audited ?? '–'} %. Eine neue Aktion überschreibt das.` }));
  }
  function renderCard(c, form) {
    const sp = c.speech, ai = c.ai, f = c.faith;
    const faithOk = f && f.asserted && f.faithful === 'ja';
    return h('article', { class: 'rv-article' },
      h('div', { class: 'rv-meta' },
        h('i', { class: 'dot', style: { background: color(sp.party) } }), h('b', { text: `${sp.speaker || '–'} (${short(sp.party)})` }),
        ` · ${fmtDate(sp.date)} · WP ${sp.wp}`, sp.bloc ? ` · ${sp.bloc}` : null, ' · ',
        h('a', { href: sp.protocol_url, rel: 'noopener noreferrer', target: '_blank', text: `Plenarprotokoll ${sp.wp}/${sp.session}` }),
        h('span', { class: 'tier', text: SRC_DE[c.source] || c.source }),
        sp.top ? h('div', { class: 'ctype', text: `TOP: ${sp.top}` }) : null),
      reviewBox(c.review), form,
      h('h3', { text: 'Zitat im Kontext' }), contextBlock(c),
      h('h3', { text: 'Extrahierte Aussage' }),
      h('p', { class: 'claim-text', text: c.claim.c || '–' }),
      h('p', { class: 'ctype', text: `Typ: ${c.claim.t || '–'}${c.claim.src ? ` · Quellenvorschlag der Extraktion: ${c.claim.src}` : ''}` }),
      f ? h('p', { class: faithOk ? 'faith ok' : 'faith bad' },
        h('b', { text: `Treue-Prüfung: ${f.asserted ? '' : 'nicht behauptet, '}${FAITH_DE[f.faithful] || f.faithful}. ` }), f.reason || '',
        f.corrected ? [' Korrekt wäre: ', h('i', { text: f.corrected })] : null) : h('p', { class: 'faith bad', text: 'Keine Treue-Prüfung vorhanden.' }),
      h('h3', { text: 'KI-Urteil' }),
      h('div', { class: 'rv-ai' },
        h('div', {}, verdictBadge(ai.verdict), ' ',
          h('span', { class: 'conf strong', text: `geprüft ${ai.audited ?? '–'} %` }),
          h('span', { class: 'ctype', text: ` · Modell ${ai.confidence ?? '–'} % · Regelbewertung ${ai.rubric ?? '–'} % · Beleg automatisch: ${ai.evidence_ok == null ? '–' : ai.evidence_ok ? 'ja' : 'nein'} · ${ai.model} v${ai.version}` })),
        ai.value ? h('p', {}, h('b', { text: 'Wert laut Quelle: ' }), ai.value) : null,
        ai.note ? h('p', {}, h('b', { text: 'Einordnung: ' }), ai.note) : null,
        ai.reused_from ? h('p', { class: 'ctype', text: `Übernommen aus der Prüfung von ${ai.reused_from} (gleiche Aussage, kein neuer Aufruf). Bestätigen/Korrigieren dort gilt auch hier.` }) : null,
        ai.known_at_speech ? h('p', {}, h('b', { text: 'Damals belegbar: ' }), KNOWN_DE[ai.known_at_speech] || ai.known_at_speech,
          ai.ref_period ? h('span', { class: 'ctype', text: ` · Bezugszeitraum ${ai.ref_period}` }) : null) : null,
        ai.confidence_reason ? h('p', { class: 'ctype', text: `Selbsteinschätzung: ${ai.confidence_reason}` }) : null),
      h('h3', { text: `Quellen (${c.sources.length})` }),
      c.sources.length ? h('ul', { class: 'rv-srcs' }, c.sources.map((x) => sourceBlock(x, c.ai.version >= 9))) : h('p', { class: 'note', text: 'Keine Quellen angegeben.' }));
  }

  /* ---------- actions ---------- */
  const current = () => S.cards[S.idx];
  async function act(action, extra) {
    const c = current();
    if (!c || S.saving) return;
    S.saving = true;
    try {
      const r = await api('/api/review/' + encodeURIComponent(c.claim_key), { action, ...extra });
      c.review = r;
      say(`${ACTION_DE[action]}: ${short(c.speech.party)} · ${c.speech.speaker}`);
      S.correcting = false;
      if (F.reviewed === 'no' || (F.reviewed === 'yes' && action === 'skip') || (F.reviewed === 'skipped' && action !== 'skip')) {
        S.cards.splice(S.idx, 1); S.total = Math.max(0, S.total - 1);
        if (S.idx >= S.cards.length) S.idx = Math.max(0, S.cards.length - 1);
      } else if (S.idx < S.cards.length - 1) S.idx += 1;
      if (S.idx >= S.cards.length - 3 && S.cards.length < S.total) { S.saving = false; await load(false); return; }
    } catch (e) { say('Fehler: ' + e.message, true); }
    S.saving = false; draw();
  }
  function go(d) {
    const n = S.idx + d;
    if (n < 0 || n >= S.cards.length) return;
    S.idx = n; S.correcting = false; draw();
    if (S.idx >= S.cards.length - 3 && S.cards.length < S.total) load(false);
  }
  function correctForm(c) {
    const sel = h('select', { name: 'verdict', 'aria-label': 'Urteil' }, VERDICTS.map((v) => h('option', { value: v, text: v, selected: v !== c.ai.verdict && v === (c.ai.verdict === 'widerlegt' ? 'ungenau' : 'widerlegt') })));
    const note = h('textarea', { name: 'note', rows: 3, placeholder: 'Begründung (Pflicht, erscheint öffentlich) – Enter speichert, Umschalt+Enter neue Zeile', 'aria-label': 'Begründung' });
    const url = h('input', { type: 'text', name: 'source_url', placeholder: 'Quelle (optional): https://…', 'aria-label': 'Quelle (URL)' });
    const msg = h('div', { class: 'msg err', role: 'alert' });
    const save = () => {
      if (!note.value.trim()) { msg.textContent = 'Eine Korrektur braucht eine Begründung.'; note.focus(); return; }
      if (url.value.trim() && !/^https?:\/\/\S+$/i.test(url.value.trim())) { msg.textContent = 'Die Quelle muss eine http(s)-URL sein.'; url.focus(); return; }
      act('correct', { verdict: sel.value, note: note.value.trim(), source_url: url.value.trim() || undefined });
    };
    const keys = (e) => {
      if (e.key === 'Escape') { e.preventDefault(); S.correcting = false; draw(); }
      else if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); save(); }
    };
    for (const el of [sel, note, url]) el.addEventListener('keydown', keys);
    setTimeout(() => { note.focus(); note.scrollIntoView({ block: 'center', behavior: 'smooth' }); }, 0);
    return h('div', { class: 'rv-correct' }, h('div', { class: 'rv-corr-row' }, h('label', {}, 'Richtiges Urteil', sel), h('label', { class: 'grow' }, 'Quelle', url)), note,
      h('div', { class: 'rv-corr-btns' }, h('button', { type: 'button', class: 'primary', onclick: save }, 'Korrektur speichern (Enter)'), h('button', { type: 'button', onclick: () => { S.correcting = false; draw(); } }, 'Abbrechen (Esc)'), msg));
  }
  const BTNS = [['b', 'Bestätigen', 'confirm', 'primary'], ['k', 'Korrigieren', 'correct'], ['e', 'Extraktion falsch', 'bad_extraction'], ['n', 'Nicht prüfbar', 'not_checkable'], ['s', 'Überspringen', 'skip']];
  function actionBar(c) {
    return h('div', { class: 'rv-actions' },
      h('div', { class: 'rv-btns' },
        h('button', { type: 'button', onclick: () => go(-1), disabled: S.idx === 0, title: 'Zurück (← oder p)' }, '←'),
        BTNS.map(([k, label, a, cls]) => h('button', { type: 'button', class: cls || null, disabled: S.saving, title: `Taste ${k}`,
          onclick: () => (a === 'correct' ? (S.correcting = true, draw()) : act(a)) }, label, h('kbd', { text: k }))),
        h('button', { type: 'button', onclick: () => go(1), disabled: S.idx >= S.cards.length - 1, title: 'Weiter (→ oder j)' }, '→')));
  }

  /* ---------- sidebar ---------- */
  function listItem(c, i) {
    return h('li', {}, h('button', { type: 'button', class: 'rv-item' + (i === S.idx ? ' cur' : '') + (c.review ? ' done' : ''), 'aria-current': i === S.idx ? 'true' : null, onclick: () => { S.idx = i; S.correcting = false; draw(); } },
      h('span', { class: 'n', text: String(i + 1) }), h('i', { class: 'dot', style: { background: color(c.speech.party) } }),
      h('span', { class: 'who', text: `${short(c.speech.party)} · ${new Date(c.speech.date).toLocaleDateString('de-DE', { day: '2-digit', month: '2-digit', year: '2-digit' })}` }),
      h('span', { class: `status ${ST[c.ai.verdict] || 'st-none'}`, title: c.ai.verdict, text: c.ai.verdict[0].toUpperCase() }),
      h('span', { class: 'aud', text: `${c.ai.audited ?? '–'}` }), c.review ? h('span', { class: 'chk', title: ACTION_DE[c.review.action], text: '✓' }) : null));
  }

  function draw() {
    const c = current();
    put(sidebar,
      h('p', { class: 'note', text: `${fmt(S.cards.length)} von ${fmt(S.total)} geladen` }),
      h('ol', {}, S.cards.map(listItem)),
      S.cards.length < S.total ? h('button', { type: 'button', onclick: () => load(false), disabled: S.loading }, 'Mehr laden') : null);
    if (S.error) put(cardBox, h('p', { class: 'error', text: 'Laden fehlgeschlagen: ' + S.error }));
    else if (S.loading && !c) put(cardBox, h('p', { class: 'loading', text: 'Lade …' }));
    else if (!c) put(cardBox, h('p', { class: 'note empty', text: F.reviewed === 'no' ? 'Nichts mehr zu prüfen mit diesen Filtern.' : 'Keine Aussagen mit diesen Filtern.' }));
    else put(cardBox, h('div', { class: 'rv-pos', text: `Aussage ${S.idx + 1} von ${fmt(S.total)}` }), renderCard(c, S.correcting ? correctForm(c) : null), actionBar(c));
    if (c && !S.correcting) cardBox.scrollTop = 0;
  }

  /* ---------- keyboard ---------- */
  const onKey = (e) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const t = e.target;
    if (t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || t.isContentEditable)) return;
    if (S.correcting) return;
    const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    const hit = { b: () => act('confirm'), k: () => { if (current()) { S.correcting = true; draw(); } }, e: () => act('bad_extraction'), n: () => act('not_checkable'), s: () => act('skip'),
      j: () => go(1), ArrowRight: () => go(1), ArrowLeft: () => go(-1), p: () => go(-1) }[k];
    if (hit) { e.preventDefault(); hit(); }
  };
  document.addEventListener('keydown', onKey);

  put(root,
    h('h1', { text: 'Review' }),
    h('p', { class: 'note', text: 'Standard: ungeprüfte Aussagen, schwächste geprüfte Konfidenz zuerst. Ihre Entscheidungen erscheinen beim nächsten Seitenbau auf der öffentlichen Faktencheck-Seite.' }),
    h('details', { class: 'rv-fold', open: matchMedia('(min-width: 900px)').matches }, h('summary', { text: 'Filter, Sortierung und Tasten' }), filterBar,
    h('p', { class: 'rv-help' }, h('b', { text: 'Tasten: ' }), h('kbd', { text: 'b' }), ' bestätigen · ', h('kbd', { text: 'k' }), ' korrigieren · ', h('kbd', { text: 'e' }), ' Extraktion falsch · ',
      h('kbd', { text: 'n' }), ' nicht prüfbar · ', h('kbd', { text: 's' }), ' überspringen · ', h('kbd', { text: 'j' }), '/', h('kbd', { text: '→' }), ' nächste · ', h('kbd', { text: 'p' }), '/', h('kbd', { text: '←' }), ' vorige')),
    h('div', { class: 'rv-grid' },
      h('details', { class: 'rv-side', open: matchMedia('(min-width: 900px)').matches }, h('summary', { text: 'Liste der Aussagen' }), sidebar),
      cardBox),
    toast);
  draw();
  load(true);
  return () => { document.removeEventListener('keydown', onKey); clearTimeout(toastTimer); };
}
