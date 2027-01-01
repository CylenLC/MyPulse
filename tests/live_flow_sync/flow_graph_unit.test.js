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
