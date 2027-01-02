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

// ---- Member palette collision-freedom, stability & path identity (R9) ----

function hslOfHex(hex) {
  const n = parseInt(hex.slice(1), 16);
  let r = ((n >> 16) & 255) / 255, g = ((n >> 8) & 255) / 255, b = (n & 255) / 255;
  const max = Math.max(r, g, b), min = Math.min(r, g, b);
  let h = 0, s = 0; const l = (max + min) / 2;
  if (max !== min) {
    const d = max - min;
    s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
    if (max === r) h = (g - b) / d + (g < b ? 6 : 0);
    else if (max === g) h = (b - r) / d + 2;
    else h = (r - g) / d + 4;
    h /= 6;
  }
  return [h * 360, s, l];
}

function relLuminance(hex) {
  const n = parseInt(hex.slice(1), 16);
  const ch = [(n >> 16) & 255, (n >> 8) & 255, n & 255].map(v => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  });
  return 0.2126 * ch[0] + 0.7152 * ch[1] + 0.0722 * ch[2];
}

function contrastRatio(hex1, hex2) {
  const l1 = relLuminance(hex1), l2 = relLuminance(hex2);
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
}

test('normalizeMemberId unifies bare and member:-prefixed ids; NEUTRAL never occupies a palette hue', () => {
  const { api } = loadFlow('dark');
  assert.equal(api.normalizeMemberId('mem_a'), 'mem_a');
  assert.equal(api.normalizeMemberId('member:mem_a'), 'mem_a');
  assert.equal(api.normalizeMemberId('member:member:mem_a'), 'mem_a');
  assert.equal(api.normalizeMemberId('  member:mem_b  '), 'mem_b');
  assert.equal(api.normalizeMemberId(''), null);
  assert.equal(api.normalizeMemberId(null), null);
  assert.equal(api.normalizeMemberId(undefined), null);
  assert.equal(api.memberColor('member:abc'), api.memberColor('abc'));
  const neutral = api.memberColor(null);
  assert.ok(!api.PALETTE.includes(neutral), 'unattributed NEUTRAL must not be one of the 6 member colors');
  assert.ok(!api.PALETTE.includes(api.memberColor('').toLowerCase()));
  assert.equal(api.memberDisplayColor(null), neutral, 'dark display color for null is neutral gray');
});

test('allocator guarantees zero collisions whenever active members <= PALETTE capacity (even adversarial hashes)', () => {
  const { api } = loadFlow('dark');
  assert.equal(api.PALETTE.length, 6, 'Token Monitor native palette stays 6 colors');
  const alloc = api.createMemberPaletteAllocator();

  // Adversarial: find 40 distinct ids that ALL hash to slot 0 under pure FNV-1a % 6.
  const colliding = [];
  for (let i = 0; colliding.length < 40; i++) {
    const id = 'collision-probe-' + i;
    if (api.PALETTE.indexOf(api.memberColor(id)) === 0) colliding.push(id);
  }
  for (const size of [1, 2, 3, 4, 5, 6]) {
    const a = api.createMemberPaletteAllocator();
    a.reconcile(colliding.slice(0, size));
    const colors = colliding.slice(0, size).map(id => a.canonicalColor(id));
    assert.equal(new Set(colors).size, size, `size ${size}: all colliding-hash members must get distinct slots`);
    for (const c of colors) assert.ok(api.PALETTE.includes(c), 'assigned color must come from native PALETTE');
  }

  // Random trials across sizes 1..6
  let seed = 123456789;
  const rnd = () => { seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0; return seed / 4294967296; };
  for (let t = 0; t < 200; t++) {
    const size = 1 + Math.floor(rnd() * 6);
    const ids = [];
    for (let k = 0; k < size; k++) ids.push('team-' + Math.floor(rnd() * 1e9) + '-' + k);
    alloc.reconcile(ids);
    const colors = ids.map(id => alloc.canonicalColor(id));
    assert.equal(new Set(colors).size, size, `trial ${t} size ${size} must be collision-free`);
    assert.equal(new Set(ids.map(id => alloc.slotFor(id))).size, size, 'slotFor must also be distinct');
  }
});

test('allocator keeps incumbents stable across refresh, shuffle, newcomer joins, and temporary absence', () => {
  const { api } = loadFlow();
  const alloc = api.createMemberPaletteAllocator();
  const five = ['mem_c74672cf937f', 'mem_498af002d13a', 'mem_1cec5163b5bc', 'mem_dfa9a56a9e13', 'mem_0915961cf2d0'];
  alloc.reconcile(five);
  const snap = Object.fromEntries(five.map(id => [id, alloc.canonicalColor(id)]));

  // Refresh + arbitrary order churn (100x)
  for (let i = 0; i < 100; i++) {
    const shuffled = five.slice().sort(() => Math.random() - 0.5);
    alloc.reconcile(shuffled);
    for (const id of five) assert.equal(alloc.canonicalColor(id), snap[id], 'refresh/reorder must not change member color');
  }

  // 6th member joins -> all 5 incumbents keep exact colors, all 6 distinct
  const sixth = 'member-sixth-joining';
  alloc.reconcile([sixth].concat(five.slice().reverse()));
  for (const id of five) assert.equal(alloc.canonicalColor(id), snap[id], '6th joiner must never bump an incumbent');
  assert.equal(new Set(five.concat(sixth).map(id => alloc.canonicalColor(id))).size, 6, 'all 6 active members distinct');

  // Filter/subset down to 3 members and back -> all 6 return to exact original slots (soft hold)
  const subset3 = [five[0], five[2], sixth];
  alloc.reconcile(subset3);
  for (const id of subset3) assert.ok(api.PALETTE.includes(alloc.canonicalColor(id)));
  alloc.reconcile(five.concat(sixth));
  for (const id of five) assert.equal(alloc.canonicalColor(id), snap[id], 'temporarily filtered-out member must recover slot');
  assert.equal(alloc.canonicalColor(sixth), api.PALETTE[alloc.slotFor(sixth)]);
  assert.equal(new Set(five.concat(sixth).map(id => alloc.canonicalColor(id))).size, 6);
});

test('allocator soft-held slots are only yielded under active capacity pressure, memory stays bounded, overflow never bumps incumbents', () => {
  const { api } = loadFlow();
  const alloc = api.createMemberPaletteAllocator();
  // Case A: 4 active + 1 soft-held = 5 occupied slots, 1 UNRESERVED free slot remains.
  // Newcomer H joins -> must take the unreserved free slot, NOT evict G's soft reservation.
  const g = 'member-g-soft';
  const four = ['a1', 'b2', 'c3', 'd4'];
  alloc.reconcile([g].concat(four)); // 5 active -> 5 distinct slots, 1 unreserved free
  const gSlot = alloc.slotFor(g);
  alloc.reconcile(four); // G absent -> G's slot softly held, 4 active + 1 soft = 5 occupied
  assert.equal(alloc.slotFor(g), gSlot, 'absent member slot must stay softly reserved when free');
  const h = 'h6-newcomer';
  alloc.reconcile(four.concat([h])); // 5 active <= 6 -> H gets the unreserved free slot
  assert.notEqual(alloc.slotFor(h), gSlot, 'newcomer must prefer unreserved free slot over soft-held slot');
  assert.equal(alloc.slotFor(g), gSlot, 'G soft reservation preserved while an unreserved slot existed');
  assert.equal(new Set(four.concat([h]).map(id => alloc.canonicalColor(id))).size, 5);

  // Case B: G still soft-held? G might already be evicted if full; construct fresh allocator to be explicit.
  const allocB = api.createMemberPaletteAllocator();
  const five = ['a1', 'b2', 'c3', 'd4', 'e5'];
  allocB.reconcile([g].concat(five)); // 6 active -> all 6 slots owned
  const gSlotB = allocB.slotFor(g);
  allocB.reconcile(five); // 5 active + 1 soft-held G = all 6 slots occupied, 0 unreserved free
  allocB.reconcile(five.concat([h])); // 6 active (<= capacity) -> H MUST get a unique slot even if G's soft hold is yielded
  const active6 = five.concat([h]);
  assert.equal(new Set(active6.map(id => allocB.canonicalColor(id))).size, 6, 'active members (6 <= capacity) must always be collision-free');

  const incumbentColors = Object.fromEntries(active6.map(id => [id, allocB.canonicalColor(id)]));
  // Overflow: 9 active members (>6 capacity) -> incumbents never change; refresh/shuffle/newcomer keeps colors sticky
  const nine = active6.concat(['i7', 'j8', 'k9']);
  allocB.reconcile(nine);
  for (const id of active6) assert.equal(allocB.canonicalColor(id), incumbentColors[id], 'overflow must not bump existing incumbents');
  const snap9 = Object.fromEntries(nine.map(id => [id, allocB.canonicalColor(id)]));
  for (let t = 0; t < 30; t++) {
    allocB.reconcile(nine.slice().sort(() => Math.random() - 0.5));
    for (const id of nine) assert.equal(allocB.canonicalColor(id), snap9[id], 'overflow colors must be sticky on refresh');
  }

  // Memory boundedness under heavy historical churn (4000 distinct ids over 500 rounds, <=6 active each round)
  const active4 = nine.slice(0, 4);
  for (let r = 0; r < 500; r++) {
    const batch = active4.concat(Array.from({ length: 8 }, (_, k) => `hist-${r}-${k}`));
    allocB.reconcile(batch);
    assert.ok(allocB.size() <= Math.max(batch.length, 6), `allocator size ${allocB.size()} must stay bounded by max(|active|, 6)`);
    // Even under churn, whenever active batch is small (<=6 here active4 is 4), the 4 incumbents stay collision-free
    assert.equal(new Set(active4.map(id => allocB.canonicalColor(id))).size, 4);
  }
});

test('allocator fresh-load assignment is deterministic regardless of member order (Web/Desktop initial agreement)', () => {
  const { api } = loadFlow();
  const ids = ['mem_c74672cf937f', 'mem_498af002d13a', 'mem_1cec5163b5bc', 'mem_dfa9a56a9e13', 'mem_0915961cf2d0', 'mem_extra_06'];
  const maps = [];
  for (const perm of [ids, ids.slice().reverse(), [ids[3], ids[0], ids[5], ids[2], ids[1], ids[4]]]) {
    const a = api.createMemberPaletteAllocator();
    a.reconcile(perm);
    maps.push(Object.fromEntries(ids.map(id => [id, a.canonicalColor(id)])));
  }
  assert.deepEqual(maps[1], maps[0]);
  assert.deepEqual(maps[2], maps[0]);
});

test('light theme display colors keep native hues, stay distinct across all 6 palette slots, and meet >=3:1 contrast on white', () => {
  const darkEnv = loadFlow('dark');
  const lightEnv = loadFlow('light');
  const lightColors = [];
  darkEnv.api.PALETTE.forEach((hex, idx) => {
    const darkC = darkEnv.api.effectiveColor(hex);
    const lightC = lightEnv.api.effectiveColor(hex);
    lightColors.push(lightC);
    assert.equal(darkC.toLowerCase(), hex.toLowerCase(), 'dark must be verbatim Token Monitor hex');
    const [h0, s0] = hslOfHex(hex);
    const [h1, s1, l1] = hslOfHex(lightC);
    const dh = Math.min(Math.abs(h1 - h0), 360 - Math.abs(h1 - h0));
    assert.ok(dh < 1.5, `slot ${idx} hue shift on light ${dh} must be < 1.5 deg`);
    assert.ok(s1 >= s0 - 0.02, `slot ${idx} saturation preserved on light`);
    assert.ok(l1 <= 0.345, `slot ${idx} light lightness ${l1} capped for legibility`);
    const ratio = contrastRatio(lightC, '#ffffff');
    const ratioCard = contrastRatio(lightC, '#f5f5f4');
    assert.ok(ratio >= 3.0 && ratioCard >= 3.0, `slot ${idx} light color ${lightC} contrast white=${ratio.toFixed(2)} card=${ratioCard.toFixed(2)} must be >= 3:1`);
  });
  assert.equal(new Set(lightColors.map(c => c.toLowerCase())).size, 6, 'all 6 light display colors remain mutually distinct');
  assert.ok(!lightColors.includes(lightEnv.api.memberDisplayColor(null).toLowerCase()), 'neutral light color distinct from palette');
});

test('flow-graph.js uses canonical bare member id for session/device/member/rails and instance display colors everywhere', () => {
  const js = fs.readFileSync(path.join(ROOT, 'shared/live-flow/flow-graph.js'), 'utf8');
  assert.ok(js.includes('var om = nodeMemberId(id); // canonical BARE member id'), 'session flow must use nodeMemberId(id)');
  assert.ok(!js.includes('var om = idx.sessionMember[id] || d.member_id'), 'prefixed session member hash bug must be gone');
  assert.ok(js.includes('function memberDisplayColorOf(memberId)'), 'instance display helper must exist');
  assert.ok(js.includes('color = memberDisplayColorOf(om);'), 'edgeFlow color must come from instance display color');
  assert.ok(!js.includes('var c = memberColor(nodeMemberId(m.id))'), 'tooltip repo swatches must use memberDisplayColorOf');
  assert.ok(js.includes('paletteAllocator.reconcile(memberUniverse);'), 'palette must reconcile on graph update');
});

// ---- R9 member palette stability scenarios (final acceptance) ----
// Scope note: the sticky allocator lives inside one flow-graph JS instance and is
// intentionally stateful so incumbents never move when a newcomer joins. Fresh
// instances (page refresh, App restart, Web + Desktop first load) are deterministic
// for a given visible member set and array-order independent. Cross-client
// differences can still arise when (a) a long-lived client with incremental join
// history coexists with a freshly loaded one, or (b) different viewers receive
// different member sets because crates/mypulse-server/src/graph.rs hides quiet
// members without visible devices/work. These are documented in
// docs/live-flow-shared-visual.md §14.5 and are NOT fixed with backend protocol
// changes in this round.

test('palette stable across refresh/restart, Web/Desktop fresh load (any order), and instance isolation', () => {
  const { api } = loadFlow();
  let seed = 20270102;
  const rnd = () => { seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0; return seed / 4294967296; };
  const shuffle = (a) => a.slice().sort(() => rnd() - 0.5);
  const snap = (alloc, ids) => Object.fromEntries(ids.map(id => [id, alloc.canonicalColor(id)]));
  for (let t = 0; t < 60; t++) {
    const n = 1 + Math.floor(rnd() * 6);
    const ids = Array.from({ length: n }, (_, k) => 'mem_restart_' + t + '_' + k);
    const ref = api.createMemberPaletteAllocator(); ref.reconcile(shuffle(ids));
    const refMap = snap(ref, ids);
    for (let r = 0; r < 4; r++) {
      const fresh = api.createMemberPaletteAllocator(); fresh.reconcile(shuffle(ids));
      assert.deepEqual(snap(fresh, ids), refMap, 'fresh client/restart must match for same member set in any order');
    }
  }
  // Two instances on the same page do not share state.
  const A = api.createMemberPaletteAllocator(), B = api.createMemberPaletteAllocator();
  const ids = ['i1', 'i2', 'i3', 'i4'];
  A.reconcile(ids); const aMap = snap(A, ids);
  B.reconcile(['other_member']); // unrelated universe on B
  assert.deepEqual(snap(A, ids), aMap, 'B activity must not mutate A');
  const B2 = api.createMemberPaletteAllocator(); B2.reconcile(shuffle(ids));
  assert.deepEqual(snap(B2, ids), aMap, 'fresh instance unaffected by other instance history');
});

test('join/leave/rejoin within capacity never moves incumbents, stays collision-free, and filter restore keeps slots', () => {
  const { api } = loadFlow();
  let seed = 424242;
  const rnd = () => { seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0; return seed / 4294967296; };
  for (let t = 0; t < 25; t++) {
    const alloc = api.createMemberPaletteAllocator();
    let active = ['base_a', 'base_b', 'base_c'];
    alloc.reconcile(active);
    const lastKnown = Object.fromEntries(active.map(id => [id, alloc.canonicalColor(id)]));
    for (let step = 0; step < 10; step++) {
      const before = Object.fromEntries(active.map(id => [id, alloc.canonicalColor(id)]));
      if (active.length < 6 && (rnd() < 0.55 || active.length <= 1)) {
        const newcomer = 'join_' + t + '_' + step;
        active = active.concat([newcomer]).sort(() => rnd() - 0.5);
        alloc.reconcile(active);
        for (const id of Object.keys(before)) assert.equal(alloc.canonicalColor(id), before[id], 'incumbent moved on join');
        lastKnown[newcomer] = alloc.canonicalColor(newcomer);
      } else if (rnd() < 0.5 || active.length <= 1) {
        const gone = active[Math.floor(rnd() * active.length)];
        active = active.filter(x => x !== gone);
        alloc.reconcile(active);
        for (const id of active) assert.equal(alloc.canonicalColor(id), before[id], 'incumbent moved on leave');
      } else {
        const absent = Object.keys(lastKnown).filter(x => !active.includes(x));
        if (!absent.length || active.length >= 6) continue;
        const back = absent[0];
        active = active.concat([back]);
        alloc.reconcile(active);
        for (const id of active) if (id !== back) assert.equal(alloc.canonicalColor(id), before[id], 'incumbent moved on rejoin');
        // With capacity available (<=6 active), returning member must stay distinct.
        assert.equal(new Set(active.map(id => alloc.canonicalColor(id))).size, active.length, 'rejoin collision');
      }
      const colors = active.map(id => alloc.canonicalColor(id));
      assert.equal(new Set(colors).size, colors.length, `timeline ${t} step ${step}: active members <=6 must be collision-free`);
      // Filter down to a subset then restore -> exact original slots for members <=6
      const full = Object.fromEntries(active.map(id => [id, alloc.canonicalColor(id)]));
      const subset = active.slice(0, Math.max(1, active.length - 1));
      alloc.reconcile(subset);
      alloc.reconcile(active.slice().reverse());
      assert.deepEqual(Object.fromEntries(active.map(id => [id, alloc.canonicalColor(id)])), full, 'filter/sort roundtrip changed colors');
    }
  }
});

test('overflow beyond 6 keeps incumbents sticky and returning to <=6 yields 6 distinct colors', () => {
  const { api } = loadFlow();
  for (let t = 0; t < 25; t++) {
    const alloc = api.createMemberPaletteAllocator();
    const six = Array.from({ length: 6 }, (_, k) => `own_${t}_${k}`);
    alloc.reconcile(six);
    const sixMap = Object.fromEntries(six.map(id => [id, alloc.canonicalColor(id)]));
    assert.equal(new Set(Object.values(sixMap)).size, 6);
    const extra = [`ovf_${t}_a`, `ovf_${t}_b`, `ovf_${t}_c`];
    const eight = six.concat(extra.slice(0, 2));
    alloc.reconcile(eight.slice().reverse());
    for (const id of six) assert.equal(alloc.canonicalColor(id), sixMap[id], 'overflow moved an incumbent');
    // Shuffle refresh in overflow keeps sticky colors
    const snapEight = Object.fromEntries(eight.map(id => [id, alloc.canonicalColor(id)]));
    alloc.reconcile(eight.slice().sort(() => Math.random() - 0.5));
    assert.deepEqual(Object.fromEntries(eight.map(id => [id, alloc.canonicalColor(id)])), snapEight, 'overflow refresh instability');
    // Drop two members -> back to 6 active: distinct & owned incumbents unchanged
    const remain = eight.slice(0, 6).concat(extra.slice(2)); // six owners + 1 overflow = 7 -> need 6
    const backToSix = remain.slice(0, 6);
    alloc.reconcile(backToSix);
    assert.equal(new Set(backToSix.map(id => alloc.canonicalColor(id))).size, 6, 'back to 6 active must be collision-free');
    for (const id of six) assert.equal(alloc.canonicalColor(id), sixMap[id], 'owned incumbent changed when returning <=6');
  }
});
