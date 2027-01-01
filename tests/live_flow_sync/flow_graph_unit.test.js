'use strict';
// Pure unit tests for the shared live-flow palette & helpers (Node built-in test runner, zero deps).
// Run: node --test tests/live_flow_sync/flow_graph_unit.test.js

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const ROOT = path.resolve(__dirname, '..', '..');

function loadFlow(colorScheme = 'dark') {
  const state = { colorScheme, attrs: {} };
  const sandbox = {
    window: { matchMedia: () => ({ matches: false }) },
    document: {
      documentElement: {
        getAttribute: (k) => (k === 'data-theme' ? (state.colorScheme === 'light' ? 'light' : 'dark') : (state.attrs[k] || null)),
        getPropertyValue: () => '',
      },
      hidden: false,
    },
    getComputedStyle: () => ({ colorScheme: state.colorScheme, getPropertyValue: () => '2.9s' }),
    performance: { now: () => 0 },
    setTimeout, clearTimeout,
    console,
  };
  const code = fs.readFileSync(path.join(ROOT, 'shared/live-flow/flow-graph.js'), 'utf8');
  vm.runInNewContext(code, sandbox, { filename: 'flow-graph.js' });
  return { api: sandbox.window.MyPulseFlowGraph, setScheme: (s) => { state.colorScheme = s; } };
}

test('member palette is Token Monitor verbatim fallbackModelColors (pure, non-vendor hues)', () => {
  const { api } = loadFlow();
  assert.deepEqual(Array.from(api.PALETTE), ['#6ab4f0', '#5fbf8a', '#a57df0', '#d97bc4', '#f0d66a', '#f06a7b']);
});

test('canonical memberColor is stable across refreshes, order, and themes (dark and light)', () => {
  const { api, setScheme } = loadFlow('dark');
  const ids = ['m1', 'm2', 'm3', 'alice-uuid-123', 'bob-uuid-456', 'carol-uuid-789'];
  const darkMap = Object.fromEntries(ids.map(id => [id, api.memberColor(id)]));
  // Reverse lookup order and repeated queries (models SSE refresh churn)
  for (const id of ids.slice().reverse()) {
    for (let i = 0; i < 20; i++) assert.equal(api.memberColor(id), darkMap[id]);
  }
  setScheme('light');
  for (const id of ids) assert.equal(api.memberColor(id), darkMap[id], `canonical identity changed on light theme for ${id}`);
  assert.equal(api.memberColor('m1'), api.memberColor('m1'));
});

test('rails/ports/pulses source color is pure on dark and hue-preserving on light', () => {
  const { api, setScheme } = loadFlow('dark');
  for (const id of ['m1', 'm2', 'm3', 'm4', 'm5', 'm6', 'm7', 'm8']) {
    const darkC = api.memberDisplayColor(id);
    assert.equal(darkC.toLowerCase(), api.memberColor(id).toLowerCase(), 'dark member color must be unmodified palette hex');
    setScheme('light');
    const lightC = api.memberDisplayColor(id);
    assert.match(lightC, /^#[0-9a-f]{6}$/i, 'light display color is hex usable by topologyBeams parseColor and color-mix');
    setScheme('dark');
  }
});

test('displayColor matches Token Monitor lift rule (lum < 42 lifts toward 205 by 0.62)', () => {
  const { api } = loadFlow('dark');
  assert.equal(api.displayColor('#6ab4f0'), '#6ab4f0');
  assert.equal(api.displayColor('#000000'), `rgb(${Math.round(205*0.62)}, ${Math.round(205*0.62)}, ${Math.round(205*0.62)})`);
});

test('hop delays match Token Monitor TOPOLOGY_HOP_DELAY {1:0.16, 2:0.62, 3:1.08}', () => {
  const { api } = loadFlow('dark');
  assert.equal(api.HOP_DELAY.owns, 0.16);
  assert.equal(api.HOP_DELAY.workspace, 0.62);
  assert.equal(api.HOP_DELAY.runs, 1.08);
});

test('shared CSS contains Token Monitor sweep/port/rail parameters and role-mapped animations', () => {
  const css = fs.readFileSync(path.join(ROOT, 'shared/live-flow/flow-graph.css'), 'utf8');
  assert.ok(css.includes('--topo-dur: 2.9s'));
  assert.ok(css.includes('stroke-opacity: var(--fg-rail-op);'));
  assert.ok(css.includes('--fg-rail-op: 0.17'));
  assert.ok(css.includes('--fg-rail-op-active: 0.22'));
  assert.ok(css.includes('stroke-opacity: 0.86; stroke-width: 2.1px;'));
  assert.ok(css.includes('.fg-stage[data-focus="true"] .fg-link:not([data-related="1"]) { opacity: 0.12; }'));
  assert.ok(css.includes('.fg-stage[data-focus="true"] .fg-node:not([data-related="1"]) { opacity: 0.24; }'));
  assert.ok(css.includes('animation-name: fgSweepEmit'));
  assert.ok(css.includes('animation-name: fgSweepPass'));
  assert.ok(css.includes('animation-name: fgSweepArrive'));
  assert.ok(css.includes('animation-name: fgSweepBranch'));
  assert.ok(css.includes('mask-composite: exclude'));
  // Never reduce whole-card opacity outside focus
  assert.ok(!/\.fg-node[^{]*\.fg-stale[^{]*\{[^}]*opacity\s*:/.test(css), 'stale must not reduce card opacity');
  assert.ok(!/\.fg-status-offline[^{]*\{[^}]*opacity\s*:\s*0\./.test(css), 'offline must not reduce card opacity');
});

test('isOpenSession matches backend SessionStatus::is_open() and never conflates device offline/paused/silent with ended', () => {
  const { api } = loadFlow();
  assert.equal(typeof api.isOpenSession, 'function');
  // Backend protocol: Active | Blocked are open (is_open() == true).
  assert.equal(api.isOpenSession({ kind: 'session', status: 'active' }), true);
  assert.equal(api.isOpenSession({ kind: 'session', status: 'blocked' }), true);
  // Completed (ended_at set) and daemon-expired Stale are non-open.
  assert.equal(api.isOpenSession({ kind: 'session', status: 'completed' }), false);
  assert.equal(api.isOpenSession({ kind: 'session', status: 'stale' }), false);
  assert.equal(api.isOpenSession(null), false);
  assert.equal(api.isOpenSession({ kind: 'device', status: 'idle' }), false);
  // Open sessions on offline, paused or silent (unknown) devices MUST remain open.
  for (const devState of ['offline', 'stopped', 'paused', 'unknown']) {
    assert.equal(api.isOpenSession({ kind: 'session', status: 'active', deviceStatus: devState, paused: true, confidence: 'inferred' }), true,
      `open session must not be dropped on device state ${devState}`);
    assert.equal(api.isOpenSession({ kind: 'session', status: 'blocked', deviceStatus: devState, paused: true }), true);
  }
});

test('sessionPriorityRank orders executing (0) -> open active recent (1) -> other open (2)', () => {
  const { api } = loadFlow();
  assert.equal(typeof api.sessionPriorityRank, 'function');
  assert.equal(api.sessionPriorityRank({ kind: 'session', status: 'active' }, { s1: true }, 's1'), 0);
  assert.equal(api.sessionPriorityRank({ kind: 'session', status: 'active' }, { s1: true }, 's2'), 1); // active but not executing
  assert.equal(api.sessionPriorityRank({ kind: 'session', status: 'active', confidence: 'inferred' }, {}, 's3'), 1);
  assert.equal(api.sessionPriorityRank({ kind: 'session', status: 'blocked' }, {}, 's4'), 2);
});

test('typography, 50px card spacing, native single-scroll and zero fold/footer remnants in shared CSS/JS', () => {
  const css = fs.readFileSync(path.join(ROOT, 'shared/live-flow/flow-graph.css'), 'utf8');
  const js = fs.readFileSync(path.join(ROOT, 'shared/live-flow/flow-graph.js'), 'utf8');
  function ruleBlock(sel) {
    const m = new RegExp(sel.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '\\s*\\{([^}]*)\\}').exec(css);
    assert.ok(m, `missing CSS rule for ${sel}`);
    return m[1];
  }
  // Font clarity specs (no text-shadow / stroke / zoom / scale hacks).
  const title = ruleBlock('.fg-title');
  assert.match(title, /font-size:\s*13px/);
  assert.match(title, /font-weight:\s*600/);
  assert.match(title, /line-height:\s*18px/);
  assert.match(title, /color:\s*var\(--text\)/);
  assert.match(title, /opacity:\s*1/);

  const state = ruleBlock('.fg-state');
  assert.match(state, /font-size:\s*11\.5px/);
  assert.match(state, /opacity:\s*1/);

  const colHead = ruleBlock('.fg-col-head');
  assert.match(colHead, /font-size:\s*12px/);
  assert.match(colHead, /font-weight:\s*500/);
  assert.match(colHead, /opacity:\s*1/);
  assert.ok(!/text-transform:\s*uppercase/.test(colHead));

  const colN = ruleBlock('.fg-col-n');
  assert.match(colN, /font-size:\s*12px/);
  assert.match(colN, /font-weight:\s*500/);
  assert.match(colN, /opacity:\s*1/);

  const node = ruleBlock('.fg-node');
  assert.match(node, /height:\s*50px/);
  assert.match(node, /border-radius:\s*10px/);
  assert.match(node, /background:\s*transparent/);

  const list = ruleBlock('.fg-col-list');
  assert.match(list, /row-gap:\s*10px/);
  assert.match(list, /overflow:\s*visible/);
  const col = ruleBlock('.fg-col');
  assert.match(col, /overflow:\s*visible/);

  const scroll = ruleBlock('.fg-scroll');
  assert.match(scroll, /overflow-y:\s*auto/);
  assert.match(scroll, /overflow-anchor:\s*none/);
  assert.ok(css.includes('height: clamp(400px, 50vh, 520px);'));

  // No font-rendering hacks.
  for (const bad of ['text-shadow', '-webkit-text-stroke', 'zoom:']) {
    assert.ok(!css.includes(bad), `forbidden font clarity hack present: ${bad}`);
  }
  // Zero fold / footer UI selectors or JS handlers.
  for (const dead of ['.fg-fold', '.fg-foot', '.fg-linkbtn', 'fg-collapse-btn', 'fg-expand-btn']) {
    assert.ok(!css.includes(dead), `dead fold CSS still present: ${dead}`);
  }
  for (const deadJs of ['expand-all', 'collapse-all', 'collapsedCount', 'groupMeta', 'foldList', 'fg-foot']) {
    assert.ok(!js.includes(deadJs), `dead fold JS still present: ${deadJs}`);
  }
  // JS stride constants match CSS geometry exactly (keeps virtualized spacers pixel-exact).
  assert.ok(js.includes('var CARD_H = 50;') && css.includes('height: 50px;'));
  assert.ok(js.includes('var CARD_GAP = 10;') && css.includes('row-gap: 10px;'));
});
