// SPEC-021-rooms-2 FR-10, AC7: the three cards of the panel "Agent modes" and what a switch does. The model
// lives in shell/app/bridge.js without a DOM and is shown as window.agentModes; the script runs here in a bare
// context like in bridge.test.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import vm from 'node:vm';

const source = await fs.readFile(new URL('../../shell/app/bridge.js', import.meta.url), 'utf8');

function modes() {
  const window = { __TAURI__: { core: { invoke: async () => undefined }, event: { listen: () => Promise.resolve(() => {}) } } };
  const document = { addEventListener: () => {} };
  vm.runInContext(source, vm.createContext({ window, document, crypto: globalThis.crypto, Date, Promise, console }));
  assert.ok(window.agentModes, 'the bridge shows window.agentModes');
  // What the script builds has the prototypes of its own context: compare plain copies.
  const plain = (v) => JSON.parse(JSON.stringify(v));
  const m = window.agentModes;
  return {
    state: (...a) => plain(m.state(...a)),
    cards: (...a) => plain(m.cards(...a)),
    toggle: (...a) => plain(m.toggle(...a)),
    config: (...a) => plain(m.config(...a)),
    canOpen: (...a) => m.canOpen(...a),
    roomLines: (...a) => plain(m.roomLines(...a)),
    roomSpend: (...a) => m.roomSpend(...a),
    roomFrame: (...a) => plain(m.roomFrame(...a)),
    canInvite: (...a) => m.canInvite(...a),
    roomsStale: (...a) => m.roomsStale(...a),
    roomsHelp: (...a) => plain(m.roomsHelp(...a)),
    providerForm: (...a) => m.providerForm(...a),
    limitFrame: (...a) => m.limitFrame(...a),
    roomsTip: (...a) => m.roomsTip(...a),
    advisorModeFrame: (...a) => m.advisorModeFrame(...a),
    advisorRoomFrame: (...a) => m.advisorRoomFrame(...a),
    providerFrame: (...a) => plain(m.providerFrame(...a)),
    providerLine: (...a) => m.providerLine(...a),
    grantLine: (...a) => m.grantLine(...a),
  };
}

const ids = (cards) => cards.map((c) => c.id);
const ALL_READY = { subagents: true, swarm: true, table: true };

test('all three modes are off by default and the swarm and the subagents can be switched and the table is still soon', () => {
  const m = modes();
  for (const cfg of [undefined, null, {}, { SWARM: 'off' }, { SWARM: '' }, { SWARM: 'maybe' }]) {
    const state = m.state(cfg);
    assert.deepEqual(state, { subagents: false, swarm: false, table: false }, JSON.stringify(cfg));
  }
  const cards = m.cards(m.state({}));
  assert.deepEqual(ids(cards), ['subagents', 'swarm', 'table']);
  assert.deepEqual(cards.map((c) => [c.on, c.soon, c.disabled]), [[false, false, false], [false, false, false], [false, true, true]]);
});

test('SWARM=on in the settings turns the swarm card on, capitals and spaces do not matter', () => {
  const m = modes();
  for (const value of ['on', ' ON ', 'On']) assert.equal(m.state({ SWARM: value }).swarm, true, value);
  const swarm = m.cards(m.state({ SWARM: 'on' })).find((c) => c.id === 'swarm');
  assert.equal(swarm.on, true);
});

test('switching the swarm gives the setting to write, a mode that is not ready is refused', () => {
  const m = modes();
  const on = m.toggle(m.state({}), 'swarm', true);
  assert.equal(on.ok, true);
  assert.deepEqual(on.warn, []);
  // The rooms need the named tokens, or the server stops at start: the switch writes both.
  assert.deepEqual(m.config(on.state), { SWARM: 'on', ACCESS_TOKENS: 'on', SUBAGENTS: 'off' });
  const off = m.toggle(on.state, 'swarm', false);
  assert.deepEqual(m.config(off.state), { SWARM: 'off', SUBAGENTS: 'off' });
  for (const id of ['table']) {
    const refused = m.toggle(m.state({}), id, true);
    assert.equal(refused.ok, false, id);
    assert.deepEqual(refused.state, m.state({}), id);
  }
  for (const id of ['', 'nothing', 'constructor', '__proto__']) assert.equal(m.toggle(m.state({}), id, true).ok, false, id);
});

test('subagents turn the swarm on with them, and turning the swarm off turns them off with a warning first', () => {
  const m = modes();
  const sub = m.toggle(m.state({}), 'subagents', true, ALL_READY);
  assert.equal(sub.ok, true);
  assert.deepEqual(sub.state, { subagents: true, swarm: true, table: false });
  assert.deepEqual(sub.warn, []);
  const off = m.toggle(sub.state, 'swarm', false, ALL_READY);
  assert.equal(off.ok, true);
  assert.deepEqual(off.state, { subagents: false, swarm: false, table: false });
  assert.deepEqual(off.warn, ['subagents']);
  // Without subagents nothing is warned about.
  assert.deepEqual(m.toggle({ subagents: false, swarm: true, table: false }, 'swarm', false, ALL_READY).warn, []);
});

test('the table does not depend on the swarm', () => {
  const m = modes();
  const table = m.toggle(m.state({}), 'table', true, ALL_READY);
  assert.deepEqual(table.state, { subagents: false, swarm: false, table: true });
  const swarmOff = m.toggle({ subagents: false, swarm: true, table: true }, 'swarm', false, ALL_READY);
  assert.equal(swarmOff.state.table, true);
  assert.deepEqual(swarmOff.warn, []);
  // The card of a mode that is not ready says "soon" and has a dead switch until the step is accepted.
  assert.deepEqual(m.cards(m.state({}), ALL_READY).map((c) => [c.soon, c.disabled]), [[false, false], [false, false], [false, false]]);
});

test('a room cannot be opened while the swarm is off, and a config that is not loaded yet does not block it', () => {
  const m = modes();
  // A live run: the swarm was off, the button looked alive and nothing happened. The panel must say so instead.
  for (const cfg of [{}, { SWARM: 'off' }, { SWARM: '' }, { SWARM: 'maybe' }]) assert.equal(m.canOpen(cfg), false, JSON.stringify(cfg));
  for (const cfg of [{ SWARM: 'on' }, { SWARM: ' ON ' }]) assert.equal(m.canOpen(cfg), true, JSON.stringify(cfg));
  for (const cfg of [undefined, null]) assert.equal(m.canOpen(cfg), true, String(cfg));
});
// SPEC-021-rooms-3 AC3 (FR-2, FR-4): what the panel asks the server and how a room card reads.
test('the panel opens a room with one phrase for any number of chats: no limit unless the owner sets one, names only when typed', () => {
  const m = modes();
  assert.deepEqual(m.roomFrame('  build  ', '', '', 'ru'), { type: 'room:open', goal: 'build', shared: true, lang: 'ru' }, 'no number and no names: no limit');
  assert.equal(m.roomFrame('g', '', 3, 'ru').seats, 3, 'a number is a limit');
  for (const none of [0, '0', '', 'many', -2]) assert.equal('seats' in m.roomFrame('g', '', none, 'ru'), false, `${none} is no limit`);
  assert.equal(m.roomFrame('g', '', 500, 'en').seats, 63, 'at most 63 chats beside the coordinator');
  const named = m.roomFrame('g', ' Тестировщик , Ревьюер,, ', 5, 'ru');
  assert.deepEqual(named.roles, ['Тестировщик', 'Ревьюер'], 'names win over the number');
  assert.equal('seats' in named, false);
  assert.equal(m.roomFrame('g', 'a,b,c,d,e,f,g,h,i', '', 'en').roles.length, 7, 'seven names at most');
  assert.equal(m.roomFrame('g', '', '', 'en', 'tok-1').coordinator, 'tok-1');
  assert.equal('coordinator' in m.roomFrame('g', '', '', 'en'), false, 'no coordinator token: the coordinator comes by phrase');
});
// SPEC-022 FR-3: the owner sees the spending and what is left on the card.
test('a room card shows what the subagents spent and what is left, and nothing while they are off', () => {
  const m = modes();
  assert.equal(m.roomSpend({}, 'ru'), '');
  const room = { spend: { calls: 5, tokens: 1200, steps: 0, ms: 12400, left: { calls: 0, tokens: null, steps: 7 } } };
  assert.equal(m.roomSpend(room, 'ru'), 'Расход субагентов: вызовы 5 (осталось 0) · токены 1200 (без лимита) · шаги 0 (осталось 7) · время 12 с');
  assert.equal(m.roomSpend(room, 'en'), 'Subagents spent: calls 5 (left 0) · tokens 1200 (no limit) · steps 0 (left 7) · time 12 s');
});
test('a room card lists the members, the free roles and the tasks in words, and the invitation needs live named tokens', () => {
  const m = modes();
  const room = {
    members: [{ name: 'sf-a', role: 'Тестировщик', state: 'joined' }, { name: '', role: 'coordinator', state: 'invited' }],
    free: ['Ревьюер', 'Автор'],
    tasks: [{ id: 1, to: 'sf-a', phase: 'assigned' }],
  };
  assert.deepEqual(m.roomLines(room, 'ru'), {
    members: ['sf-a · Тестировщик · в комнате', 'Координатор · ждёт входа'],
    free: ['Ревьюер', 'Автор'],
    tasks: ['#1 → sf-a · assigned'],
  });
  assert.deepEqual(m.roomLines(room, 'en').members, ['sf-a · Тестировщик · joined', 'Coordinator · waiting to join']);
  assert.deepEqual(m.roomLines({}, 'ru'), { members: [], free: [], tasks: [] });
  assert.equal(m.canInvite([]), false);
  assert.equal(m.canInvite(undefined), false);
  assert.equal(m.canInvite([{ id: 'x' }]), true);
});

// SPEC-021-rooms-3 FR-4: an open panel does not wait for the owner to reopen it: it asks for the rooms by itself
// and redraws only when what it shows is out of date, so that a goal being typed is not lost to a redraw.
test('the panel redraws when a chat took a seat, and not when nothing changed', () => {
  const m = modes();
  const room = { room: 7, goal: 'g', members: [{ name: 'ClickUp', role: 'Участник 1' }] };
  assert.equal(m.roomsStale([room], [room]), false, 'the same rooms: no redraw');
  assert.equal(m.roomsStale([], []), false);
  assert.equal(m.roomsStale([room], [{ ...room, members: [...room.members, { name: 'Claude', role: 'Участник 2' }] }]), true, 'a new chat in the room');
  assert.equal(m.roomsStale([room], []), true, 'a closed room');
});

// SPEC-021-rooms-4 FR-6 (AC5): the check commands of the owner go with the room, one per line.
test('the panel sends the check commands of the owner, one per line', () => {
  const m = modes();
  assert.deepEqual(m.roomFrame('g', '', '', 'ru', '', 'cargo test\n\n  npm run lint  \n').checks, ['cargo test', 'npm run lint']);
  assert.equal('checks' in m.roomFrame('g', '', '', 'ru', '', ' \n '), false, 'an empty field sends no field');
  assert.equal('checks' in m.roomFrame('g', '', '', 'ru'), false, 'no argument sends no field');
  assert.equal(m.roomFrame('g', '', '', 'ru', '', ['a', 'b', 'c', 'd', 'e', 'f', 'g'].join('\n')).checks.length, 5, 'five at most');
});

// The rooms button explains itself in a few lines and says where the full guide is.
test('the rooms help is short, in the language of the window, and names the guide', () => {
  const m = modes();
  for (const lang of ['ru', 'en']) {
    const help = m.roomsHelp(lang);
    assert.ok(help.title.length > 0, `${lang}: a title`);
    assert.equal(help.steps.length, 4, `${lang}: four short steps`);
    assert.ok(help.steps.every((s) => s.length > 10 && s.length < 140), `${lang}: each step is one short line`);
    assert.ok(help.guide.includes('docs/ROOMS.md'), `${lang}: where to read more`);
  }
  assert.notEqual(m.roomsHelp('ru').title, m.roomsHelp('en').title);
  assert.deepEqual(m.roomsHelp('xx'), m.roomsHelp('ru'), 'an unknown language falls back to Russian');
});

// The rooms button is an icon in the header of the window: the words are in its tooltip.
test('the tooltip of the rooms icon says what the rooms are for', () => {
  const m = modes();
  assert.ok(m.roomsTip('ru').includes('Комнаты') && m.roomsTip('ru').length > 30, 'a title and a description');
  assert.ok(m.roomsTip('en').includes('Rooms') || m.roomsTip('en').includes('rooms'), 'English too');
  assert.equal(m.roomsTip('xx'), m.roomsTip('ru'), 'an unknown language falls back to Russian');
});

test('the subagents card follows SUBAGENTS=on only while the swarm is on, and the switch writes both settings', () => {
  const m = modes();
  assert.equal(m.state({ SWARM: 'on', SUBAGENTS: 'on' }).subagents, true);
  assert.equal(m.state({ SWARM: 'on', SUBAGENTS: ' ON ' }).subagents, true);
  assert.equal(m.state({ SWARM: 'off', SUBAGENTS: 'on' }).subagents, false);
  assert.equal(m.state({ SWARM: 'on' }).subagents, false);
  const on = m.toggle(m.state({}), 'subagents', true);
  assert.equal(on.ok, true);
  assert.deepEqual(m.config(on.state), { SWARM: 'on', ACCESS_TOKENS: 'on', SUBAGENTS: 'on' });
  const off = m.toggle(on.state, 'subagents', false);
  assert.deepEqual(m.config(off.state), { SWARM: 'on', ACCESS_TOKENS: 'on', SUBAGENTS: 'off' });
});

test('a provider is saved from what the owner typed: models with kinds and the flag of tools, a key only when typed', () => {
  const m = modes();
  const form = { id: ' p ', base_url: 'https://x.example/v1', key: '', models: 'plain, deep:review+quick, raw/notools, mix:writing/notools, ,:quick', rpm: '2', rph: '' };
  assert.deepEqual(m.providerFrame(form), {
    type: 'provider:set', id: 'p', base_url: 'https://x.example/v1', rpm: 2, rph: 0,
    models: ['plain', { name: 'deep', kinds: ['review', 'quick'] }, { name: 'raw', tools: false }, { name: 'mix', kinds: ['writing'], tools: false }],
  });
  assert.equal(m.providerFrame({ ...form, key: ' sk-1 ' }).key, 'sk-1');
  assert.equal('key' in m.providerFrame(form), false);
  for (const bad of [{ id: '' }, { base_url: ' ' }, { rpm: 'x' }, { rph: '-1' }, { rpm: '1.5' }]) {
    assert.equal(m.providerFrame({ ...form, ...bad }).error, 'bad', JSON.stringify(bad));
  }
});

test('a provider line tells the models, the key, the limits and the trouble in words', () => {
  const m = modes();
  const w = { pModelsWord: 'models', pKeyOk: 'key is set', pNoKey: 'no key' };
  const row = { id: 'p', base_url: 'https://x.example/v1', models: ['a', 'b'], rpm: 2, rph: 0, has_key: true };
  assert.equal(m.providerLine(row, w), 'p \u00b7 https://x.example/v1 \u00b7 2 models \u00b7 key is set \u00b7 RPM 2');
  assert.equal(m.providerLine({ ...row, has_key: false, rph: 9, trouble: 'check the key' }, w), 'p \u00b7 https://x.example/v1 \u00b7 2 models \u00b7 no key \u00b7 RPM 2 \u00b7 RPH 9 \u00b7 check the key');
});

test('a grant is shown with its number, folder, level, every command, the browser and the steps', () => {
  const m = modes();
  const w = { gNoCommands: 'no commands', gBrowserOn: 'browser: here', gBrowserOff: 'no browser', gSteps: 'steps', gNoLimit: 'no limit' };
  const grant = { id: 4, service: 's', model: 'm', folder: 'C:\\work', access: 'write', commands: ['cargo test', 'git status'], browser: true, steps: 12 };
  assert.equal(m.grantLine(grant, w), '#4 \u00b7 s/m \u00b7 C:\\work \u00b7 write \u00b7 cargo test; git status \u00b7 browser: here \u00b7 steps 12');
  assert.equal(m.grantLine({ ...grant, commands: [], browser: false, steps: 0 }, w), '#4 \u00b7 s/m \u00b7 C:\\work \u00b7 write \u00b7 no commands \u00b7 no browser \u00b7 steps no limit');
});

test('the setting of the advisor takes only allowed, confirm or off and the grant of a room is a plain flag', () => {
  const m = modes();
  for (const mode of ['allowed', 'confirm', 'off']) assert.deepEqual(JSON.parse(JSON.stringify(m.advisorModeFrame(mode))), { type: 'room:advisor_mode', mode });
  for (const bad of ['', 'ON', 'yes', undefined, null]) assert.equal(m.advisorModeFrame(bad), null);
  assert.deepEqual(JSON.parse(JSON.stringify(m.advisorRoomFrame(3, true))), { type: 'room:advisor', room: 3, grant: true });
  assert.deepEqual(JSON.parse(JSON.stringify(m.advisorRoomFrame(3, false))), { type: 'room:advisor', room: 3, grant: false });
  assert.deepEqual(JSON.parse(JSON.stringify(m.advisorRoomFrame(3, 'true'))), { type: 'room:advisor', room: 3, grant: false });
});

test('a line of a provider fills the form the way it was typed, and the form gives the same models back', () => {
  const m = modes();
  const plain = (v) => JSON.parse(JSON.stringify(v));
  const row = { id: 'p', base_url: 'https://x.example/v1', models: ['plain', { name: 'deep', kinds: ['review', 'quick'], tools: false }, { name: 'mid', kinds: ['writing'] }], rpm: 2, rph: 0 };
  const form = plain(m.providerForm(row));
  assert.deepEqual(form, { id: 'p', base_url: 'https://x.example/v1', models: 'plain, deep:review+quick/notools, mid:writing', rpm: '2', rph: '' });
  const frame = plain(m.providerFrame(form));
  assert.deepEqual(frame.models, ['plain', { name: 'deep', kinds: ['review', 'quick'], tools: false }, { name: 'mid', kinds: ['writing'] }]);
  assert.equal(frame.rpm, 2);
  assert.equal(frame.rph, 0);
  assert.equal(frame.key, undefined);
  assert.deepEqual(plain(m.providerForm({ id: 'q' })), { id: 'q', base_url: '', models: '', rpm: '', rph: '' });
});

test('the limit of answers an hour is digits or nothing, and nothing is no limit', () => {
  const m = modes();
  const plain = (v) => JSON.parse(JSON.stringify(v));
  assert.deepEqual(plain(m.limitFrame(' 40 ')), { type: 'provider:limits', answers_per_hour: 40 });
  assert.deepEqual(plain(m.limitFrame('')), { type: 'provider:limits', answers_per_hour: 0 });
  assert.deepEqual(plain(m.limitFrame(undefined)), { type: 'provider:limits', answers_per_hour: 0 });
  for (const bad of ['x', '-1', '4.5', '1234567890', '4 0']) assert.equal(m.limitFrame(bad), null, bad);
});

test('the kinds of a model are written in small letters whatever the owner typed', () => {
  const m = modes();
  const plain = (v) => JSON.parse(JSON.stringify(v));
  const frame = plain(m.providerFrame({ id: 'p', base_url: 'https://x.example/v1', models: 'deep: Review + QUICK', rpm: '', rph: '' }));
  assert.deepEqual(frame.models, [{ name: 'deep', kinds: ['review', 'quick'] }]);
});