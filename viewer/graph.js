/* MemoryGraph: a dependency-free perspective star chart for a personal memory dashboard. */
(() => {
  'use strict';

  const TAU = Math.PI * 2;
  const DEG = Math.PI / 180;
  const COLORS = {
    memory: [97, 230, 205],
    type: [172, 147, 255],
    tag: [110, 170, 255],
    author: [255, 174, 103]
  };
  const INK = [11, 17, 28];
  const WHITE = [255, 255, 255];
  const SAFE_TOP = 55;
  const SAFE_BOTTOM = 55;
  const REVEAL_MS = 1800;
  const GROW_MS = 900;
  const DEPTH_STRETCH = 0.85;
  const HOME = Object.freeze({ yaw: 0, pitch: 0.24, dist: 3.4, x: 0, y: 0, z: 0 });
  const HUB_SIZE = { type: 0.42, author: 0.38, tag: 0.3 };
  const HUB_RANK = { type: 500, author: 480, tag: 300 };
  const FONT = 'ui-sans-serif, -apple-system, BlinkMacSystemFont, "Segoe UI", Inter, sans-serif';
  const INTERNAL_TAG = /^(?:sid-|progress-|fact-|(?:rolling-summary|history-import|selected-fact|zam-auto-v1|explicit-reversal)$)/i;

  const clamp = (v, lo = 0, hi = 1) => Math.min(hi, Math.max(lo, v));
  const lerp = (a, b, t) => a + (b - a) * t;
  const easeOut = t => 1 - (1 - t) ** 3;
  const easeInOut = t => (t < 0.5 ? 4 * t ** 3 : 1 - (2 - 2 * t) ** 3 / 2);
  const wrapAngle = a => a - TAU * Math.round(a / TAU);
  const mix = (a, b, t) => a.map((v, i) => Math.round(lerp(v, b[i], t)));
  const rgba = (c, a = 1) => `rgba(${c[0]},${c[1]},${c[2]},${a})`;
  const tidy = v => String(v ?? '').replace(/\s+/g, ' ').trim();

  // Frozen palettes shared by every chart; each instance only points at the one it is showing.
  const perKind = make => Object.freeze(Object.fromEntries(Object.keys(COLORS).map(kind => [kind, make(kind)])));
  const PASTEL = perKind(kind => rgba(mix(COLORS[kind], WHITE, 0.55)));
  const NIGHT = Object.freeze({
    name: 'night', colors: COLORS, halos: COLORS, ink: INK,
    css: perKind(kind => rgba(COLORS[kind])), label: PASTEL, line: PASTEL, back: perKind(() => rgba(INK)),
    selected: '#f3fffc', outline: rgba(INK, 0.88),
    dust: '#cfe3ff', dustAlpha: 0.36, orbit: '#9fc0ee', orbitAlpha: 0.36, hubOrbitAlpha: 0.42,
    glow: 'lighter', aura: [0.62, 0.3, 0.09], halo: 0.52, sky: [0.11, 0.06], shade: 0, pearl: null,
    core: 0.72, rim: [0.5, 0.74], rimLight: 0.75, bounce: 0.32,
    thread: [0.34, 0.0006, 0.1, 0.3], hair: 0.8, beam: 0.09, strand: 0.24,
    nodeEm: 0, nodeLight: 0, labelEm: 0.6, labelLight: 0.5
  });

  // Daylight: deep jewel tones, navy type and pastel halos. Additive glow would wash out on a pale sky.
  const DAY_INK = [12, 30, 66], DAY_NAVY = [18, 38, 74], DAY_MIST = [232, 241, 252];
  const DAY_COLORS = {
    memory: [4, 130, 117],
    type: [108, 74, 220],
    tag: [37, 108, 216],
    author: [200, 92, 16]
  };
  const DAY_HALOS = {
    memory: [58, 201, 180],
    type: [150, 124, 255],
    tag: [96, 162, 255],
    author: [255, 163, 92]
  };
  const DAY = Object.freeze({
    name: 'day', colors: DAY_COLORS, halos: DAY_HALOS, ink: DAY_INK,
    css: perKind(kind => rgba(DAY_COLORS[kind])),
    label: perKind(kind => rgba(mix(DAY_NAVY, DAY_COLORS[kind], 0.14))),
    line: perKind(kind => rgba(mix(DAY_COLORS[kind], DAY_INK, 0.1))),
    back: perKind(kind => rgba(mix(DAY_COLORS[kind], DAY_MIST, 0.5))),
    selected: '#071a38', outline: 'rgba(247,251,255,0.9)',
    dust: '#6d91c6', dustAlpha: 0.34, orbit: '#4f76b3', orbitAlpha: 0.42, hubOrbitAlpha: 0.5,
    glow: 'source-over', aura: [0.72, 0.46, 0.16], halo: 0.86, sky: [0.13, 0.09], shade: 0.55, pearl: '#ffffff',
    core: 0.18, rim: [0.24, 0.46], rimLight: 0.34, bounce: 0.2,
    thread: [0.62, 0.0009, 0.24, 0.55], hair: 0.95, beam: 0.14, strand: 0.36,
    nodeEm: 0.5, nodeLight: 0.6, labelEm: 0.84, labelLight: 0.78
  });

  // Stable hash in [0, 1): the same memories always produce the same chart.
  function rand(text) {
    let h = 2166136261;
    for (let i = 0; i < text.length; i++) h = Math.imul(h ^ text.charCodeAt(i), 16777619);
    h = Math.imul(h ^ (h >>> 15), 2246822507);
    return ((h ^ (h >>> 13)) >>> 0) / 4294967296;
  }

  function rotate([x, y, z], yaw, pitch) {
    const cy = Math.cos(yaw), sy = Math.sin(yaw), cp = Math.cos(pitch), sp = Math.sin(pitch);
    const x1 = x * cy + z * sy, z1 = z * cy - x * sy;
    return [x1, y * cp - z1 * sp, y * sp + z1 * cp];
  }

  /* ---------- Model ---------- */

  function visibleTags(tags) {
    const list = Array.isArray(tags) ? tags : String(tags ?? '').split(',');
    const clean = list.map(t => tidy(t).replace(/^#+/, '')).filter(t => t && !INTERNAL_TAG.test(t));
    return [...new Set(clean)];
  }

  // Small sets show every tag. Larger sets favour shared tags, which carry the structure.
  function chooseTags(tagLists, total) {
    const counts = new Map();
    tagLists.flat().forEach(t => counts.set(t, (counts.get(t) || 0) + 1));
    const ranked = [...counts].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1));
    if (total === 1) return new Set(ranked.slice(0, 8).map(t => t[0]));
    if (total < 5) return new Set(ranked.slice(0, 12).map(t => t[0]));
    const shared = ranked.filter(t => t[1] > 1).length;
    const cap = Math.min(20, Math.round(8 + total / 8));
    return new Set(ranked.slice(0, clamp(shared, 6, cap)).map(t => t[0]));
  }

  function hubLabel(kind, value) {
    if (kind === 'tag') return `#${value}`;
    if (kind === 'author') return value;
    const words = value.replace(/[_-]+/g, ' ').trim();
    return words.charAt(0).toUpperCase() + words.slice(1);
  }

  function makeNode(kind, value, label) {
    return {
      key: `${kind}:${value}`, kind, value, label: label.slice(0, 180), title: label, detail: '',
      count: 0, near: new Set(), importance: 0.5, base: [0, 0, 0],
      x: null, y: 0, z: 0, tx: 0, ty: 0, tz: 0, px: 0, py: 0, pz: 0,
      sx: 0, sy: 0, depth: 0, scale: 1, fade: 1, light: 1, size: 8, r: 8,
      start: 0, from: 0, gr: 0, em: 0.9, sel: 0, la: 0, ox: 0, oy: 0, side: -1, box: null, text: null
    };
  }

  function makeRing(r, tilt, roll, dots = 132, hub = null) {
    const ring = { r, tilt, roll, hub, points: [] };
    for (let i = 0; i < dots; i++) ring.points.push(ringPoint(ring, i / dots * TAU));
    return ring;
  }

  function ringPoint({ r, tilt, roll }, angle) {
    const x = Math.cos(angle) * r, s = Math.sin(angle) * r;
    const y = -s * Math.sin(tilt), c = Math.cos(roll), n = Math.sin(roll);
    return [x * c - y * n, x * n + y * c, s * Math.cos(tilt)];
  }

  // Rolling summaries chart as sessions; their stored type stays untouched for editing.
  const isSession = record => !record.chat && !!record.tags?.includes('rolling-summary');

  function buildModel(records) {
    const memories = [], links = [], hubMap = new Map();
    const peak = Math.max(1, ...records.map(r => Number(r.importance) || 0));
    const tagLists = records.map(r => visibleTags(r.tags));
    const chosen = chooseTags(tagLists, records.length);
    const chats = records.some(r => r.chat);
    const [one, many] = chats ? ['conversation', 'conversations']
      : records.length && records.every(isSession) ? ['session', 'sessions'] : ['memory', 'memories'];

    records.forEach((record, i) => {
      const memory = makeNode('memory', String(record.id), tidy(record.title) || 'Untitled memory');
      const original = record.tags?.includes('history-import') && /^(\d{4})-(\d\d)-(\d\d) · /.exec(memory.label);
      if (original) memory.label = memory.label.slice(original[0].length);
      const session = isSession(record);
      const type = session ? 'session' : tidy(record.type), author = tidy(record.author), seconds = Number(record.updated_at);
      // Imported summaries carry the session's own date in the title; updated_at is the import time.
      const date = session && original ? new Date(+original[1], original[2] - 1, +original[3])
        : seconds > 0 ? new Date(seconds * 1000) : null;
      const day = date && !isNaN(date)
        ? date.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' }) : '';
      if (session) memory.label = ['Session', day, memory.label].filter(Boolean).join(' · ').slice(0, 180);
      memory.id = record.id;
      memory.importance = record.importance == null ? 0.5 : clamp((Number(record.importance) || 0) / peak);
      memory.detail = [
        type && hubLabel('type', type),
        author,
        record.chat ? tagLists[i].join(', ') : day
      ].filter(Boolean).join(' · ');
      memories.push(memory);

      const attach = (kind, value) => {
        if (!value) return;
        const key = `${kind}:${value}`;
        if (!hubMap.has(key)) hubMap.set(key, makeNode(kind, value, chats && kind === 'tag' ? value : hubLabel(kind, value)));
        const hub = hubMap.get(key);
        hub.count++;
        hub.near.add(memory);
        memory.near.add(hub);
        links.push({ memory, hub, seed: rand(memory.key + key), hot: false, heat: 0, cx: 0, cy: 0, cz: 0, mx: 0, my: 0 });
      };
      attach('type', type);
      attach('author', author);
      tagLists[i].filter(t => chosen.has(t)).forEach(t => attach('tag', t));
    });

    const hubs = [...hubMap.values()];
    hubs.forEach(hub => {
      const kind = chats && { author: 'Agent', tag: 'Model' }[hub.kind]
        || hub.kind.charAt(0).toUpperCase() + hub.kind.slice(1);
      hub.detail = `${kind} · ${hub.count} ${hub.count === 1 ? one : many}`;
    });
    const nodes = [...memories, ...hubs];
    const rings = memories.length === 1 ? soloLayout(hubs) : clusterLayout(nodes, links);
    return { nodes, links, memories, rings };
  }

  // One memory: the jewel sits at the origin and its facets ride two inclined orbits.
  function soloLayout(hubs) {
    const rings = [makeRing(1, 0.74, -0.1), makeRing(0.93, 0.78, 0.08)];
    const tags = hubs.filter(h => h.kind === 'tag');
    if (tags.length > 4) rings.push(makeRing(1.2, 0.72, 0.02));
    const start = tags.length === 2 ? 222 : 196, span = tags.length === 2 ? 96 : 148;
    for (const hub of hubs) {
      if (hub.kind === 'type') hub.base = ringPoint(rings[0], 44 * DEG);
      else if (hub.kind === 'author') hub.base = ringPoint(rings[0], 142 * DEG);
      else {
        const i = tags.indexOf(hub);
        const angle = tags.length === 1 ? 270 : start + span * i / (tags.length - 1);
        hub.base = ringPoint(rings[tags.length > 4 && i % 2 ? 2 : 1], angle * DEG);
      }
    }
    return rings;
  }

  // Many memories: a small deterministic force layout gathers records around shared hubs.
  function clusterLayout(nodes, links) {
    const rings = [makeRing(1.08, 0.08, 0.05), makeRing(0.7, 0.5, -0.35), makeRing(1.18, 1.1, 0.5)];
    if (!nodes.length) return rings;

    const n = nodes.length, at = new Map(nodes.map((node, i) => [node, i]));
    let P = nodes.map(node => [0, 1, 2].map(axis => (rand(node.key + axis) - 0.5) * 0.9));
    const types = nodes.filter(node => node.kind === 'type');
    types.forEach((hub, i) => {
      const y = 1 - 2 * (i + 0.5) / types.length, r = Math.sqrt(1 - y * y), a = i * 2.399963;
      P[at.get(hub)] = [Math.cos(a) * r * 1.6, y * 1.2, Math.sin(a) * r * 1.6];
    });
    const edges = links.map(l => ({ m: at.get(l.memory), h: at.get(l.hub), kind: l.hub.kind, count: l.hub.count }));
    for (const e of edges) if (e.kind === 'type') for (let k = 0; k < 3; k++) P[e.m][k] += P[e.h][k];
    for (const e of edges) if (e.kind === 'tag') for (let k = 0; k < 3; k++) P[e.h][k] += P[e.m][k] / e.count;

    const V = P.map(() => [0, 0, 0]);
    const weight = nodes.map(node => (node.kind === 'memory' ? 1 : 1.6));
    const spring = { type: [0.36, 0.09], tag: [0.5, 0.045], author: [0.85, 0.012] };
    const STEPS = 220;
    for (let step = 0; step < STEPS; step++) {
      const F = P.map(p => p.map(v => -0.02 * v));
      for (let i = 1; i < n; i++) {
        for (let j = 0; j < i; j++) {
          const dx = P[i][0] - P[j][0], dy = P[i][1] - P[j][1], dz = P[i][2] - P[j][2];
          const push = 0.0022 * weight[i] * weight[j] / (dx * dx + dy * dy + dz * dz + 0.004);
          F[i][0] += dx * push; F[i][1] += dy * push; F[i][2] += dz * push;
          F[j][0] -= dx * push; F[j][1] -= dy * push; F[j][2] -= dz * push;
        }
      }
      for (const e of edges) {
        const d = [0, 1, 2].map(k => P[e.h][k] - P[e.m][k]);
        const len = Math.hypot(...d) || 1e-3, [rest, stiffness] = spring[e.kind];
        const pull = stiffness * (len - rest) / len;
        for (let k = 0; k < 3; k++) {
          F[e.m][k] += d[k] * pull;
          F[e.h][k] -= d[k] * pull / e.count;
        }
      }
      const limit = 0.16 * (1 - step / STEPS) + 0.004;
      for (let i = 0; i < n; i++) {
        for (let k = 0; k < 3; k++) {
          V[i][k] = clamp((V[i][k] + F[i][k]) * 0.72, -limit, limit);
          P[i][k] += V[i][k];
        }
      }
    }

    // Open on the least crowded viewing angle.
    let best = P, bestScore = Infinity;
    for (let i = 0; i < 24; i++) {
      const Q = P.map(p => rotate(p, (i % 12) / 12 * Math.PI, i < 12 ? 0 : 1.1));
      let score = 0;
      for (let a = 1; a < n; a++) {
        for (let b = 0; b < a; b++) {
          const gap = Math.hypot(Q[a][0] - Q[b][0], (Q[a][1] - Q[b][1]) * 1.5);
          score += weight[a] * weight[b] * Math.max(0, 0.5 - gap) ** 2;
        }
      }
      if (score < bestScore) { bestScore = score; best = Q; }
    }
    P = best;

    const half = [0, 1, 2].map(k => {
      const values = P.map(p => p[k]), lo = Math.min(...values), hi = Math.max(...values);
      P.forEach(p => { p[k] -= (lo + hi) / 2; });
      return Math.max(1e-6, (hi - lo) / 2);
    });
    const widest = Math.max(...half);
    P.forEach(p => { for (let k = 0; k < 3; k++) p[k] /= lerp(widest, half[k], 0.65); });

    // Ease apart anything that would overlap in the opening view.
    const spacing = clamp(1.25 / Math.sqrt(n), 0.11, 0.42);
    for (let pass = 0; pass < 60; pass++) {
      for (let i = 1; i < n; i++) {
        for (let j = 0; j < i; j++) {
          const want = spacing * (weight[i] > 1 && weight[j] > 1 ? 1.3 : 1);
          let dx = P[i][0] - P[j][0], dy = P[i][1] - P[j][1], d = Math.hypot(dx, dy);
          if (d >= want) continue;
          if (d < 1e-4) {
            const a = rand(nodes[i].key + nodes[j].key) * TAU;
            dx = Math.cos(a); dy = Math.sin(a); d = 1;
            P[i][0] += dx * 0.01; P[i][1] += dy * 0.01;
            continue;
          }
          const shift = (want - d) / d * 0.25;
          P[i][0] += dx * shift; P[i][1] += dy * shift;
          P[j][0] -= dx * shift; P[j][1] -= dy * shift;
        }
      }
    }
    nodes.forEach((node, i) => { node.base = P[i]; });

    types.slice().sort((a, b) => b.count - a.count).slice(0, 5).forEach(hub => {
      let sum = 0;
      hub.near.forEach(m => { sum += Math.hypot(...m.base.map((v, k) => v - hub.base[k])); });
      const r = clamp(sum / hub.count, 0.14, 0.42);
      rings.push(makeRing(r, 0.25 + rand(hub.key) * 0.7, (rand(`${hub.key}~`) - 0.5) * 0.9, 54, hub));
    });
    return rings;
  }

  /* ---------- Painting ---------- */

  function paint(g, theme, kind, name, x, y, r) {
    const color = (kind === 'halo' ? theme.halos : theme.colors)[name];
    const light = mix(color, WHITE, 0.72);
    const fill = (x0, y0, r0, x1, y1, r1, stops) => {
      const grad = g.createRadialGradient(x + x0 * r, y + y0 * r, r0 * r, x + x1 * r, y + y1 * r, r1 * r);
      stops.forEach(([stop, c, a]) => grad.addColorStop(stop, rgba(c, a)));
      g.fillStyle = grad;
      g.fillRect(x - r, y - r, r * 2, r * 2);
    };
    if (kind === 'halo') {
      const [core, middle, edge] = theme.aura;
      fill(0, 0, 0, 0, 0, 1, [[0, color, core], [0.22, color, middle], [0.5, color, edge], [1, color, 0]]);
      return;
    }
    if (kind === 'shade') {
      const { ink } = theme;
      fill(0, 0, 0, 0, 0, 1, [[0, ink, 0.5], [0.45, ink, 0.26], [0.75, ink, 0.07], [1, ink, 0]]);
      return;
    }
    if (kind === 'soft') {
      fill(0, 0, 0, 0, 0, 1, [[0, mix(color, WHITE, theme.core), 0.95], [0.3, color, 0.8], [0.68, color, 0.28], [1, color, 0]]);
      return;
    }

    g.save();
    g.beginPath();
    g.arc(x, y, r * 0.97, 0, TAU);
    g.clip();
    fill(-0.3, -0.36, 0.02, 0, 0, 1, [
      [0, light, 1], [0.24, mix(color, WHITE, 0.3), 1], [0.55, color, 1],
      [0.84, mix(color, theme.ink, theme.rim[0]), 1], [1, mix(color, theme.ink, theme.rim[1]), 1]
    ]);
    if (kind === 'gem') {
      const point = (i, d) => [x + Math.cos(i * TAU / 16 + 0.2) * r * d, y + Math.sin(i * TAU / 16 + 0.2) * r * d];
      g.strokeStyle = rgba(light, 0.2);
      g.lineWidth = Math.max(0.5, r * 0.012);
      for (let i = 0; i < 16; i += 2) {
        const facets = [
          [i + 1, point(i, 0.54), point(i + 2, 0.54), point(i + 1, 1)],
          [i, point(i, 0.54), point(i - 1, 1), point(i + 1, 1)]
        ];
        for (const [direction, a, b, c] of facets) {
          const shine = Math.cos(direction * TAU / 16 + 0.2 + 2.35);
          g.beginPath();
          g.moveTo(...a); g.lineTo(...b); g.lineTo(...c); g.closePath();
          g.fillStyle = shine > 0 ? rgba(WHITE, shine * 0.22) : rgba(theme.ink, -shine * 0.24);
          g.fill();
          g.stroke();
        }
      }
    }
    fill(-0.16, -0.2, 0.78, -0.1, -0.12, 1.2, [[0, color, 0], [1, light, theme.rimLight]]);
    fill(0, 0.05, 0, 0, 0.05, 0.6, [[0, WHITE, theme.bounce], [1, color, 0]]);
    fill(-0.34, -0.4, 0, -0.34, -0.4, 0.3, [[0, WHITE, 1], [0.3, WHITE, 0.8], [1, WHITE, 0]]);
    g.restore();
  }

  function wrapText(g, text, max, count) {
    const words = text.split(' '), lines = [];
    while (words.length && lines.length < count) {
      let line = words.shift();
      while (words.length && g.measureText(`${line} ${words[0]}`).width <= max) line += ` ${words.shift()}`;
      lines.push(line);
    }
    return lines.map((line, i) => {
      const truncated = i === lines.length - 1 && words.length > 0;
      if (!truncated && g.measureText(line).width <= max) return line;
      const chars = [...line];
      while (chars.length > 1 && g.measureText(`${chars.join('')}…`).width > max) chars.pop();
      return `${chars.join('').trimEnd()}…`;
    });
  }

  /* ---------- Engine ---------- */

  window.MemoryGraph = class MemoryGraph {
    constructor(canvas, callbacks) {
      this.canvas = canvas;
      this.ctx = canvas.getContext('2d');
      this.callbacks = callbacks || {};
      this.theme = document.documentElement.dataset.theme === 'light' ? DAY : NIGHT;
      this.cam = { ...HOME };
      this.trig = { cy: 1, sy: 0, cp: 1, sp: 0 };
      this.velocity = { yaw: 0, pitch: 0 };
      this.nodes = []; this.links = []; this.memories = [];
      this.rings = clusterLayout([], []);
      this.byKey = new Map(); this.sprites = new Map(); this.pointers = new Map();
      this.hot = new Set();
      this.selected = this.pinned = this.hover = null;
      this.selectedId = this.focused = this.tween = this.zoomGoal = this.drag = this.pointer = null;
      this.w = this.h = this.raf = this.last = this.clock = this.energy = this.revealEnd = 0;
      this.f = this.fGoal = 600;
      this.dpr = this.sx = this.sy = 1;
      this.spinning = this.revealed = this.nudged = this.busy = this.solo = this.destroyed = false;
      this.signature = '';
      this.approach = false;
      this.dust = Array.from({ length: 120 }, (_, i) => {
        const a = rand(`a${i}`) * TAU, v = rand(`v${i}`) * 2 - 1, r = 1.3 + rand(`r${i}`) * 1.9;
        const flat = Math.sqrt(1 - v * v) * r;
        return { x: Math.cos(a) * flat, y: v * r * 0.8, z: Math.sin(a) * flat, s: 0.7 + rand(`s${i}`) * 0.9 };
      });

      Object.assign(canvas.style, {
        position: 'absolute', inset: '0', width: '100%', height: '100%',
        display: 'block', touchAction: 'none', cursor: 'grab', outlineOffset: '-3px'
      });
      if (!canvas.hasAttribute('tabindex')) canvas.tabIndex = 0;
      if (!canvas.hasAttribute('aria-label')) canvas.setAttribute('aria-label', 'Interactive 3D memory graph');

      this._listen();
      this.observer = new ResizeObserver(entries => {
        const box = entries[entries.length - 1].contentRect;
        this._resize(box.width, box.height);
        this._approach();
      });
      this.observer.observe(canvas);
    }

    /* ----- Public API ----- */

    // approach: open on the selected node instead of the overview.
    setData(records, selectedId = null, approach = false) {
      if (this.destroyed) return;
      const unique = new Map();
      (Array.isArray(records) ? records : []).forEach(r => {
        if (r && r.id != null && !unique.has(String(r.id))) unique.set(String(r.id), r);
      });
      const list = [...unique.values()].slice(0, 100)
        .sort((a, b) => (String(a.id) < String(b.id) ? -1 : 1));
      const signature = JSON.stringify(list.map(r =>
        [r.id, r.title, r.type, r.author, r.updated_at, r.tags, r.importance]));
      const selectionChanged = String(selectedId) !== String(this.selectedId);
      const dataChanged = signature !== this.signature;
      const opening = !this.revealed && list.length > 0;
      const previous = this.byKey;

      if (dataChanged) {
        this.signature = signature;
        Object.assign(this, buildModel(list));
        this.solo = this.memories.length === 1;
        this.byKey = new Map(this.nodes.map(node => [node.key, node]));
        this.pinned = this.pinned && this.byKey.get(this.pinned.key) || null;
        if (this.hover) this._setHover(null);
      }
      this.selected = selectedId == null ? null : this.byKey.get(`memory:${selectedId}`) || null;
      this.selectedId = this.selected ? selectedId : null;
      if (selectionChanged) this.pinned = null;

      if (dataChanged) {
        for (const node of this.nodes) {
          const old = previous.get(node.key);
          if (old) {
            for (const k of ['x', 'y', 'z', 'start', 'from', 'gr', 'em', 'sel', 'la', 'ox', 'oy', 'side']) node[k] = old[k];
          } else if (this.reduced) {
            node.start = -Infinity;
          } else {
            const lead = this.solo || node === this.selected;
            const delay = node.kind === 'memory' ? (lead ? 0 : 0.08 + 0.3 * rand(node.key)) : 0.2 + 0.26 * rand(node.key);
            node.start = this.clock + (opening ? delay * REVEAL_MS : 0);
            node.from = opening ? 0 : 0.8;
          }
        }
        if (this.w) this._arrange(false);
      }
      this._refreshFocus();

      if (opening) {
        this.revealed = true;
        this.revealEnd = this.clock + (this.reduced ? 0 : REVEAL_MS);
        if (!this.reduced) {
          Object.assign(this.cam, HOME, { yaw: -0.85, pitch: 0.62, dist: 5.2 });
          this._moveTo(HOME, REVEAL_MS, easeOut);
        }
        this.approach = !!approach && !!this.selected;
        this._approach();
      } else if (selectionChanged && this.selected) {
        this._focus(this.selected);
      } else if (dataChanged && this.focused) {
        const old = previous.get(this.focused), next = this.byKey.get(this.focused);
        if (!next) this.reset();
        else if (old && Math.hypot(next.tx - old.tx, next.ty - old.ty, next.tz - old.tz) > 0.02) this._focus(next);
      }
      this._wake();
    }

    select(id) {
      if (this.destroyed) return;
      this.selected = id == null ? null : this.byKey.get(`memory:${id}`) || null;
      this.selectedId = this.selected ? id : null;
      this.pinned = null;
      this._refreshFocus();
      if (!this.selected) this.focused = null;
      if (this.selected && this.clock >= this.revealEnd) this._focus(this.selected);
      this._wake();
    }

    // factor > 1 moves closer, factor < 1 moves away.
    zoom(factor) {
      if (!(factor > 0) || this.destroyed) return;
      const current = this.zoomGoal ?? this.tween?.to.dist ?? this.cam.dist;
      const goal = clamp(current / factor, HOME.dist * 0.3, HOME.dist * 2.2);
      this._release('dist');
      if (this.reduced) this.cam.dist = goal;
      else this.zoomGoal = goal;
      this._wake();
    }

    reset() {
      if (this.destroyed) return;
      this.focused = this.pinned = null;
      this._refreshFocus();
      this._moveTo(HOME);
    }

    // Swap this chart's palette and repaint at once, even while the frame loop is asleep.
    setTheme(light) {
      const theme = light ? DAY : NIGHT;
      if (this.destroyed || theme === this.theme) return;
      this.theme = theme;
      this._draw(Infinity);
    }

    spin(on) {
      this.spinning = !!on;
      if (on) this.focused = null;
      this._wake();
    }

    destroy() {
      if (this.destroyed) return;
      this.destroyed = true;
      cancelAnimationFrame(this.raf);
      this.raf = 0;
      this.observer.disconnect();
      this.abort.abort();
      this.pointers.clear(); this.sprites.clear(); this.byKey.clear(); this.hot.clear();
      this.nodes = []; this.links = []; this.memories = []; this.rings = [];
      this.selected = this.pinned = this.hover = this.tween = null;
      this.canvas.style.cursor = this.canvas.style.touchAction = '';
      this.ctx.setTransform(1, 0, 0, 1, 0, 0);
      this.ctx.clearRect(0, 0, this.canvas.width, this.canvas.height);
    }

    /* ----- Input ----- */

    _listen() {
      this.abort = new AbortController();
      const { signal } = this.abort, canvas = this.canvas;
      const on = (target, name, handler, options) => target.addEventListener(name, handler, { signal, ...options });
      const local = e => {
        const box = canvas.getBoundingClientRect();
        return { x: e.clientX - box.left, y: e.clientY - box.top };
      };
      const span = () => {
        const [a, b] = [...this.pointers.values()];
        return Math.max(1, Math.hypot(a.x - b.x, a.y - b.y));
      };

      const motion = matchMedia('(prefers-reduced-motion: reduce)');
      this.reduced = motion.matches;
      on(motion, 'change', () => {
        this.reduced = motion.matches;
        if (this.reduced) {
          if (this.tween) Object.assign(this.cam, this.tween.to);
          this.tween = this.zoomGoal = null;
          this.velocity.yaw = this.velocity.pitch = 0;
          this.revealEnd = this.clock;
          this.nodes.forEach(node => { node.start = -Infinity; });
        }
        this._wake();
      });
      on(document, 'visibilitychange', () => {
        if (document.hidden) {
          cancelAnimationFrame(this.raf);
          this.raf = this.last = 0;
        } else this._wake();
      });

      on(canvas, 'pointerdown', e => {
        if (e.button !== 0) return;
        const p = local(e);
        canvas.focus({ preventScroll: true });
        canvas.setPointerCapture(e.pointerId);
        this.pointers.set(e.pointerId, p);
        this.velocity.yaw = this.velocity.pitch = 0;
        this.drag = { moved: this.pointers.size > 1 ? 99 : 0, t: e.timeStamp, span: 0 };
        if (this.pointers.size === 2) this.drag.span = span();
      });

      on(canvas, 'pointermove', e => {
        const p = local(e), before = this.pointers.get(e.pointerId);
        if (!before) {
          if (e.pointerType === 'touch') return;
          this.pointer = p;
          this._setHover(this._pick(p.x, p.y, 6), p);
          return;
        }
        this.pointers.set(e.pointerId, p);
        const drag = this.drag;
        if (this.pointers.size === 2) {
          const next = span();
          this._release('dist');
          this.zoomGoal = null;
          this.cam.dist = clamp(this.cam.dist * drag.span / next, HOME.dist * 0.3, HOME.dist * 2.2);
          drag.span = next;
          this.nudged = true;
          this._wake();
          return;
        }
        const dx = p.x - before.x, dy = p.y - before.y;
        drag.moved += Math.hypot(dx, dy);
        if (drag.moved < (e.pointerType === 'touch' ? 9 : 5)) return;
        const yaw = -dx * 0.0055, pitch = dy * 0.0045, dt = Math.max(8, e.timeStamp - drag.t);
        this.velocity.yaw = lerp(this.velocity.yaw, yaw / dt, 0.45);
        this.velocity.pitch = lerp(this.velocity.pitch, pitch / dt, 0.45);
        drag.t = e.timeStamp;
        canvas.style.cursor = 'grabbing';
        if (this.hover) this._setHover(null);
        canvas.style.cursor = 'grabbing';
        this._orbit(yaw, pitch);
      });

      const release = e => {
        if (!this.pointers.delete(e.pointerId)) return;
        if (this.pointers.size) {
          this.drag.moved = 99;
          return;
        }
        const drag = this.drag, p = local(e);
        this.drag = null;
        canvas.style.cursor = this.hover ? 'pointer' : 'grab';
        if (this.reduced || e.timeStamp - drag.t > 70 || e.type === 'pointercancel') {
          this.velocity.yaw = this.velocity.pitch = 0;
        }
        if (e.type === 'pointerup' && drag.moved < (e.pointerType === 'touch' ? 9 : 5)) {
          const node = this._pick(p.x, p.y, e.pointerType === 'touch' ? 14 : 6);
          if (node) this._activate(node);
        }
        this._wake();
      };
      on(canvas, 'pointerup', release);
      on(canvas, 'pointercancel', release);
      on(canvas, 'pointerleave', () => {
        this.pointer = null;
        if (this.hover) this._setHover(null);
      });
      on(canvas, 'dblclick', e => {
        e.preventDefault();
        this.reset();
      });
      on(canvas, 'wheel', e => {
        e.preventDefault();
        const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? this.h : 1;
        this.zoom(Math.exp(clamp(-e.deltaY * unit * (e.ctrlKey ? 0.01 : 0.0014), -0.6, 0.6)));
      }, { passive: false });

      on(canvas, 'keydown', e => {
        if (e.ctrlKey || e.metaKey || e.altKey) return;
        const turn = { ArrowLeft: [1, 0], ArrowRight: [-1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key];
        if (turn) {
          if (!this.reduced) {
            this.velocity.yaw = turn[0] * 0.0008;
            this.velocity.pitch = turn[1] * 0.0006;
          }
          this._orbit(turn[0] * 0.05, turn[1] * 0.04);
        } else if (e.key === '+' || e.key === '=') this.zoom(1.2);
        else if (e.key === '-' || e.key === '_') this.zoom(1 / 1.2);
        else if (e.key === '0' || e.key === 'Home' || e.key === 'Escape') this.reset();
        else return;
        e.preventDefault();
      });
    }

    _activate(node) {
      if (node.kind === 'memory') {
        this.selected = node;
        this.selectedId = node.id;
        this.pinned = null;
      } else this.pinned = node;
      this._refreshFocus();
      this._focus(node);
      if (node.kind === 'memory') this.callbacks.onPick?.(node.id);
      else this.callbacks.onFacet?.({ kind: node.kind, value: node.value });
    }

    _setHover(node, point) {
      const changed = node !== this.hover;
      if (changed) {
        this.hover = node;
        this.canvas.style.cursor = node ? 'pointer' : 'grab';
        this._refreshFocus();
        this._wake();
      }
      if (node) this.callbacks.onHover?.({ x: point.x, y: point.y, title: node.title, detail: node.detail });
      else if (changed) this.callbacks.onHover?.(null);
    }

    _pick(x, y, slop) {
      let best = null, bestScore = Infinity;
      for (const node of this.nodes) {
        if (node.fade < 0.3 || node.gr < 0.5) continue;
        const d = Math.hypot(node.sx - x, node.sy - y) - node.r, score = d + node.depth * 4;
        if (d <= slop && score < bestScore) { best = node; bestScore = score; }
      }
      return best || this.nodes.find(({ la, box }) =>
        la > 0.5 && box && Math.abs(x - box.x) < box.w / 2 && Math.abs(y - box.y) < box.h / 2) || null;
    }

    /* ----- Camera ----- */

    _orbit(yaw, pitch) {
      this._release('yaw', 'pitch');
      this.cam.yaw += yaw;
      this.cam.pitch = clamp(this.cam.pitch + pitch, -1.25, 1.25);
      this.nudged = true;
      this._wake();
    }

    // Hand individual axes back to the user while the rest of a transition continues.
    _release(...axes) {
      this.focused = null; // Later layout updates must respect the manual camera.
      if (this.tween) axes.forEach(axis => { delete this.tween.to[axis]; });
    }

    _moveTo(goal, duration = 950, ease = easeInOut) {
      const to = { ...goal, yaw: this.cam.yaw + wrapAngle(goal.yaw - this.cam.yaw) };
      this.velocity.yaw = this.velocity.pitch = 0;
      this.zoomGoal = null;
      if (this.reduced) {
        this.tween = null;
        Object.assign(this.cam, to);
      } else this.tween = { from: { ...this.cam }, to, start: this.clock, duration, ease };
      this._wake();
    }

    // Node positions exist only after the first sizing, so a requested approach waits for it.
    _approach() {
      if (!this.approach || !this.w) return;
      this.approach = false;
      if (this.selected) this._focus(this.selected);
    }

    _focus(node) {
      const k = Math.max(clamp((this.memories.length - 1) / 10), node.kind === 'memory' ? 0 : 0.22);
      const reach = clamp(Math.hypot(node.tx, node.tz) / 0.3);
      const facing = wrapAngle(Math.atan2(node.tx, -node.tz) - this.cam.yaw);
      this.focused = node.key;
      this._moveTo({
        yaw: this.cam.yaw + facing * k * reach * 0.8,
        pitch: lerp(this.cam.pitch, HOME.pitch, 0.7),
        dist: HOME.dist * lerp(1, 0.64, k),
        x: node.tx * k, y: node.ty * k, z: node.tz * k
      });
    }

    _isMain(node) {
      return node === this.selected || (this.solo && node.kind === 'memory');
    }

    _refreshFocus() {
      const anchors = new Set([this.hover, this.pinned || this.selected, this.solo ? this.memories[0] : null]);
      anchors.delete(null);
      this.hot = new Set(this.selected ? [this.selected] : []);
      anchors.forEach(node => {
        this.hot.add(node);
        node.near.forEach(other => this.hot.add(other));
      });
      this.links.forEach(link => { link.hot = anchors.has(link.memory) || anchors.has(link.hub); });
    }

    /* ----- Sizing ----- */

    _resize(width, height) {
      const w = Math.round(width), h = Math.round(height);
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      if (this.destroyed || (w === this.w && h === this.h && dpr === this.dpr)) return;
      this.w = w; this.h = h; this.dpr = dpr;
      if (w < 2 || h < 2) return;
      this.canvas.width = Math.round(w * dpr);
      this.canvas.height = Math.round(h * dpr);
      this._arrange(true);
      this._draw(this.raf ? 0 : Infinity);
      this._wake();
    }

    // Shape the chart to the frame, then solve the focal length that keeps nodes and labels inside it.
    _arrange(snap) {
      const { w, nodes } = this, total = this.memories.length;
      const safeH = this.safeH = Math.max(80, this.h - SAFE_TOP - SAFE_BOTTOM);
      this.cx = w / 2;
      this.cy = SAFE_TOP + safeH / 2;
      const aspect = Math.sqrt(w / safeH);
      this.sx = clamp(aspect, 0.8, 1.5);
      this.sy = clamp(1 / aspect, 0.67, 1.2);

      const unit = clamp(Math.min(w, safeH) * 0.085, 19, 52);
      const memorySize = Math.max(4.6, unit * 1.5 / Math.sqrt(total + 1.25));
      const shrink = clamp(1.04 - total * 0.0065, 0.6, 1);
      let f = HOME.dist * (nodes.length ? Math.max(w, safeH) : Math.min(w, safeH) * 0.42);
      if (this.solo) f = Math.min(f, unit * 36);

      for (const node of nodes) {
        const memory = node.kind === 'memory';
        node.tx = node.base[0] * this.sx;
        node.ty = node.base[1] * this.sy;
        node.tz = node.base[2] * DEPTH_STRETCH;
        if (snap || this.reduced || node.x === null) { node.x = node.tx; node.y = node.ty; node.z = node.tz; }
        node.size = memory
          ? memorySize * (this.solo ? 1 : 0.8 + 0.4 * node.importance)
          : unit * shrink * HUB_SIZE[node.kind] * (0.8 + 0.5 * Math.sqrt(node.count / total));
        const [x, y, z] = rotate([node.tx, node.ty, node.tz], HOME.yaw, HOME.pitch);
        const depth = HOME.dist + z, r = node.size * HOME.dist / depth;
        const label = !memory || total < 4 ? this._text(node).w / 2 : 0;
        const roomX = Math.max(40, w / 2 - Math.max(r * 1.7, label) - 10);
        const roomY = Math.max(24, safeH / 2 - r * 1.5 - 28);
        f = Math.min(f, roomX * depth / Math.max(1e-3, Math.abs(x)), roomY * depth / Math.max(1e-3, Math.abs(y)));
      }
      this.fGoal = f;
      if (snap || !this.revealed || this.reduced) this.f = f;

      for (const link of this.links) {
        const { memory: a, hub: b } = link;
        const dx = b.tx - a.tx, dy = b.ty - a.ty, len = Math.hypot(dx, dy, b.tz - a.tz);
        const flat = Math.hypot(dx, dy) || 1, bend = (link.seed < 0.5 ? -1 : 1) * len * (0.1 + 0.1 * link.seed);
        link.cx = -dy / flat * bend;
        link.cy = dx / flat * bend;
        link.cz = -len * 0.12;
      }
    }

    /* ----- Frame loop ----- */

    _wake() {
      if (this.raf || this.destroyed || document.hidden || this.w < 2 || this.h < 2) return;
      this.raf = requestAnimationFrame(ts => this._frame(ts));
    }

    _frame(ts) {
      this.raf = 0;
      const gap = this.last ? ts - this.last : 16.7;
      if (this.last && this.spinning && !this.drag && gap < 31) {
        this._wake();
        return;
      }
      this.last = ts;
      const dt = clamp(gap, 0, 50);
      this.clock += dt;
      this.busy = false;
      this._step(dt);
      this._draw(dt);
      if (this.pointer && !this.drag) {
        const node = this._pick(this.pointer.x, this.pointer.y, 6);
        if (node !== this.hover) this._setHover(node, this.pointer);
      }
      if (this.busy) this._wake();
      if (!this.raf) this.last = 0;
    }

    // Move a value toward its goal and keep the loop alive until it lands.
    _ease(target, prop, goal, k, epsilon = 0.006) {
      const d = goal - target[prop];
      if (k >= 1 || Math.abs(d) < epsilon) target[prop] = goal;
      else {
        target[prop] += d * k;
        this.busy = true;
      }
    }

    _step(dt) {
      const { cam, velocity } = this;
      let moving = this.nudged || this.clock < this.revealEnd;
      this.nudged = false;

      if (this.tween) {
        const { from, to, start, duration, ease } = this.tween;
        const t = clamp((this.clock - start) / duration), e = ease(t);
        for (const axis of Object.keys(to)) cam[axis] = lerp(from[axis], to[axis], e);
        if (t >= 1) this.tween = null;
        moving = true;
      }
      if (!this.drag && (velocity.yaw || velocity.pitch)) {
        cam.yaw += velocity.yaw * dt;
        cam.pitch = clamp(cam.pitch + velocity.pitch * dt, -1.25, 1.25);
        const decay = Math.exp(-dt / 340);
        velocity.yaw *= decay;
        velocity.pitch *= decay;
        if (Math.hypot(velocity.yaw, velocity.pitch) < 2e-5) velocity.yaw = velocity.pitch = 0;
        moving = true;
      }
      if (this.zoomGoal !== null) {
        cam.dist += (this.zoomGoal - cam.dist) * (1 - Math.exp(-dt / 90));
        if (Math.abs(this.zoomGoal - cam.dist) < 0.002) {
          cam.dist = this.zoomGoal;
          this.zoomGoal = null;
        }
        moving = true;
      }
      if (this.spinning && !this.reduced && !this.drag && !this.tween) {
        cam.yaw -= dt * 0.00013;
        moving = true;
      }

      if (moving) this.busy = true;
      this._ease(this, 'energy', moving && !this.reduced ? 1 : 0, this.reduced ? 1 : 1 - Math.exp(-dt / 260), 0.012);
      const k = this.reduced ? 1 : 1 - Math.exp(-dt / 180);
      this._ease(this, 'f', this.fGoal, k, 0.5);
      for (const node of this.nodes) {
        const t = clamp((this.clock - node.start) / GROW_MS);
        node.gr = easeOut(t);
        if (t < 1) this.busy = true;
        this._ease(node, 'x', node.tx, k, 0.002);
        this._ease(node, 'y', node.ty, k, 0.002);
        this._ease(node, 'z', node.tz, k, 0.002);
      }
    }

    /* ----- Rendering ----- */

    _project(x, y, z, out) {
      const { cam, trig } = this;
      x -= cam.x; y -= cam.y; z -= cam.z;
      const x1 = x * trig.cy + z * trig.sy, z1 = z * trig.cy - x * trig.sy;
      const y1 = y * trig.cp - z1 * trig.sp, z2 = y * trig.sp + z1 * trig.cp;
      const distance = cam.dist + z2, scale = this.f / Math.max(0.1, distance);
      out.sx = this.cx + x1 * scale;
      out.sy = this.cy + y1 * scale;
      out.depth = z2;
      out.scale = scale;
      out.fade = clamp((distance - 0.35) / 0.5);
      out.light = lerp(1, 0.45, clamp((z2 + 0.35) / 1.6));
      return out;
    }

    // Orbs and halos are painted once into small sprites, then reused every frame.
    _stamp(kind, color, x, y, r, alpha) {
      if (alpha < 0.004 || r <= 0) return;
      const g = this.ctx;
      g.globalAlpha = Math.min(1, alpha);
      if (typeof OffscreenCanvas === 'undefined') {
        paint(g, this.theme, kind, color, x, y, r);
        return;
      }
      const px = r * this.dpr > 30 ? 256 : 72, key = `${this.theme.name}-${kind}-${color}-${px}`;
      let sprite = this.sprites.get(key);
      if (!sprite) {
        sprite = new OffscreenCanvas(px, px);
        paint(sprite.getContext('2d'), this.theme, kind, color, px / 2, px / 2, px / 2 - 1);
        this.sprites.set(key, sprite);
      }
      g.drawImage(sprite, x - r, y - r, r * 2, r * 2);
    }

    _draw(dt) {
      if (this.w < 2 || this.h < 2) return;
      const g = this.ctx, k = this.reduced ? 1 : 1 - Math.exp(-dt / 110);
      this.trig = {
        cy: Math.cos(this.cam.yaw), sy: Math.sin(this.cam.yaw),
        cp: Math.cos(this.cam.pitch), sp: Math.sin(this.cam.pitch)
      };
      g.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
      g.globalCompositeOperation = 'source-over';
      g.clearRect(0, 0, this.w, this.h);

      for (const node of this.nodes) {
        const grow = lerp(node.from, 1, node.gr);
        node.px = node.x * grow; node.py = node.y * grow; node.pz = node.z * grow;
        this._project(node.px, node.py, node.pz, node);
        this._ease(node, 'em', !this.hot.size ? 0.9 : this.hot.has(node) ? 1 : 0.5, k);
        this._ease(node, 'sel', this._isMain(node) ? 1 : 0, k);
        const size = this.solo ? node.size : lerp(node.size, Math.max(node.size * 1.3, 11), node.sel);
        node.r = size * clamp(node.scale * HOME.dist / this.f, 0.4, 2.6) * lerp(0.35, 1, node.gr);
      }

      this._drawSky();
      this._drawLinks(k);
      this._drawPulses();
      this.nodes.slice().sort((a, b) => b.depth - a.depth).forEach(node => this._drawNode(node));
      this._drawLabels(k);
      g.globalAlpha = 1;
    }

    _drawSky() {
      const g = this.ctx, { theme } = this, p = this._project(0, 0, 0, {}), reach = Math.min(this.w, this.safeH);
      this._stamp('halo', 'tag', p.sx, p.sy, reach * 0.68, theme.sky[0]);
      this._stamp('halo', 'type', p.sx + reach * 0.3, p.sy - reach * 0.14, reach * 0.5, theme.sky[1]);

      g.fillStyle = theme.dust;
      for (const d of this.dust) {
        this._project(d.x, d.y, d.z, p);
        if (p.fade <= 0) continue;
        const size = d.s * clamp(p.scale * HOME.dist / this.f, 0.6, 1.7);
        g.globalAlpha = theme.dustAlpha * p.light * p.fade * d.s;
        g.fillRect(p.sx, p.sy, size, size);
      }

      const reveal = easeOut(clamp((this.clock - this.revealEnd + REVEAL_MS) / REVEAL_MS));
      for (const { points, hub } of this.rings) {
        const count = Math.floor(points.length * reveal), strength = hub ? theme.hubOrbitAlpha * hub.em * hub.gr : theme.orbitAlpha;
        g.fillStyle = hub ? theme.line.type : theme.orbit;
        for (let i = 0; i < count; i++) {
          const [x, y, z] = points[i];
          this._project(
            x * this.sx + (hub ? hub.px : 0), y * this.sy + (hub ? hub.py : 0),
            z * DEPTH_STRETCH + (hub ? hub.pz : 0), p
          );
          if (p.fade <= 0) continue;
          const mark = i % 11 === 0, size = (mark ? 2 : 1.1) * clamp(p.scale * HOME.dist / this.f, 0.7, 1.5);
          g.globalAlpha = strength * p.light * p.fade * (mark ? 1.5 : 1);
          g.fillRect(p.sx - size / 2, p.sy - size / 2, size, size);
        }
      }
    }

    _drawLinks(k) {
      const g = this.ctx, p = {}, { theme } = this, [base, falloff, least, most] = theme.thread;
      const ambient = clamp(base - this.links.length * falloff, least, most);
      g.lineCap = 'round';
      for (const link of this.links) {
        const { memory: a, hub: b } = link, t = Math.min(a.gr, b.gr);
        this._ease(link, 'heat', link.hot ? 1 : 0, k);
        this._project((a.px + b.px) / 2 + link.cx * t, (a.py + b.py) / 2 + link.cy * t, (a.pz + b.pz) / 2 + link.cz * t, p);
        link.mx = p.sx; link.my = p.sy;
        const fade = Math.min(a.fade, b.fade);
        if (t < 0.02 || fade <= 0) continue;

        // Draw only the part of the curve that has grown out from the memory so far.
        const curve = (mx, my) => {
          const x1 = lerp(a.sx, mx, t), y1 = lerp(a.sy, my, t);
          g.beginPath();
          g.moveTo(a.sx, a.sy);
          g.quadraticCurveTo(x1, y1, lerp(x1, lerp(mx, b.sx, t), t), lerp(y1, lerp(my, b.sy, t), t));
        };
        const light = (a.light + b.light) / 2 * fade;
        curve(link.mx, link.my);
        g.strokeStyle = theme.css[b.kind];
        g.lineWidth = theme.hair;
        g.globalAlpha = ambient * light * Math.min(a.em, b.em) * (1 - link.heat * 0.7);
        g.stroke();
        if (link.heat < 0.02) continue;

        const grad = g.createLinearGradient(a.sx, a.sy, b.sx, b.sy);
        grad.addColorStop(0, theme.css.memory);
        grad.addColorStop(1, theme.css[b.kind]);
        g.strokeStyle = grad;
        g.globalAlpha = theme.beam * link.heat * light;
        g.lineWidth = 5.5;
        g.stroke();
        g.globalAlpha = 0.78 * link.heat * light;
        g.lineWidth = 1.2;
        g.stroke();
        curve(lerp(link.mx, (a.sx + b.sx) / 2, 1.7), lerp(link.my, (a.sy + b.sy) / 2, 1.7));
        g.globalAlpha = theme.strand * link.heat * light;
        g.lineWidth = 0.7;
        g.stroke();
      }
    }

    _drawPulses() {
      if (this.energy < 0.012 || this.reduced) return;
      const g = this.ctx, stride = Math.ceil(this.links.length / 36);
      g.globalCompositeOperation = this.theme.glow;
      this.links.forEach((link, i) => {
        const { memory: a, hub: b, seed } = link;
        if ((link.heat < 0.5 && i % stride) || Math.min(a.gr, b.gr) < 0.95) return;
        const phase = (this.clock * (0.00024 + seed * 0.00014) + seed) % 1, t = seed < 0.5 ? phase : 1 - phase;
        const x = lerp(lerp(a.sx, link.mx, t), lerp(link.mx, b.sx, t), t);
        const y = lerp(lerp(a.sy, link.my, t), lerp(link.my, b.sy, t), t);
        const alpha = Math.sin(phase * Math.PI) * this.energy * Math.min(a.fade, b.fade) * lerp(0.4, 1, link.heat);
        this._stamp('halo', b.kind, x, y, 6, alpha * 0.8);
        this._stamp('soft', b.kind, x, y, 1.9, alpha);
      });
      g.globalCompositeOperation = 'source-over';
    }

    _drawNode(node) {
      const { sx, sy, r, kind, sel } = node, { theme } = this, g = this.ctx, shown = node.fade * node.gr;
      if (shown < 0.01 || sx < -r * 4 || sx > this.w + r * 4 || sy < -r * 4 || sy > this.h + r * 4) return;
      const alpha = shown * lerp(theme.nodeEm, 1, node.em) * lerp(lerp(theme.nodeLight, 1, node.light), 1, sel * 0.7);
      const blur = clamp(clamp((node.depth - 0.3) / 1.1) * 0.75 * (1 - sel) + clamp(-node.depth - 1) * 0.5);
      const circle = (radius, from = 0, to = TAU) => {
        g.beginPath();
        g.arc(sx, sy, radius, from, to);
      };
      const saturnRing = (from, to) => {
        g.beginPath();
        g.ellipse(sx, sy, r * 1.7, r * 0.52, -0.32, from, to);
        g.strokeStyle = theme.line.type;
        g.lineWidth = Math.max(0.8, r * 0.07);
        g.globalAlpha = alpha * 0.55;
        g.stroke();
      };

      g.globalCompositeOperation = this.theme.glow;
      this._stamp('halo', kind, sx, sy, r * (2.5 + sel * 0.9), alpha * (theme.halo + sel * 0.22));
      g.globalCompositeOperation = 'source-over';
      if (theme.shade) {
        this._stamp('shade', 'memory', sx + r * 0.12, sy + r * 0.5, r * 1.45, alpha * theme.shade * (1 - blur));
      }
      if (kind === 'type') saturnRing(Math.PI, TAU);

      circle(r * 0.92);
      g.fillStyle = theme.back[kind];
      g.globalAlpha = shown * 0.9 * (1 - blur * 0.6);
      g.fill();
      if (theme.pearl) {
        circle(r + 0.9);
        g.strokeStyle = theme.pearl;
        g.lineWidth = 1.4;
        g.globalAlpha = alpha * 0.85 * (1 - blur);
        g.stroke();
      }
      this._stamp(kind === 'memory' && r > 9 ? 'gem' : 'orb', kind, sx, sy, r, alpha * (1 - blur * 0.8));
      this._stamp('soft', kind, sx, sy, r * 1.25, alpha * blur);

      if (kind === 'type') saturnRing(0, Math.PI);
      if (kind === 'author') {
        const angle = rand(node.key) * TAU + this.cam.yaw;
        circle(r * 1.42);
        g.strokeStyle = g.fillStyle = theme.line.author;
        g.lineWidth = 0.9;
        g.globalAlpha = alpha * 0.42;
        g.stroke();
        g.beginPath();
        g.arc(sx + Math.cos(angle) * r * 1.42, sy + Math.sin(angle) * r * 1.42, Math.max(1.3, r * 0.11), 0, TAU);
        g.globalAlpha = alpha * 0.95;
        g.fill();
      }
      if (sel > 0.02) this._drawReticle(node, alpha * sel, circle);
      if (node === this.hover && !sel) {
        circle(r * 1.25 + 3);
        g.strokeStyle = theme.line[kind];
        g.lineWidth = 1.1;
        g.globalAlpha = shown * 0.75;
        g.stroke();
      }
    }

    // Instrument-style markings and a restrained lens glint for the selected memory.
    _drawReticle({ sx, sy, r }, alpha, circle) {
      const g = this.ctx, turn = this.cam.yaw * 0.6;
      g.strokeStyle = this.theme.line.memory;
      g.lineWidth = 1.1;
      g.globalAlpha = alpha * 0.62;
      for (let i = 0; i < 3; i++) {
        circle(r * 1.4, turn + i * TAU / 3 + 0.16, turn + (i + 1) * TAU / 3 - 0.16);
        g.stroke();
      }
      g.beginPath();
      for (let i = 0; i < 24; i++) {
        const a = turn + i * TAU / 24, end = i % 8 ? 1.31 : 1.25;
        g.moveTo(sx + Math.cos(a) * r * 1.35, sy + Math.sin(a) * r * 1.35);
        g.lineTo(sx + Math.cos(a) * r * end, sy + Math.sin(a) * r * end);
      }
      g.lineWidth = 0.8;
      g.globalAlpha = alpha * 0.36;
      g.stroke();

      const gx = sx - r * 0.33, gy = sy - r * 0.39;
      g.globalCompositeOperation = this.theme.glow;
      for (const [dx, dy] of [[r * 1.5, 0], [0, r * 1.15]]) {
        const grad = g.createLinearGradient(gx - dx, gy - dy, gx + dx, gy + dy);
        grad.addColorStop(0, rgba(this.theme.colors.memory, 0));
        grad.addColorStop(0.5, rgba(WHITE, 0.85));
        grad.addColorStop(1, rgba(this.theme.colors.memory, 0));
        g.beginPath();
        g.moveTo(gx - dx, gy - dy);
        g.lineTo(gx + dx, gy + dy);
        g.strokeStyle = grad;
        g.lineWidth = 1.1;
        g.globalAlpha = alpha * 0.7;
        g.stroke();
      }
      g.globalCompositeOperation = 'source-over';
    }

    /* ----- Labels ----- */

    _text(node) {
      const main = this._isMain(node), hub = node.kind !== 'memory', wide = this.w > 720;
      const key = `${main}-${this.w}`;
      if (node.text?.key === key) return node.text;
      const size = (main ? 14 : hub ? 12 : 11) + (wide ? (main ? 1 : 0.5) : 0);
      const max = main ? Math.min(270, this.w * 0.52) : hub ? 170 : wide ? 180 : 150;
      const font = `${main ? 600 : 500} ${size}px ${FONT}`, step = Math.round(size * 1.3);
      this.ctx.font = font;
      const lines = wrapText(this.ctx, node.label, max, main ? 2 : 1);
      const w = Math.max(...lines.map(line => this.ctx.measureText(line).width)) + 6;
      node.text = { key, font, lines, step, w, h: lines.length * step };
      return node.text;
    }

    _rank(node) {
      if (node === this.hover) return 1000;
      if (this._isMain(node)) return 900;
      if (node === this.pinned) return 890;
      const hot = this.hot.has(node);
      if (node.kind === 'memory') return (hot ? 420 : 100) + node.importance * 60 - node.depth * 25;
      return (hot ? 700 : HUB_RANK[node.kind]) + node.count;
    }

    _placeLabel(node, rank, text, placed) {
      const clear = node.sel > 0.5 || node.kind === 'author' ? 1.5 : node.kind === 'type' ? 1.25 : 1.1;
      const gapY = node.r * clear + 6 + text.h / 2;
      const gapX = node.r * (node.kind === 'type' ? 1.75 : clear) + 6 + text.w / 2;
      const spots = [[0, gapY], [0, -gapY], [gapX, 0], [-gapX, 0]];
      const first = node.side >= 0 ? node.side : node.sy < this.cy - 4 ? 1 : 0;
      const top = SAFE_TOP + text.h / 2, bottom = this.h - SAFE_BOTTOM - text.h / 2;
      const boxAt = side => ({
        side, w: text.w, h: text.h,
        x: clamp(node.sx + spots[side][0], 8 + text.w / 2, this.w - 8 - text.w / 2),
        y: node.sy + spots[side][1]
      });
      let fallback = null;
      for (const side of [first, ...[0, 1, 2, 3].filter(s => s !== first)]) {
        const box = boxAt(side);
        if (box.y < top || box.y > bottom) continue;
        const crowded = placed.some(o =>
          Math.abs(o.x - box.x) < (o.w + box.w) / 2 + 5 && Math.abs(o.y - box.y) < (o.h + box.h) / 2 + 3);
        if (crowded) continue;
        const covered = this.nodes.some(o => {
          if (o.gr < 0.3 || o.fade < 0.2) return false;
          const reach = o === node ? o.r : o.r + 2;
          const dx = Math.max(0, Math.abs(o.sx - box.x) - box.w / 2);
          const dy = Math.max(0, Math.abs(o.sy - box.y) - box.h / 2);
          return dx * dx + dy * dy < reach * reach;
        });
        if (!covered) return box;
        fallback = fallback || box;
      }
      if (fallback && rank >= 890) return fallback;
      if (rank < 890) return null;
      const forced = boxAt(first);
      forced.y = clamp(forced.y, top, Math.max(top, bottom));
      return forced;
    }

    _drawLabels(k) {
      const g = this.ctx, { theme } = this, placed = [];
      const limit = this.solo ? 14 : Math.round(clamp(this.w * this.safeH / 15000, 8, 32));
      const hubLimit = this.solo ? limit : Math.ceil(limit * 0.65);
      let hubs = 0;
      g.textAlign = 'center';
      g.textBaseline = 'middle';
      g.lineJoin = 'round';

      const ranked = this.nodes.map(node => ({ node, rank: this._rank(node) })).sort((a, b) => b.rank - a.rank);
      for (const { node, rank } of ranked) {
        const onScreen = node.sx > 0 && node.sx < this.w && node.sy > SAFE_TOP - 10 && node.sy < this.h - SAFE_BOTTOM + 10;
        if (!onScreen || node.gr < 0.6 || node.fade < 0.3) {
          node.la = 0;
          node.side = -1;
          node.box = null;
          continue;
        }
        const hub = node.kind !== 'memory', text = this._text(node);
        const allowed = placed.length < limit && (!hub || hubs < hubLimit || rank >= 700);
        const box = allowed ? this._placeLabel(node, rank, text, placed) : null;
        node.box = box;
        if (box) {
          placed.push(box);
          if (hub) hubs++;
          node.side = box.side;
          const settle = node.la < 0.03 ? 1 : k;
          this._ease(node, 'ox', box.x - node.sx, settle, 0.3);
          this._ease(node, 'oy', box.y - node.sy, settle, 0.3);
        }
        this._ease(node, 'la', box ? (rank >= 890 ? 1 : lerp(theme.labelLight, 1, node.light) * lerp(theme.labelEm, 1, node.em)) : 0, k);
        if (!box && node.la === 0) node.side = -1;
        if (node.la < 0.01) continue;

        g.font = text.font;
        g.globalAlpha = node.la * node.fade * clamp((node.gr - 0.6) / 0.4);
        g.strokeStyle = theme.outline;
        g.fillStyle = node.sel > 0.5 ? theme.selected : theme.label[node.kind];
        g.lineWidth = 4;
        text.lines.forEach((line, i) => {
          const x = node.sx + node.ox, y = node.sy + node.oy + (i - (text.lines.length - 1) / 2) * text.step;
          g.strokeText(line, x, y);
          g.fillText(line, x, y);
        });
      }
    }
  };
})();
