//! `report`: one self-contained static HTML file (inline CSS + SVG, no JS, no network).
//! Charts: MTLD / Flesch dot plots with speaker-bootstrap CIs, applause & heckle heatmaps.
//! Hover = native SVG <title> tooltips; the summary table is the accessible table view.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};

use crate::analyze::{GroupSummary, SUMMARY_METRICS, SummaryOptions};
use crate::interactions::Interactions;
use crate::stats::top_words;
use crate::words::{PartyWords, WordsOptions};

pub struct ReportInput<'a> {
    pub groups: &'a [GroupSummary],
    pub opts: &'a SummaryOptions,
    pub words: &'a [PartyWords],
    pub words_opts: &'a WordsOptions,
    pub interactions: &'a Interactions,
    pub source_note: &'a str,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn short(p: &str) -> &str {
    match p {
        "BÜNDNIS 90/DIE GRÜNEN" => "GRÜNE",
        "DIE LINKE" => "LINKE",
        "CDU/CSU" => "Union",
        "fraktionslos" => "fr.los",
        o => o,
    }
}

const CSS: &str = r#"
:root {
  --surface: #ffffff; --surface-2: #f6f6f4; --ink: #191919; --ink-2: #666666;
  --grid: #e7e7e7; --axis: #bdbdbd; --mark: #2370cd;
  --q0:#f2f7fe; --q1:#cce3fd; --q2:#9dc8f7; --q3:#6aabf1; --q4:#338ced; --q5:#2370cd; --q6:#1757ac; --q7:#0e3d7e;
  --qt-lo: #191919; --qt-hi: #ffffff;
}
@media (prefers-color-scheme: dark) { :root:not([data-theme="light"]) {
  --surface: #191919; --surface-2: #222222; --ink: #efefef; --ink-2: #9c9c9c;
  --grid: #303030; --axis: #4a4a4a; --mark: #519ced;
  --q0:#1e2530; --q1:#0e3d7e; --q2:#1757ac; --q3:#1b64be; --q4:#2370cd; --q5:#338ced; --q6:#6aabf1; --q7:#9dc8f7;
  --qt-lo: #efefef; --qt-hi: #191919;
}}
:root[data-theme="dark"] {
  --surface: #191919; --surface-2: #222222; --ink: #efefef; --ink-2: #9c9c9c;
  --grid: #303030; --axis: #4a4a4a; --mark: #519ced;
  --q0:#1e2530; --q1:#0e3d7e; --q2:#1757ac; --q3:#1b64be; --q4:#2370cd; --q5:#338ced; --q6:#6aabf1; --q7:#9dc8f7;
  --qt-lo: #efefef; --qt-hi: #191919;
}
* { box-sizing: border-box; }
body { margin: 0; background: var(--surface); color: var(--ink);
  font: 15px/1.5 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif; }
main { max-width: 1040px; margin: 0 auto; padding: 32px 16px 64px; }
h1 { font-size: 26px; margin: 0 0 4px; } h2 { font-size: 20px; margin: 40px 0 8px; }
h3 { font-size: 15px; margin: 20px 0 6px; }
p, li { max-width: 72ch; } .muted { color: var(--ink-2); font-size: 13px; }
.grid2 { display: grid; grid-template-columns: repeat(auto-fit, minmax(300px, 1fr)); gap: 16px 32px; }
.card { background: var(--surface-2); border-radius: 8px; padding: 12px 16px; }
svg { display: block; width: 100%; height: auto; overflow: visible; }
svg text { fill: var(--ink-2); font-size: 12px; }
svg .lbl { fill: var(--ink); }
svg .gridline { stroke: var(--grid); stroke-width: 1; }
svg .ci { stroke: var(--mark); stroke-width: 2; stroke-linecap: round; }
svg .dot { fill: var(--mark); stroke: var(--surface); stroke-width: 2; }
svg .hit { fill: transparent; } svg g.row:hover .hit { fill: var(--grid); }
.q0{fill:var(--q0)} .q1{fill:var(--q1)} .q2{fill:var(--q2)} .q3{fill:var(--q3)}
.q4{fill:var(--q4)} .q5{fill:var(--q5)} .q6{fill:var(--q6)} .q7{fill:var(--q7)}
svg text.tlo { fill: var(--qt-lo); } svg text.thi { fill: var(--qt-hi); }
svg rect.cell:hover { stroke: var(--ink); stroke-width: 2; }
.tablewrap { overflow-x: auto; }
table { border-collapse: collapse; font-size: 13px; font-variant-numeric: tabular-nums; }
th, td { padding: 4px 10px; text-align: right; border-bottom: 1px solid var(--grid); white-space: nowrap; }
th:first-child, td:first-child, th:nth-child(2), td:nth-child(2) { text-align: left; }
th { color: var(--ink-2); font-weight: 600; }
.words dt { font-weight: 600; margin-top: 8px; } .words dd { margin: 0 0 0 0; color: var(--ink-2); }
.legend { display: flex; gap: 2px; align-items: center; font-size: 12px; color: var(--ink-2); flex-wrap: wrap; }
.legend span.sw { width: 28px; height: 12px; display: inline-block; border-radius: 2px; }
"#;

/// Horizontal dot plot with CI whiskers; one row per party, sorted by estimate.
/// `domain` = (lo, hi) shared across Wahlperioden so the charts are comparable over time.
fn dot_plot(groups: &[&GroupSummary], metric: usize, title: &str, domain: (f64, f64)) -> String {
    let (_, _, dec) = SUMMARY_METRICS[metric];
    let mut rows: Vec<(&str, f64, f64, f64, usize)> = groups
        .iter()
        .filter_map(|g| {
            g.metrics[metric]
                .as_ref()
                .map(|c| (g.party.as_str(), c.estimate, c.lo, c.hi, g.speakers))
        })
        .collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    if rows.is_empty() {
        return String::new();
    }
    let (lo, hi) = domain;
    let span = (hi - lo).max(1e-9);
    // Nice tick step.
    let raw = span / 4.0;
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .iter()
        .map(|m| m * mag)
        .find(|s| *s >= raw)
        .unwrap_or(10.0 * mag);
    let (x0, x1) = ((lo / step).floor() * step, (hi / step).ceil() * step);
    let (left, right, row_h, top) = (110.0, 470.0, 28.0, 8.0);
    let h = top + rows.len() as f64 * row_h + 28.0;
    let sx = |v: f64| left + (v - x0) / (x1 - x0) * (right - left);
    let mut s = String::new();
    let _ = write!(
        s,
        r#"<svg viewBox="0 0 480 {h:.0}" role="img" aria-label="{}">"#,
        esc(title)
    );
    let mut t = x0;
    while t <= x1 + step * 0.01 {
        let x = sx(t);
        let _ = write!(
            s,
            r#"<line class="gridline" x1="{x:.1}" x2="{x:.1}" y1="{top}" y2="{:.1}"/><text x="{x:.1}" y="{:.1}" text-anchor="middle">{:.prec$}</text>"#,
            h - 22.0,
            h - 6.0,
            t,
            prec = if step.fract().abs() > 1e-9 { dec.max(1) } else { 0 }
        );
        t += step;
    }
    for (i, (party, est, l, u, spk)) in rows.iter().enumerate() {
        let y = top + i as f64 * row_h + row_h / 2.0;
        let _ = write!(
            s,
            r#"<g class="row"><title>{party}: {est:.d$} (95% CI {l:.d$}–{u:.d$}), {spk} speakers</title><rect class="hit" x="0" y="{:.1}" width="480" height="{row_h}" rx="4"/><text class="lbl" x="{:.0}" y="{:.1}" text-anchor="end">{}</text><line class="ci" x1="{:.1}" x2="{:.1}" y1="{y:.1}" y2="{y:.1}"/><circle class="dot" cx="{:.1}" cy="{y:.1}" r="5"/></g>"#,
            y - row_h / 2.0,
            left - 10.0,
            y + 4.0,
            esc(short(party)),
            sx(l.max(x0)),
            sx(u.min(x1)),
            sx(est.clamp(x0, x1)),
            party = esc(party),
            d = dec
        );
    }
    s.push_str("</svg>");
    s
}

const BINS: &[f64] = &[1.0, 10.0, 25.0, 50.0, 100.0, 200.0, 350.0];

fn bin(v: f64) -> usize {
    BINS.iter().take_while(|b| v >= **b).count()
}

fn heatmap(it: &Interactions, wp: u16, kind: &str, min_speeches: u64) -> String {
    let parties: Vec<&String> = it
        .speeches
        .iter()
        .filter(|((w, _), n)| *w == wp && **n >= min_speeches)
        .map(|((_, p), _)| p)
        .collect();
    let n = parties.len();
    if n == 0 {
        return String::new();
    }
    let (left, top, cell) = (64.0, 30.0, 50.0);
    let w = left + n as f64 * cell + 4.0;
    let h = top + n as f64 * cell + 4.0;
    let mut s = String::new();
    let _ = write!(
        s,
        r#"<svg viewBox="0 0 {w:.0} {h:.0}" style="max-width:{w:.0}px" role="img" aria-label="{kind} matrix WP {wp}">"#
    );
    for (j, to) in parties.iter().enumerate() {
        let _ = write!(
            s,
            r#"<text class="lbl" x="{:.1}" y="{:.1}" text-anchor="middle">{}</text>"#,
            left + j as f64 * cell + cell / 2.0,
            top - 10.0,
            esc(short(to))
        );
    }
    for (i, from) in parties.iter().enumerate() {
        let y = top + i as f64 * cell;
        let _ = write!(
            s,
            r#"<text class="lbl" x="{:.1}" y="{:.1}" text-anchor="end">{}</text>"#,
            left - 8.0,
            y + cell / 2.0 + 4.0,
            esc(short(from))
        );
        for (j, to) in parties.iter().enumerate() {
            let x = left + j as f64 * cell;
            let ns = it.speeches[&(wp, (*to).clone())];
            let ev = it
                .cells
                .get(&(wp, kind_static(kind), (*from).clone(), (*to).clone()))
                .map_or(0, |c| c.whole + c.partial);
            let v = ev as f64 * 100.0 / ns as f64;
            let b = bin(v);
            let tc = if b >= 5 { "thi" } else { "tlo" };
            let vs = if v > 0.0 && v < 0.05 {
                "<0.1".to_string()
            } else if v > 0.0 && v < 10.0 {
                format!("{v:.1}")
            } else {
                format!("{v:.0}")
            };
            let _ = write!(
                s,
                r#"<g><title>{from} → {to}: {v:.1} {kind} events per 100 speeches ({ev} events, {ns} speeches)</title><rect class="cell q{b}" x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="4"/><text class="{tc}" x="{:.1}" y="{:.1}" text-anchor="middle">{}</text></g>"#,
                x + 1.0,
                y + 1.0,
                cell - 2.0,
                cell - 2.0,
                x + cell / 2.0,
                y + cell / 2.0 + 4.0,
                esc(&vs),
                from = esc(from),
                to = esc(to)
            );
        }
    }
    s.push_str("</svg>");
    s
}

fn kind_static(kind: &str) -> &'static str {
    match kind {
        "applause" => "applause",
        "heckle" => "heckle",
        "laughter" => "laughter",
        "amusement" => "amusement",
        "objection" => "objection",
        _ => "agreement",
    }
}

fn legend() -> String {
    let mut s = String::from(r#"<div class="legend" aria-hidden="true">"#);
    let labels = ["0", "1", "10", "25", "50", "100", "200", "350+"];
    for (i, l) in labels.iter().enumerate() {
        let _ = write!(
            s,
            r#"<span style="display:inline-flex;flex-direction:column;align-items:center"><svg width="28" height="12" viewBox="0 0 28 12"><rect class="q{i}" width="28" height="12" rx="2"/></svg>{l}</span>"#
        );
    }
    s.push_str("<span>&nbsp;events per 100 speeches</span></div>");
    s
}

pub fn render(path: &Path, inp: &ReportInput) -> Result<()> {
    let mut wps: Vec<u16> = inp.groups.iter().map(|g| g.wp).collect();
    wps.sort();
    wps.dedup();
    let min_spk = inp.opts.min_speakers;
    let mut h = String::with_capacity(200_000);
    let _ = write!(
        h,
        r#"<!doctype html><html lang="de"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Bundestag Vocabulary Report</title><style>{CSS}</style></head><body><main>
<h1>Bundestag vocabulary by party</h1>
<p class="muted">Generated by btvocab {ver}. Data: {src}. Descriptive linguistics only — scores describe texts, not people or the merit of politics.</p>"#,
        ver = env!("CARGO_PKG_VERSION"),
        src = esc(inp.source_note)
    );

    // Lexical diversity & readability.
    h.push_str(r#"<h2>Lexical diversity and readability</h2><p>Speaker-level means (each speaker weighs equally) with 95% speaker-bootstrap confidence intervals. Higher MTLD = more varied vocabulary (on word stems). Higher Flesch-DE = easier to read. Hover a row for exact values.</p>"#);
    let pop = format!(
        "Population: speeches ≥ {} word tokens{}, without leaked chair text; groups with ≥ {} speakers.",
        inp.opts.min_tokens,
        if inp.opts.exclude_government { ", MPs only" } else { ", incl. government speeches" },
        min_spk
    );
    let _ = write!(h, r#"<p class="muted">{} All Wahlperioden share one axis per metric; intervals of very small groups may be clipped at the edge (hover for exact values).</p>"#, esc(&pop));
    // Shared x-domain per metric across all shown WPs (groups with ≥ 20 speakers set the
    // range so one tiny group's huge CI doesn't squash everything; wider CIs are clipped).
    let domain = |m: usize| {
        let cis: Vec<_> = inp
            .groups
            .iter()
            .filter(|g| g.speakers >= min_spk.max(20))
            .filter_map(|g| g.metrics[m].as_ref())
            .collect();
        let lo = cis.iter().map(|c| c.lo).fold(f64::INFINITY, f64::min);
        let hi = cis.iter().map(|c| c.hi).fold(f64::NEG_INFINITY, f64::max);
        (lo, hi)
    };
    for &wp in &wps {
        let gs: Vec<&GroupSummary> = inp
            .groups
            .iter()
            .filter(|g| g.wp == wp && g.speakers >= min_spk)
            .collect();
        let _ = write!(h, r#"<h3>Wahlperiode {wp}</h3><div class="grid2">"#);
        for (m, title) in [(0usize, "MTLD"), (2, "Flesch-Amstad (German)")] {
            let _ = write!(
                h,
                r#"<div class="card"><div class="muted">{title} — WP {wp}</div>{}</div>"#,
                dot_plot(&gs, m, &format!("{title}, WP {wp}"), domain(m))
            );
        }
        h.push_str("</div>");
    }

    // Table view.
    h.push_str(r#"<h2>Summary table</h2><div class="tablewrap"><table><thead><tr><th>WP</th><th>Party</th><th>Speeches</th><th>Speakers</th><th>Median tokens</th><th>Gov. share</th>"#);
    for (_, name, _) in SUMMARY_METRICS {
        let _ = write!(h, "<th>{}</th>", esc(name));
    }
    h.push_str("</tr></thead><tbody>");
    for g in inp.groups.iter().filter(|g| g.speakers >= min_spk) {
        let _ = write!(
            h,
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{:.0}</td><td>{:.0}%</td>",
            g.wp,
            esc(&g.party),
            g.speeches,
            g.speakers,
            g.median_tokens,
            g.gov_share * 100.0
        );
        for (m, (_, _, d)) in g.metrics.iter().zip(SUMMARY_METRICS) {
            match m {
                Some(c) => {
                    let _ = write!(
                        h,
                        r#"<td title="95% CI {:.d$}–{:.d$}">{:.d$}</td>"#,
                        c.lo,
                        c.hi,
                        c.estimate,
                        d = *d
                    );
                }
                None => h.push_str("<td>–</td>"),
            }
        }
        h.push_str("</tr>");
    }
    h.push_str("</tbody></table></div><p class=\"muted\">Hover a value for its 95% CI. %long = share of words with more than 6 letters; WSTF = 1. Wiener Sachtextformel (school grade).</p>");

    // Distinctive words.
    h.push_str(r#"<h2>Distinctive vocabulary</h2><p>Words most over-represented in a party's speeches compared with all other parties in the same Wahlperiode (weighted log-odds with informative Dirichlet prior, Monroe et al. 2008). Lowercased word forms.</p>"#);
    for &wp in &wps {
        let _ = write!(h, r#"<h3>Wahlperiode {wp}</h3><dl class="words">"#);
        for r in inp.words.iter().filter(|r| r.wp == wp && r.tokens >= 20_000) {
            let (top, _) = top_words(&r.scores, 15, inp.words_opts.min_count);
            let list: Vec<String> = top.iter().map(|s| esc(&s.word)).collect();
            let _ = write!(h, "<dt>{}</dt><dd>{}</dd>", esc(&r.party), list.join(", "));
        }
        h.push_str("</dl>");
    }

    // Interactions.
    h.push_str(r#"<h2>Who applauds and heckles whom</h2><p>From the interjections recorded in the protocols. Rows: reacting party; columns: party of the speaker. Cells: events per 100 speeches of the speaker's party (a whole-Fraktion "Beifall bei der SPD" and individual members' reactions both count as one event per party named).</p>"#);
    h.push_str(&legend());
    for &wp in &wps {
        let _ = write!(h, r#"<h3>Wahlperiode {wp}</h3><div class="grid2">"#);
        for (kind, label) in [("applause", "Applause (Beifall)"), ("heckle", "Heckles (Zurufe)")] {
            let _ = write!(
                h,
                r#"<div class="card"><div class="muted">{label} — WP {wp}</div>{}</div>"#,
                heatmap(inp.interactions, wp, kind, 100)
            );
        }
        h.push_str("</div>");
    }

    // Methodology & caveats.
    h.push_str(r#"<h2>Method and caveats</h2><ul>
<li><b>Government vs. opposition</b> confounds party comparisons: ministers and coalition MPs speak differently from the opposition, and roles change between Wahlperioden.</li>
<li><b>Transcripts are edited</b> (cleaned written-up speech), so fillers and disfluencies cannot be measured.</li>
<li><b>Topic</b> is not controlled yet; budget debates and foreign policy differ in vocabulary.</li>
<li><b>Ghostwriting:</b> scores measure the text, not the MP. No ranking of individuals.</li>
<li><b>Small groups</b> (BSW, fraktionslos) have wide intervals; groups below the speaker threshold are hidden.</li>
<li><b>Data quality:</b> ~1.4% of source speeches contain leaked chair text and are excluded; party assignment for Fraktion-less government speakers is per speaker, not per date; MTLD is mildly length-dependent (medians 95–110 across length bins).</li>
<li>Lexical diversity: MTLD (threshold 0.72, bidirectional) and HD-D (sample 42) on Snowball-German stems. Readability: Flesch-Amstad and 1. Wiener Sachtextformel with a heuristic German syllable counter.</li>
</ul></main></body></html>"#);

    std::fs::write(path, h).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}
