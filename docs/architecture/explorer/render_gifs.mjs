#!/usr/bin/env node
// Renders the README GIFs from the architecture explorer:
//   - architecture.gif: a tall poster of the component map that plays the five runtime flows
//   - how-it-works.gif: the README's index, store, serve and change pipeline, played as one flow
//   - a light and a dark GIF per chapter diagram listed in DIAGRAMS, stepped through the explorer's own player
//
// Needs Google Chrome (set CHROME to use another Chromium binary) and ffmpeg on PATH.
// Rebuild explorer.html first, then run:
//   node docs/architecture/explorer/render_gifs.mjs [--only=poster|how|diagrams] [--probe] [--frames=N] [--keep=DIR]
import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const ARCH = dirname(HERE);
const OUT = join(ARCH, 'gifs');
const PAGE = join(ARCH, 'explorer.html');
const FPS = 10;
const DT = 1000 / FPS;

// Chapter diagrams rendered for the README, by their title in the chapters.
// They are kept narrow (about 520 px) so two fit side by side in the README.
const DIAGRAMS = [
  { title: 'Parse and chunk an eligible file', file: 'parse-and-chunk' },
  { title: 'Route, retrieve, fuse and render search results', file: 'search' },
  { title: 'Assemble a cited context pack under a hard budget', file: 'context-pack' },
  { title: 'Verify a candidate under independent policy', file: 'verification' },
];
const THEMES = ['light', 'dark'];

const args = Object.fromEntries(process.argv.slice(2).map(a => a.replace(/^--/, '').split('=')).map(([k, v]) => [k, v ?? true]));
const maxFrames = args.frames ? Number(args.frames) : Infinity;

// ---------------------------------------------------------------- data from the built page
const html = readFileSync(PAGE, 'utf8');
const d0 = html.indexOf('const D=') + 8;
const D = JSON.parse(html.slice(d0, html.indexOf(';\n', d0)));
const tpl = readFileSync(join(HERE, 'template.html'), 'utf8');
const f0 = tpl.indexOf('const FLOWS=') + 12;
const FLOWS = Function(`return ${tpl.slice(f0, tpl.indexOf('];\n', f0) + 1)}`)();
const GFILL = Function(`return ${/const GFILL=(\{[^}]*\})/.exec(tpl)[1]}`)();
const HERO = D.chapters[0].sections.flatMap(s => s.blocks)
  .find(b => b.t === 'diagram' && (b.d.groups || []).some(g => g.id === 'Entrypoints')).d;
const lines = Object.values(D.crates).reduce((s, c) => s + c.lines, 0);
const FACTS = [
  [Object.keys(D.crates).length, 'Rust crates'],
  [D.files.length, 'source files'],
  [`${Math.round(lines / 1000)}k`, 'lines of code'],
  [D.diagrams, 'design diagrams'],
];

// ---------------------------------------------------------------- headless Chrome over CDP
class Chrome {
  static async launch() {
    const bin = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
    const profile = mkdtempSync(join(tmpdir(), 'cerag-chrome-'));
    const proc = spawn(bin, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`,
      '--hide-scrollbars', '--no-first-run', '--no-default-browser-check', '--force-color-profile=srgb', 'about:blank'],
    { stdio: ['ignore', 'ignore', 'pipe'] });
    const url = await new Promise((resolve, reject) => {
      let err = '';
      proc.stderr.on('data', d => { err += d; const m = /DevTools listening on (ws:\/\/\S+)/.exec(err); if (m) resolve(m[1]); });
      proc.once('exit', code => reject(new Error(`Chrome exited (${code}): ${err.slice(-500)}`)));
    });
    const c = new Chrome(proc, profile);
    await c.connect(url);
    return c;
  }
  constructor(proc, profile) { Object.assign(this, { proc, profile, seq: 0, wait: new Map(), on: new Set() }); }
  connect(url) {
    return new Promise((resolve, reject) => {
      this.ws = new WebSocket(url);
      this.ws.onopen = () => resolve();
      this.ws.onerror = () => reject(new Error('could not connect to Chrome'));
      this.ws.onmessage = m => {
        const d = JSON.parse(m.data);
        const w = d.id && this.wait.get(d.id);
        if (w) { this.wait.delete(d.id); d.error ? w.reject(new Error(`${w.method}: ${d.error.message}`)) : w.resolve(d.result); } else this.on.forEach(f => f(d));
      };
    });
  }
  send(method, params = {}, sessionId) {
    const id = ++this.seq;
    this.ws.send(JSON.stringify({ id, method, params, sessionId }));
    return new Promise((resolve, reject) => this.wait.set(id, { resolve, reject, method }));
  }
  async page() {
    const { targetId } = await this.send('Target.createTarget', { url: 'about:blank' });
    const { sessionId } = await this.send('Target.attachToTarget', { targetId, flatten: true });
    const p = new Page(this, sessionId);
    await p.send('Page.enable');
    return p;
  }
  async close() {
    try { this.ws.close(); } catch { /* already closed */ }
    const exited = new Promise(resolve => (this.proc.exitCode !== null ? resolve() : this.proc.once('exit', resolve)));
    this.proc.kill();
    await exited;
    rmSync(this.profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
}

class Page {
  constructor(chrome, session) { this.c = chrome; this.s = session; }
  send(method, params) { return this.c.send(method, params, this.s); }
  async eval(expression) {
    const r = await this.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
    return r.result.value;
  }
  size(width, height) { return this.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false }); }
  async open(url, width, height) {
    await this.size(width, height);
    const loaded = new Promise(resolve => {
      const f = d => { if (d.sessionId === this.s && d.method === 'Page.loadEventFired') { this.c.on.delete(f); resolve(); } };
      this.c.on.add(f);
    });
    await this.send('Page.navigate', { url });
    await loaded;
    await this.eval('document.fonts.ready.then(() => document.fonts.check(\'600 13px "Hanken Grotesk"\'))').then(ok => ok || console.warn('  Hanken Grotesk did not load; using the fallback font'));
  }
  async shot(file, width, height) {
    const { data } = await this.send('Page.captureScreenshot', { format: 'png', clip: { x: 0, y: 0, width, height, scale: 1 } });
    writeFileSync(file, Buffer.from(data, 'base64'));
  }
}

// Encodes numbered PNG frames as a looping GIF with one palette and changed-rectangle frames.
function encode(dir, out) {
  execFileSync('ffmpeg', ['-v', 'error', '-y', '-framerate', String(FPS), '-i', join(dir, '%05d.png'),
    '-vf', 'split[a][b];[a]palettegen=max_colors=256:stats_mode=full[p];[b][p]paletteuse=dither=none:diff_mode=rectangle',
    '-loop', '0', out]);
  return statSync(out).size;
}

async function record(page, file, width, height, next) {
  // --keep=DIR leaves the PNG frames in DIR/<name>/ for inspection.
  const dir = args.keep ? join(args.keep, file.replace(/\.gif$/, '')) : mkdtempSync(join(tmpdir(), 'cerag-frames-'));
  mkdirSync(dir, { recursive: true });
  let n = 0;
  try {
    for (let more = true; more && n < maxFrames;) {
      more = await next(n);
      await page.shot(join(dir, `${String(n++).padStart(5, '0')}.png`), width, height);
    }
    const bytes = encode(dir, join(OUT, file));
    console.log(`  ${file}: ${width}x${height}, ${n} frames, ${(n / FPS).toFixed(1)} s, ${(bytes / 1048576).toFixed(2)} MB`);
  } finally {
    if (!args.keep) rmSync(dir, { recursive: true, force: true });
  }
}

// ---------------------------------------------------------------- animated maps (plum, theme-neutral)
// A map is a set of bands (rows or boxes), placed nodes and edges, and one or more flows whose steps
// walk existing edges. mapPage() turns it into a page; mapScript() lays it out and exposes frame(t).
const MAP_W = 900;
const W = MAP_W - 44;
const c6 = k => W * (k + 0.5) / 6;
const SITE_FOOT = 'ksypinro.github.io/CeRAG';

// The component map from chapter 1, laid out top to bottom, playing the explorer's five runtime flows.
function heroMap() {
  const POS = {
    Host: [c6(0), 92], CLI: [c6(1), 92], MCP: [c6(2), 92], SDK: [c6(3), 92], Client: [c6(4), 92], Ops: [c6(5), 92],
    Pipeline: [c6(0), 298], Daemon: [c6(1), 298], Api: [c6(2), 298], Auth: [c6(3), 298], Fleet: [c6(4), 298], Run: [c6(5), 298],
    Intake: [87.5, 500], Read: [313, 500], Pack: [466, 500],
    Parse: [87.5, 596], Graph: [226, 596], Search: [365, 596], Models: [503.5, 596],
    Policy: [656, 500], Verify: [788, 500], Write: [656, 596], Build: [788, 596],
    Catalog: [175, 798], CAS: [394, 798], Records: [766, 798],
  };
  const NW = { Entrypoints: 128, Runtime: 128, Compute: 128, Change: 122, State: 178 };
  const label = Object.fromEntries(HERO.groups.map(g => [g.id, g.label]));
  const band = (g, x, y, w, h, desc) => ({ title: label[g], desc, x, y, w, h });
  return {
    head: {
      eyebrow: 'CeRAG · Codebase Engineering RAG',
      title: 'How CeRAG turns a repository into cited evidence',
      size: 31,
      lead: 'CeRAG indexes Git repositories into commit-pinned, searchable evidence, serves it to coding agents through one tool contract, and carries bounded source changes from plan through independent verification to a human review decision.',
      facts: FACTS,
    },
    foot: `Live, clickable version with every component, code flow and all ${D.diagrams} diagrams: <b>${SITE_FOOT}</b>`,
    bands: [
      band('Entrypoints', 0, 0, W, 136, 'where requests and events arrive'),
      band('Runtime', 0, 206, W, 136, 'processes that admit, authorize and route work'),
      band('Compute', 0, 412, 572, 236, 'turn commits into evidence and answer reads'),
      band('Change', 588, 412, 268, 236, 'sandboxed edits and independent gates'),
      band('State', 0, 718, W, 128, 'versioned metadata, immutable objects and audit'),
    ],
    nodes: HERO.nodes.map(n => ({ id: n.id, label: n.label, fill: GFILL[n.group], x: POS[n.id][0], y: POS[n.id][1], w: NW[n.group] })),
    edges: HERO.edges.map(e => ({ a: e.a, b: e.b })),
    flows: FLOWS,
    intro: {
      'Index a repository': 'How a local repository becomes a published, searchable generation.',
      'Hosted webhook ingest': 'How a Git host event becomes indexed evidence in server mode.',
      'Answer an agent request': 'How a tool call from an agent is authorized, answered and cited.',
      'Manage a change': 'How a managed run plans, edits, checks and verifies a change.',
      'Federated fleet search': 'How one search fans out across a fleet of repositories.',
    },
    dim: 'outside-flow',
  };
}

// The README's "How it works" pipeline in four rows: index, store, serve and change.
function howMap() {
  const [mint, sage, sand, mauve, rose] = ['#e9fae3', '#dee8d5', '#d5c7bc', '#ac92a6', '#bd8b9c'];
  const row = [84, 244, 404, 564];
  const n = (id, label, fill, x, r, w = 124) => ({ id, label, fill, x, y: row[r], w });
  const steps = [
    ['repo', 'classify', 'Files are read at a pinned commit. Path rules, repository settings, attributes and content heuristics decide each file’s class and whether it is indexed.'],
    ['classify', 'parse', 'Each eligible file is parsed by a bundled language extractor, in an isolated worker when configured.'],
    ['parse', 'facts', 'The extractor emits positional facts: byte ranges, outline, occurrences, roles, scopes and imports.'],
    ['facts', 'link', 'The linker groups facts by module and language and resolves each use against a symbol table.'],
    ['link', 'graph', 'Resolved references become the code graph, annotated with owners, tests, documentation and importance.'],
    ['parse', 'idx', 'Facts and masked text become lexical shards: fielded terms, symbols and trigram postings. Optional embeddings fill the vector index.'],
    ['graph', 'cas', 'Graph tables and every new object are written to the immutable, content-addressed segment store.'],
    ['cas', 'idx', 'Index shards are read back from immutable segments, and shards for unchanged content are reused.'],
    ['idx', 'retrieve', 'A query picks lanes by its shape, and the lanes are fused by reciprocal rank.'],
    ['retrieve', 'mcp', 'Results are ranked, cited as `path:start-end@commit` and fitted to a token budget.'],
    ['mcp', 'agents', 'Coding agents get structured, cited answers through MCP tools or the `cerag` command.'],
    ['retrieve', 'change', 'A managed change plans from the same pinned, cited evidence.'],
    ['change', 'sandbox', 'Edits apply in a private workspace, and checks run inside the sandbox.'],
    ['sandbox', 'verify', 'An independent verifier replays the patch on fresh trees and runs the gates: build, tests, policy, secrets, property and fuzz checks.'],
    ['verify', 'proposal', 'Only a candidate that passes every gate becomes a proposal for human review, with its report and attestation.'],
  ];
  const name = 'From a Git commit to cited answers and reviewed changes';
  return {
    head: { eyebrow: 'How it works', title: name, size: 26 },
    foot: `Every component, code flow and design diagram, live: <b>${SITE_FOOT}</b>`,
    bands: [
      { title: 'Index', desc: 'read, classify and parse a commit into facts and a code graph', x: 0, y: 0, w: W, h: 122 },
      { title: 'Store', desc: 'searchable indexes over immutable segments', x: 0, y: 160, w: W, h: 122 },
      { title: 'Serve', desc: 'ranked, cited and budgeted answers for coding agents', x: 0, y: 320, w: W, h: 122 },
      { title: 'Change', desc: 'sandboxed edits, independent gates, human review', x: 0, y: 480, w: W, h: 122 },
    ],
    nodes: [
      n('repo', 'Git repository', rose, c6(0), 0), n('classify', 'Classify', mint, c6(1), 0), n('parse', 'Parse (sandboxed)', mint, c6(2), 0),
      n('facts', 'Facts', mint, c6(3), 0), n('link', 'Link', mint, c6(4), 0), n('graph', 'Graph', mint, c6(5), 0),
      n('idx', 'Lexical, symbol and vector indexes', sage, c6(2), 1, 210), n('cas', 'Content-addressed store', sage, 772, 1, 152),
      n('agents', 'Coding agents', rose, c6(0), 2), n('mcp', 'MCP and CLI', sand, c6(1), 2), n('retrieve', 'Retrieve, rank, cite and budget', sand, 400, 2, 190),
      n('change', 'Change agent', mauve, c6(2), 3), n('sandbox', 'Sandbox', mauve, c6(3), 3), n('verify', 'Verification gates', mauve, c6(4), 3),
      n('proposal', 'Proposal for review', rose, c6(5), 3),
    ],
    edges: steps.map(([a, b]) => ({ a, b })),
    flows: [{ name, steps }],
    intro: { [name]: 'One pass through the whole system, from indexing to a reviewed change.' },
    dim: 'until-visited',
  };
}

function mapPage(map) {
  const { head } = map;
  return `<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>${head.title}</title>
<link rel="preconnect" href="https://fonts.googleapis.com"><link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
<link href="https://fonts.googleapis.com/css2?family=Hanken+Grotesk:wght@400;500;600;700&family=JetBrains+Mono:wght@500&display=swap" rel="stylesheet">
<style>
:root{--sans:"Hanken Grotesk",system-ui,-apple-system,"Segoe UI",sans-serif;--mono:"JetBrains Mono",ui-monospace,Menlo,monospace}
*{box-sizing:border-box}html,body{margin:0;background:#684551}
body{width:${MAP_W}px;font-family:var(--sans);color:#fff;-webkit-font-smoothing:antialiased}
#p{width:${MAP_W}px;padding:32px 22px 24px}
.eb{font:700 12.5px/1 var(--sans);letter-spacing:.14em;text-transform:uppercase;color:#e9fae3}
h1{margin:12px 0 10px;font:700 ${head.size}px/1.12 var(--sans);letter-spacing:-.012em}
.lead{margin:0;font:400 15.5px/1.5 var(--sans);color:#f2e7eb}
.facts{display:flex;gap:8px;margin-top:16px}
.facts span{font:500 13px/1 var(--sans);padding:8px 12px;border-radius:999px;background:rgba(255,255,255,.1);color:#f2e7eb}
.facts b{color:#e9fae3;font-weight:700;margin-right:4px}
.flows{display:flex;gap:7px;margin:22px 0 12px}
.flows:empty{display:none}.flows:empty+.cap{margin-top:18px}
.flows span{flex:1;text-align:center;font:600 12.5px/1.15 var(--sans);padding:9px 4px;border-radius:999px;border:1.5px solid rgba(255,255,255,.26);color:#f2e7eb;white-space:nowrap}
.flows span.on{background:#e9fae3;border-color:#e9fae3;color:#3d2730}
.cap{height:104px;border-radius:14px;background:rgba(40,20,28,.28);border:1px solid rgba(255,255,255,.12);padding:14px 18px;display:flex;gap:16px}
.cap .k{flex:none;align-self:flex-start;font:700 11.5px/1 var(--sans);letter-spacing:.07em;text-transform:uppercase;color:#3d2730;background:#bd8b9c;padding:7px 10px;border-radius:8px;margin-top:2px}
.cap .t{font:400 15px/1.45 var(--sans);color:#f2e7eb}
.cap .t b{display:block;color:#e9fae3;font-weight:700;font-size:15.5px;margin-bottom:3px}
.cap code{font:500 13px var(--mono);color:#e9fae3;background:rgba(255,255,255,.1);padding:1px 5px;border-radius:4px}
svg{display:block;margin-top:18px;overflow:visible}
.band rect{fill:rgba(255,255,255,.055);stroke:rgba(255,255,255,.14)}
.bl text{stroke:#704f5b;stroke-width:5;stroke-linejoin:round;paint-order:stroke}
.bl .t{fill:#e9fae3;font:700 12px var(--sans);letter-spacing:.09em}
.bl .d{fill:rgba(255,255,255,.64);font:500 11.5px var(--sans)}
.e{fill:none;stroke:rgba(255,255,255,.17);stroke-width:1.3}
.e.f{stroke:rgba(255,255,255,.4);stroke-width:1.5}
.e.d{stroke:rgba(233,250,227,.78);stroke-width:1.9}
.n text{fill:#2b1a21;font:600 12.5px var(--sans)}
.n.dim{opacity:.66}
.n.hit rect{stroke:rgba(255,255,255,.85);stroke-width:2}
.n.cur rect{stroke:#fff;stroke-width:3.4}
#act{fill:none;stroke:#e9fae3;stroke-width:2.8}
.foot{margin-top:16px;text-align:center;font:500 14px/1.4 var(--sans);color:#f2e7eb}
.foot b{color:#e9fae3}
</style></head><body><div id="p">
<div class="eb">${head.eyebrow}</div>
<h1>${head.title}</h1>
${head.lead ? `<p class="lead">${head.lead}</p>` : ''}
${head.facts ? '<div class="facts" id="facts"></div>' : ''}
<div class="flows" id="flows"></div>
<div class="cap"><div class="k" id="ck"></div><div class="t" id="ct"></div></div>
<svg id="m"></svg>
<div class="foot">${map.foot}</div>
</div><script>
${mapScript.toString()}
mapScript(${JSON.stringify({ ...map, W })});
</script></body></html>`;
}

// Runs inside the map page. Lays the map out and exposes frame(t) and TOTAL.
function mapScript({ head, bands, nodes, edges: edgeList, flows, intro, dim, W }) {
  const $ = id => document.getElementById(id);
  const esc = s => String(s).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
  const fmt = s => esc(s).replace(/`([^`]+)`/g, '<code>$1</code>');
  if (head.facts) $('facts').innerHTML = head.facts.map(([b, s]) => `<span><b>${b}</b>${s}</span>`).join('');
  if (flows.length > 1) $('flows').innerHTML = flows.map((f, i) => `<span>${i + 1} · ${esc(f.name)}</span>`).join('');

  const ctx = document.createElement('canvas').getContext('2d');
  ctx.font = '600 12.5px "Hanken Grotesk"';
  const wrap = (s, w) => {
    const out = []; let cur = '';
    for (const word of s.split(' ')) { const t = cur ? `${cur} ${word}` : word; if (cur && ctx.measureText(t).width > w) { out.push(cur); cur = word; } else cur = t; }
    return [...out, cur];
  };
  const N = {};
  nodes.forEach(n => { N[n.id] = { ...n, lines: wrap(n.label, n.w - 16) }; });
  const rows = {};
  Object.values(N).forEach(n => { rows[n.y] = Math.max(rows[n.y] || 0, n.lines.length); });
  Object.values(N).forEach(n => { n.h = rows[n.y] * 15.5 + 16; });

  // Edge sides and spread ports, then cubic paths.
  const edges = edgeList.map((e, i) => {
    const A = N[e.a], B = N[e.b];
    let sa, sb;
    if (Math.abs(A.y - B.y) < 4) {
      const blocked = Object.values(N).some(n => n !== A && n !== B && Math.abs(n.y - A.y) < 4 && (n.x - A.x) * (n.x - B.x) < 0);
      [sa, sb] = blocked ? ['b', 'b'] : B.x > A.x ? ['r', 'l'] : ['l', 'r'];
    } else[sa, sb] = B.y > A.y ? ['b', 't'] : ['t', 'b'];
    return { ...e, i, A, B, sa, sb };
  });
  const ports = {};
  edges.forEach(e => { (ports[`${e.a}:${e.sa}`] ??= []).push([e, 'a']); (ports[`${e.b}:${e.sb}`] ??= []).push([e, 'b']); });
  Object.entries(ports).forEach(([k, list]) => {
    const side = k.split(':')[1], other = ([e, end]) => (end === 'a' ? e.B : e.A);
    list.sort((p, q) => (side === 't' || side === 'b' ? other(p).x - other(q).x : other(p).y - other(q).y) || p[0].i - q[0].i);
    list.forEach(([e, end], j) => { e[`o${end}`] = (j + 1) / (list.length + 1) - 0.5; });
  });
  const at = (n, side, o) => side === 't' ? [n.x + o * n.w * 0.72, n.y - n.h / 2] : side === 'b' ? [n.x + o * n.w * 0.72, n.y + n.h / 2]
    : side === 'l' ? [n.x - n.w / 2, n.y + o * n.h * 0.6] : [n.x + n.w / 2, n.y + o * n.h * 0.6];
  const dir = { t: [0, -1], b: [0, 1], l: [-1, 0], r: [1, 0] };
  const f1 = v => Math.round(v * 10) / 10;
  edges.forEach(e => {
    const p = at(e.A, e.sa, e.oa), q = at(e.B, e.sb, e.ob);
    const span = Math.hypot(q[0] - p[0], q[1] - p[1]);
    const k = e.sa === 'b' && e.sb === 'b' ? 46 : Math.max(26, Math.min(120, (e.sa === 'l' || e.sa === 'r' ? Math.abs(q[0] - p[0]) : Math.abs(q[1] - p[1])) * 0.48 + span * 0.04));
    const c1 = [p[0] + dir[e.sa][0] * k, p[1] + dir[e.sa][1] * k], c2 = [q[0] + dir[e.sb][0] * k, q[1] + dir[e.sb][1] * k];
    const pt = a => `${f1(a[0])} ${f1(a[1])}`;
    e.d = `M${pt(p)} C${pt(c1)} ${pt(c2)} ${pt(q)}`;
    e.r = `M${pt(q)} C${pt(c2)} ${pt(c1)} ${pt(p)}`;
  });

  const H = Math.max(...bands.map(b => b.y + b.h)) + 4;
  const svg = $('m');
  svg.setAttribute('width', W); svg.setAttribute('height', H); svg.setAttribute('viewBox', `0 0 ${W} ${H}`);
  const marker = (id, fill) => `<marker id="${id}" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="${id === 'm3' ? 7.5 : 6.5}" markerHeight="${id === 'm3' ? 7.5 : 6.5}" orient="auto"><path d="M0,0.6 L10,5 L0,9.4 z" fill="${fill}"/></marker>`;
  svg.innerHTML = `<defs>${marker('m0', 'rgba(255,255,255,.32)')}${marker('m1', 'rgba(255,255,255,.55)')}${marker('m2', 'rgba(233,250,227,.85)')}${marker('m3', '#e9fae3')}</defs>`
    + bands.map(b => `<g class="band"><rect x="${b.x}" y="${b.y}" width="${b.w}" height="${b.h}" rx="18"/></g>`).join('')
    + edges.map(e => `<path class="e" id="e${e.i}" d="${e.d}" marker-end="url(#m0)"/>`).join('')
    + bands.map(b => `<g class="bl"><text class="t" x="${b.x + 16}" y="${b.y + 24}">${esc(b.title.toUpperCase())}</text><text class="d" x="${b.x + 16}" y="${b.y + 41}">${esc(b.desc)}</text></g>`).join('')
    + Object.values(N).map(n => `<g class="n" id="n-${n.id}"><rect x="${f1(n.x - n.w / 2)}" y="${f1(n.y - n.h / 2)}" width="${n.w}" height="${f1(n.h)}" rx="10" fill="${n.fill}"/>${n.lines.map((l, j) => `<text x="${f1(n.x)}" y="${f1(n.y + (j - (n.lines.length - 1) / 2) * 15.5 + 4.3)}" text-anchor="middle">${esc(l)}</text>`).join('')}</g>`).join('')
    + '<path id="act" d="M0 0" marker-end="url(#m3)" opacity="0"/><g id="pk" opacity="0"><circle r="13" fill="#e9fae3" opacity=".24"/><circle r="6.6" fill="#e9fae3" stroke="#684551" stroke-width="2.2"/></g>';

  // Timeline: a short intro per flow, then each step travels and dwells.
  const byKey = Object.fromEntries(edges.map(e => [`${e.a}>${e.b}`, e]));
  const segs = []; let t0 = 0;
  flows.forEach((fl, f) => {
    segs.push({ f, k: -1, start: t0, travel: 0, end: t0 += 1600 });
    fl.steps.forEach(([a, b], k) => {
      const e = byKey[`${a}>${b}`];
      if (!e) throw new Error(`no edge ${a} -> ${b}`);
      const p = document.createElementNS('http://www.w3.org/2000/svg', 'path');
      p.setAttribute('d', e.d); svg.append(p); const L = p.getTotalLength(); p.remove();
      const travel = Math.max(800, Math.min(1500, 600 + L * 1.15));
      segs.push({ f, k, start: t0, travel, end: t0 += travel + 1300 });
    });
  });
  window.TOTAL = t0;
  const ease = t => (t < 0.5 ? 2 * t * t : 1 - ((-2 * t + 2) ** 2) / 2);

  window.frame = t => {
    const s = segs.find(x => t < x.end) || segs[segs.length - 1];
    const fl = flows[s.f], steps = fl.steps;
    document.querySelectorAll('#flows span').forEach((el, i) => el.classList.toggle('on', i === s.f));
    const inFlow = new Set(steps.flatMap(([a, b]) => [a, b]));
    const flowEdges = new Set(steps.map(([a, b]) => byKey[`${a}>${b}`].i));
    const done = new Set(), hit = new Set(), cur = new Set();
    steps.forEach(([a, b], k) => { if (k < s.k) { done.add(byKey[`${a}>${b}`].i); hit.add(a); hit.add(b); } });
    const act = $('act'), pk = $('pk');
    if (s.k < 0) {
      $('ck').textContent = flows.length > 1 ? `Flow ${s.f + 1} / ${flows.length}` : 'Overview';
      $('ct').innerHTML = `<b>${esc(fl.name)}</b>${esc(intro[fl.name] || '')} ${steps.length} steps.`;
      act.setAttribute('opacity', 0); pk.setAttribute('opacity', 0);
    } else {
      const [a, b, text, rev] = steps[s.k], e = byKey[`${a}>${b}`];
      const from = rev ? b : a, to = rev ? a : b;
      done.add(e.i);
      $('ck').textContent = `Step ${s.k + 1} / ${steps.length}`;
      $('ct').innerHTML = `<b>${esc(N[from].label)} → ${esc(N[to].label)}</b>${fmt(text)}`;
      act.setAttribute('d', rev ? e.r : e.d); act.setAttribute('opacity', 1);
      const p = Math.min(1, (t - s.start) / s.travel), L = act.getTotalLength(), pt = act.getPointAtLength(ease(p) * L);
      pk.setAttribute('transform', `translate(${f1(pt.x)} ${f1(pt.y)})`); pk.setAttribute('opacity', p < 1 ? 1 : 0);
      cur.add(from); if (p >= 1) cur.add(to);
    }
    edges.forEach(e => {
      const el = $(`e${e.i}`), cls = done.has(e.i) ? 'd' : flowEdges.has(e.i) ? 'f' : '';
      el.setAttribute('class', `e ${cls}`); el.setAttribute('marker-end', `url(#${cls === 'd' ? 'm2' : cls === 'f' ? 'm1' : 'm0'})`);
    });
    // 'outside-flow' dims components the current flow does not touch; 'until-visited' lights each one as the flow reaches it.
    const dimmed = id => (dim === 'until-visited' ? s.k >= 0 && !hit.has(id) && !cur.has(id) : !inFlow.has(id));
    Object.values(N).forEach(n => {
      $(`n-${n.id}`).setAttribute('class', `n${dimmed(n.id) ? ' dim' : ''}${hit.has(n.id) ? ' hit' : ''}${cur.has(n.id) ? ' cur' : ''}`);
    });
    return true;
  };
  window.frame(0);
}

async function mapGif(page, map, file) {
  const dir = mkdtempSync(join(tmpdir(), 'cerag-map-'));
  const pageFile = join(dir, 'map.html');
  writeFileSync(pageFile, mapPage(map));
  try {
    await page.open(pathToFileURL(pageFile).href, MAP_W, 1400);
    const h = await page.eval('Math.ceil(document.getElementById("p").getBoundingClientRect().height)');
    await page.size(MAP_W, h);
    const total = await page.eval('TOTAL');
    await record(page, file, MAP_W, h, async n => page.eval(`frame(${n * DT}) && ${(n + 1) * DT < total}`));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

// ---------------------------------------------------------------- chapter diagrams
// Runs inside explorer.html: moves one figure into a bare host and takes over its player.
function isolate(title) {
  const seen = (window.gifFigs ??= {});  // a figure leaves the page once another takes its place in the host
  const fig = seen[title] ?? [...document.querySelectorAll('figure.dg')].find(f => f.querySelector('.fh h3,.fh h4,.fh h5,.fh h6')?.textContent.trim() === title);
  if (!fig) throw new Error(`no diagram titled "${title}"`);
  seen[title] = fig;
  let host = document.getElementById('gifhost');
  if (!host) {
    host = document.createElement('div'); host.id = 'gifhost'; document.body.prepend(host);
    const st = document.createElement('style');
    st.textContent = 'body>*:not(#gifhost){display:none!important}html,body{margin:0;background:var(--bg)}'
      + '#gifhost{display:inline-block;padding:16px 16px 8px;background:var(--bg)}#gifhost figure{margin:0}'
      + '#gifhost .fc{display:none!important}#gifhost .cv{overflow:visible!important;max-width:none!important}';
    document.head.append(st);
  }
  host.replaceChildren(fig);
  const svg = fig.querySelector('.cv svg'), W = +svg.getAttribute('width');
  svg.style.width = `${W}px`; svg.style.margin = '0 auto'; svg.style.display = 'block'; fig.style.width = `${Math.max(W, 440)}px`;
  const p = fig._p, cap = fig.querySelector('figcaption');
  p.run = false;
  let ch = 0;
  for (let i = 0; i < p.steps.length; i++) { p.show(i, false); ch = Math.max(ch, cap.getBoundingClientRect().height); }
  cap.style.minHeight = `${ch}px`;
  p.clear(); Object.assign(p, { i: -1, t: 0, hold: 0, arr: false });
  window.gifP = p; window.gifWait = 0; window.gifEnd = 0;
  window.gifStep = dt => {
    if (window.gifWait > 0) { window.gifWait -= dt; return true; }
    const i = p.i, arr = p.arr;
    p.tick(dt);
    if (p.i === i && p.arr && !arr) window.gifWait = 700;
    if (p.i >= p.steps.length) window.gifEnd += dt;
    return window.gifEnd < 1500;
  };
  const r = host.getBoundingClientRect();
  return { w: Math.ceil(r.width), h: Math.ceil(r.height), steps: p.steps.length };
}

async function diagrams(page) {
  await page.open(pathToFileURL(PAGE).href, 1400, 900);
  await page.eval(`window.isolate = ${isolate.toString()}; true`);
  if (args.probe) {
    const all = await page.eval(`[...document.querySelectorAll('figure.dg')].map(f => [f.querySelector('.fh h3,.fh h4,.fh h5,.fh h6').textContent.trim(), +f.querySelector('.cv svg').getAttribute('width'), +f.querySelector('.cv svg').getAttribute('height'), f._p.steps.length])`);
    all.forEach(([t, w, h, n]) => console.log(`${String(w).padStart(5)} x ${String(h).padStart(4)}  ${String(n).padStart(2)} steps  ${t}`));
    return;
  }
  for (const theme of THEMES) {
    await page.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: theme }] });
    await page.eval('delete document.documentElement.dataset.theme; true');
    for (const d of DIAGRAMS) {
      const info = await page.eval(`isolate(${JSON.stringify(d.title)})`);
      await page.size(info.w, info.h);
      await record(page, `${d.file}-${theme}.gif`, info.w, info.h, () => page.eval(`gifStep(${DT})`));
    }
  }
}

// ---------------------------------------------------------------- main
mkdirSync(OUT, { recursive: true });
const chrome = await Chrome.launch();
try {
  const page = await chrome.page();
  const want = part => !args.only || args.only === part;
  if (want('poster') && !args.probe) { console.log('poster'); await mapGif(page, heroMap(), 'architecture.gif'); }
  if (want('how') && !args.probe) { console.log('how it works'); await mapGif(page, howMap(), 'how-it-works.gif'); }
  if (want('diagrams')) { console.log('diagrams'); await diagrams(page); }
} finally {
  await chrome.close();
}
