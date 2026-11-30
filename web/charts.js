// SVG chart builders. Every chart renders at the container's pixel width (re-run on resize),
// so text stays at its real size on phones. Marks: 2px lines, r>=4 markers with surface ring,
// <=24px bars with 4px rounded data end, hairline grid.
import { s, h, put, fmt, textW, nice, short, color, bindTip, showTip, hideTip } from './lib.js';

const widthOf = (box) => Math.max(280, Math.floor(box.clientWidth || box.getBoundingClientRect().width || 600));

function truncate(t, max, size) {
  if (textW(t, size) <= max) return t;
  let u = t;
  while (u.length > 1 && textW(u + '…', size) > max) u = u.slice(0, -1);
  return u + '…';
}

/**
 * Dot plot with CI whiskers. rows: [{party, label, est, lo, hi, small, aria, tip}]
 * domain: [min, max] shared across panels.
 */
export function dotPlot(box, { rows, domain, dec, aria }) {
  const W = widthOf(box);
  // r.tag: short role tag ("Reg.") drawn in secondary ink left of the label.
  const tagW = (r) => (r.tag ? textW(r.tag, 11) + 8 : 0);
  const lw = Math.min(Math.max(...rows.map((r) => textW(r.label, 13.5) + tagW(r))) + 14, W * 0.4);
  const vw = Math.max(...rows.map((r) => textW(fmt(r.est, dec), 12.5))) + 14;
  const x0 = lw, x1 = W - vw, rowH = 30, top = 4;
  const H = top + rows.length * rowH + 26;
  const N = nice(domain[0], domain[1], Math.max(2, Math.floor((x1 - x0) / 70)));
  const X = (v) => x0 + ((v - N.lo) / (N.hi - N.lo)) * (x1 - x0);
  const svg = s('svg', { width: W, height: H, viewBox: `0 0 ${W} ${H}`, role: 'group', 'aria-label': aria });
  const yAxis = H - 22;
  for (const t of N.ticks) {
    svg.append(
      s('line', { class: 'grid-line', x1: X(t), x2: X(t), y1: top, y2: yAxis }),
      s('text', { class: 'tick', x: X(t), y: H - 6, 'text-anchor': 'middle', text: fmt(t, N.dec) }));
  }
  rows.forEach((r, i) => {
    const y = top + i * rowH + rowH / 2, c = color(r.party);
    const g = s('g', { class: 'mark', tabindex: 0, role: 'img', 'aria-label': r.aria },
      s('rect', { class: 'hit', x: 0, y: y - rowH / 2, width: W, height: rowH, rx: 4 }),
      s('text', { class: 'lbl', x: lw - 12, y: y + 4.5, 'text-anchor': 'end', text: truncate(r.label, lw - 14 - tagW(r), 13.5) }),
      r.tag ? s('text', { class: 'tag', x: lw - 12 - Math.min(textW(r.label, 13.5), lw - 14 - tagW(r)) - 6, y: y + 4, 'text-anchor': 'end', text: r.tag }) : null,
      s('line', { x1: X(r.lo), x2: X(r.hi), y1: y, y2: y, 'stroke-width': 2, 'stroke-linecap': 'round', style: { stroke: c } }),
      r.small
        ? s('circle', { cx: X(r.est), cy: y, r: 4.5, 'stroke-width': 2, style: { fill: 'var(--surface)', stroke: c } })
        : s('circle', { class: 'ring', cx: X(r.est), cy: y, r: 5, style: { fill: c } }),
      s('text', { class: 'val', x: W - 2, y: y + 4.5, 'text-anchor': 'end', text: fmt(r.est, dec) }));
    bindTip(g, r.tip);
    svg.append(g);
  });
  put(box, svg);
}

/**
 * Trend over Wahlperioden. wps: ordinal x; series: [{party, pts: Map(wp -> {est, lo, hi, small})}]
 * colTip(i) -> tooltip nodes for column i; colAria(i) -> string.
 */
export function trendChart(box, { wps, series, aria, colTip, colAria }) {
  const W = widthOf(box);
  const narrow = W < 560;
  const H = narrow ? 280 : 340;
  let vmin = Infinity, vmax = -Infinity;
  for (const se of series) for (const p of se.pts.values()) { vmin = Math.min(vmin, p.lo); vmax = Math.max(vmax, p.hi); }
  if (!isFinite(vmin)) { put(box, h('p', { class: 'note', text: 'Keine Daten für diese Auswahl.' })); return; }
  const N = nice(vmin, vmax, narrow ? 4 : 6);
  const labW = Math.max(0, ...series.map((se) => textW(short(se.party), 13.5))) + 14;
  const tickW = Math.max(...N.ticks.map((t) => textW(fmt(t, N.dec), 12))) + 10;
  const m = { l: tickW, r: Math.max(8, labW - 20), t: 10, b: 30 };
  const n = wps.length, step = (W - m.l - m.r) / n;
  const X = (i) => m.l + step * (i + 0.5);
  const Y = (v) => m.t + ((N.hi - v) / (N.hi - N.lo)) * (H - m.t - m.b);
  const svg = s('svg', { width: W, height: H, viewBox: `0 0 ${W} ${H}`, role: 'group', 'aria-label': aria });
  for (const t of N.ticks) {
    svg.append(
      s('line', { class: 'grid-line', x1: m.l, x2: W - m.r + 6, y1: Y(t), y2: Y(t) }),
      s('text', { class: 'tick', x: m.l - 8, y: Y(t) + 4, 'text-anchor': 'end', text: fmt(t, N.dec) }));
  }
  // Many WPs: drop the " WP" suffix and thin labels so they never collide.
  const longLab = step >= 52, every = longLab ? 1 : Math.max(1, Math.ceil(26 / step));
  wps.forEach((wp, i) => { if (i % every === 0) svg.append(s('text', { class: 'tick', x: X(i), y: H - 8, 'text-anchor': 'middle', text: longLab ? `${wp}. WP` : `${wp}.` })); });
  const cross = s('line', { class: 'crosshair', y1: m.t, y2: H - m.b, x1: 0, x2: 0, visibility: 'hidden' });
  svg.append(cross);

  const bands = s('g'), lines = s('g'), dots = s('g'), labels = s('g');
  const ends = [];
  for (const se of series) {
    const c = color(se.party);
    // split into runs of consecutive selected WPs with data (absent WP -> gap)
    const runs = []; let cur = [];
    wps.forEach((wp, i) => {
      const p = se.pts.get(wp);
      if (p) cur.push([i, p]); else if (cur.length) { runs.push(cur); cur = []; }
    });
    if (cur.length) runs.push(cur);
    for (const run of runs) {
      if (run.length > 1) {
        const up = run.map(([i, p]) => `${X(i)},${Y(p.hi)}`), dn = run.slice().reverse().map(([i, p]) => `${X(i)},${Y(p.lo)}`);
        bands.append(s('polygon', { points: up.concat(dn).join(' '), style: { fill: c, 'fill-opacity': 0.1 } }));
        lines.append(s('polyline', { points: run.map(([i, p]) => `${X(i)},${Y(p.est)}`).join(' '), fill: 'none', 'stroke-width': 2, 'stroke-linejoin': 'round', 'stroke-linecap': 'round', style: { stroke: c } }));
      } else {
        const [i, p] = run[0];
        lines.append(s('line', { x1: X(i), x2: X(i), y1: Y(p.lo), y2: Y(p.hi), 'stroke-width': 2, 'stroke-linecap': 'round', style: { stroke: c, 'stroke-opacity': 0.45 } }));
      }
      for (const [i, p] of run) {
        dots.append(p.small
          ? s('circle', { cx: X(i), cy: Y(p.est), r: 4, 'stroke-width': 2, style: { fill: 'var(--surface)', stroke: c } })
          : s('circle', { class: 'ring', cx: X(i), cy: Y(p.est), r: 4.5, style: { fill: c } }));
      }
    }
    const last = runs.length ? runs[runs.length - 1].slice(-1)[0] : null;
    if (last) ends.push({ party: se.party, i: last[0], y0: Y(last[1].est) });
  }
  // direct end labels: per column, spread apart with leader lines when displaced
  const byCol = new Map();
  for (const e of ends) { if (!byCol.has(e.i)) byCol.set(e.i, []); byCol.get(e.i).push(e); }
  // last column first; labels in earlier columns that would collide with a placed label are
  // dropped (legend + tooltip carry them) instead of being stacked away from their line.
  const placed = [];
  const hits = (b) => placed.some((p) => b.x < p.x + p.w && p.x < b.x + b.w && b.y < p.y + p.h && p.y < b.y + b.h);
  for (const [i, col] of [...byCol].sort((a, b) => b[0] - a[0])) {
    col.sort((a, b) => a.y0 - b.y0);
    col.forEach((e, k) => { e.y = k ? Math.max(e.y0, col[k - 1].y + 15) : Math.max(e.y0, m.t + 4); });
    const bottom = H - m.b - 2;
    for (let k = col.length - 1; k >= 0; k--) {
      const lim = k === col.length - 1 ? bottom : col[k + 1].y - 15;
      if (col[k].y > lim) col[k].y = lim;
    }
    for (const e of col) {
      const x = X(i) + 10, box = { x: x - 2, y: e.y - 8, w: textW(short(e.party), 13.5) + 4, h: 16 };
      if (i !== n - 1 && hits(box)) continue;
      placed.push(box);
      if (Math.abs(e.y - e.y0) > 3) labels.append(s('line', { class: 'leader', x1: X(i) + 5, y1: e.y0, x2: x - 2, y2: e.y }));
      labels.append(s('text', { class: 'lbl halo', x, y: e.y + 4.5, text: short(e.party) }));
    }
  }
  svg.append(bands, lines, dots, labels);
  // hover / focus columns (crosshair snaps to the WP)
  wps.forEach((wp, i) => {
    const r = s('rect', { class: 'col-hit', x: X(i) - step / 2, y: m.t, width: step, height: H - m.t - m.b, tabindex: 0, role: 'img', 'aria-label': colAria(i) });
    const on = (e) => { cross.setAttribute('x1', X(i)); cross.setAttribute('x2', X(i)); cross.setAttribute('visibility', 'visible'); showTip(colTip(i), e && e.clientX ? e : r); };
    const off = () => { cross.setAttribute('visibility', 'hidden'); hideTip(); };
    r.addEventListener('pointermove', on); r.addEventListener('pointerleave', off);
    r.addEventListener('focus', () => on(null)); r.addEventListener('blur', off);
    svg.append(r);
  });
  put(box, svg);
}

/** Horizontal bars. items: [{label, v, aria, tip, c?}] (c overrides the bar colour), max shared across columns. */
export function bars(box, { items, max, c, dec, aria }) {
  const W = widthOf(box);
  const valW = textW(fmt(max, dec), 12.5) + 10;
  const lw = Math.min(Math.max(...items.map((it) => textW(it.label, 13.5))) + 12, W * 0.45);
  const rowH = 26, bh = 16, H = items.length * rowH + 2;
  const span = W - lw - valW;
  const svg = s('svg', { width: W, height: H, viewBox: `0 0 ${W} ${H}`, role: 'group', 'aria-label': aria });
  items.forEach((it, k) => {
    const y = k * rowH + 1, w = Math.max(1, (it.v / max) * span), r = Math.min(4, w / 2, bh / 2);
    const by = y + (rowH - bh) / 2;
    const d = `M${lw},${by}h${w - r}a${r},${r} 0 0 1 ${r},${r}v${bh - 2 * r}a${r},${r} 0 0 1 ${-r},${r}h${-(w - r)}z`;
    const g = s('g', { class: 'mark', tabindex: 0, role: 'img', 'aria-label': it.aria },
      s('rect', { class: 'hit', x: 0, y, width: W, height: rowH, rx: 4 }),
      s('text', { class: 'lbl', x: lw - 10, y: y + rowH / 2 + 4.5, 'text-anchor': 'end', text: truncate(it.label, lw - 12, 13.5) }),
      s('path', { d, style: { fill: it.c || c } }),
      s('text', { class: 'val', x: lw + w + 6, y: y + rowH / 2 + 4.5, text: fmt(it.v, dec) }));
    bindTip(g, it.tip);
    svg.append(g);
  });
  put(box, svg);
}

/** Sequential single-hue heatmap. get(r, c) -> {v, aria, tip}; bins via sqrt scale on [0, max]. */
export const binOf = (v, max) => (v <= 0 || !max ? 0 : Math.min(7, Math.floor(Math.sqrt(v / max) * 8)));
export function heatmap(box, { rows, cols, get, max, aria }) {
  const W = widthOf(box);
  const rl = Math.max(...rows.map((p) => textW(short(p), 13.5))) + 12;
  const colLabW = Math.max(...cols.map((p) => textW(short(p), 12.5)));
  let cw = Math.min(104, (W - rl) / cols.length);
  const rotate = colLabW > cw - 6;
  if (rotate) cw = Math.min(104, (W - rl - Math.max(0, colLabW * 0.77 - cw / 2)) / cols.length);
  const ch = Math.max(30, Math.min(40, cw * 0.7));
  const head = rotate ? colLabW * 0.64 + 14 : 24;
  const SW = rl + cw * cols.length, SH = head + ch * rows.length;
  const svg = s('svg', { width: SW, height: SH, viewBox: `0 0 ${SW} ${SH}`, role: 'group', 'aria-label': aria });
  cols.forEach((p, j) => {
    const x = rl + cw * (j + 0.5);
    svg.append(rotate
      ? s('text', { class: 'tick', x, y: head - 6, transform: `rotate(-40 ${x} ${head - 6})`, text: short(p) })
      : s('text', { class: 'tick', x, y: head - 8, 'text-anchor': 'middle', text: short(p) }));
  });
  rows.forEach((rp, i) => {
    const y = head + ch * i;
    svg.append(s('text', { class: 'lbl', x: rl - 10, y: y + ch / 2 + 4.5, 'text-anchor': 'end', text: short(rp) }));
    cols.forEach((cp, j) => {
      const x = rl + cw * j, d = get(rp, cp);
      if (d.v == null) { // no data: empty cell
        svg.append(s('rect', { class: 'c', x: x + 1, y: y + 1, width: cw - 2, height: ch - 2, rx: 2, style: { fill: 'var(--surface-alt)' } }));
        return;
      }
      const b = binOf(d.v, max);
      const label = d.v < 10 ? fmt(d.v, 1) : fmt(d.v, 0);
      const fs = cw < 34 ? 10.5 : 12;
      const g = s('g', { class: 'cell', tabindex: 0, role: 'img', 'aria-label': d.aria },
        s('rect', { class: 'c', x: x + 1, y: y + 1, width: cw - 2, height: ch - 2, rx: 2, style: { fill: `var(--seq-${b})` } }),
        textW(label, fs) < cw - 6
          ? s('text', { x: x + cw / 2, y: y + ch / 2 + fs * 0.36, 'text-anchor': 'middle', style: { fill: `var(--seq-ink-${b})`, 'font-size': fs + 'px' }, text: label })
          : null);
      bindTip(g, d.tip);
      svg.append(g);
    });
  });
  put(box, svg);
}
