// 拡張の画面向けの口 (ble_status・ble_ping・bt_local・bt_paired・bt_probe・unknown・origin の検査) の単体テスト。chrome を偽物にして background.js をそのまま読み込む:
//
//   node --test extension/test/      (npm install は要らない)

import assert from 'node:assert/strict';
import { beforeEach, mock, test } from 'node:test';

const event = () => {
  const fns = new Set();
  return { addListener: (f) => fns.add(f), removeListener: (f) => fns.delete(f), emit: (...a) => [...fns].map((f) => f(...a)) };
};

let ports = [];
// 次の connectNative の振る舞い: 'ok' (port を返す) / 'throw'
let connectMode = 'ok';
const onMessageExternal = event();
globalThis.chrome = {
  runtime: {
    lastError: undefined,
    getManifest: () => ({ version: '0.0.1' }),
    onMessageExternal,
    connectNative(name) {
      if (connectMode === 'throw') throw new Error('Invalid native messaging host name specified.');
      const port = { name, sent: [], closed: 0, onMessage: event(), onDisconnect: event() };
      port.postMessage = (m) => port.sent.push(m);
      port.disconnect = () => port.closed++;
      ports.push(port);
      return port;
    },
  },
};
await import('../background.js');

const ORIGIN = 'https://alc.ippoan.org';
/** 画面から 1 通送り、答えを待つ。答えない (無視) ときは null */
const ask = (msg, origin = ORIGIN) => askFrom(msg, { origin, url: `${origin}/tenko`, tab: { id: 7 } });
const askFrom = (msg, sender) =>
  new Promise((resolve) => {
    const [ret] = onMessageExternal.emit(msg, sender, resolve);
    if (ret !== true) setImmediate(() => resolve(null));
  });
// Classic の Bluetooth の依頼 3 つ
const BT = [{ type: 'bt_local' }, { type: 'bt_paired' }, { type: 'bt_probe', address: 'AA:BB:CC:DD:EE:FF' }];
const tick = () => new Promise((r) => setImmediate(r));

beforeEach(() => {
  ports = [];
  connectMode = 'ok';
  chrome.runtime.lastError = undefined;
});

test('alc.ippoan.org 以外からは答えず host も起こさない', async () => {
  for (const origin of ['https://evil.example', 'https://alc.ippoan.org.evil.example', 'http://alc.ippoan.org', 'https://staging.alc.ippoan.org', 'null']) {
    assert.equal(await ask({ type: 'ble_status' }, origin), null, String(origin));
    assert.equal(await ask({ type: 'ble_ping', nonce: '0011223344556677', seconds: 5 }, origin), null, String(origin));
    for (const m of BT) assert.equal(await ask(m, origin), null, `${origin} ${m.type}`);
  }
  // origin の無い送り手 (別の拡張など)
  assert.equal(await askFrom({ type: 'ble_status' }, { id: 'other-extension' }), null);
  assert.equal(ports.length, 0);
});

test('知らない type は unknown', async () => {
  assert.deepEqual(await ask({ type: 'scan' }), { ok: false, error: 'unknown' });
  assert.deepEqual(await ask(null), { ok: false, error: 'unknown' });
  assert.equal(ports.length, 0);
});

test('ble_status: host の版を返し、1 通で切る', async () => {
  const p = ask({ type: 'ble_status' });
  await tick();
  assert.equal(ports.length, 1);
  assert.equal(ports[0].name, 'org.ippoan.ble_presence');
  assert.deepEqual(ports[0].sent, [{ type: 'hello' }]);
  ports[0].onMessage.emit({ type: 'hello', version: '0.0.1' });
  assert.deepEqual(await p, { ok: true, extension_version: '0.0.1', host_version: '0.0.1' });
  assert.equal(ports[0].closed, 1);
});

test('ble_status: host が入っていなければ host_version は null と日本語の error', async () => {
  const p = ask({ type: 'ble_status' });
  await tick();
  chrome.runtime.lastError = { message: 'Specified native messaging host not found.' };
  ports[0].onDisconnect.emit();
  assert.deepEqual(await p, { ok: true, extension_version: '0.0.1', host_version: null, error: 'host が見つかりません。インストーラを入れてください' });
});

test('ble_status: connectNative が投げても答える', async () => {
  connectMode = 'throw';
  const r = await ask({ type: 'ble_status' });
  assert.equal(r.ok, true);
  assert.equal(r.host_version, null);
  assert.match(r.error, /host に繋がりません/);
});

test('ble_status: 10 秒で諦める', async () => {
  mock.timers.enable({ apis: ['setTimeout'] });
  try {
    const p = ask({ type: 'ble_status' });
    await tick();
    mock.timers.tick(9_999);
    await tick();
    let settled = false;
    p.then(() => (settled = true));
    await tick();
    assert.equal(settled, false);
    mock.timers.tick(1);
    assert.deepEqual(await p, { ok: true, extension_version: '0.0.1', host_version: null, error: 'host から答えがありません' });
    assert.equal(ports[0].closed, 1);
  } finally {
    mock.timers.reset();
  }
});

test('ble_ping 成功: nonce を小文字にして渡し、応答をそのまま返す', async () => {
  const p = ask({ type: 'ble_ping', nonce: 'ABCDEF0123456789', seconds: 8 });
  await tick();
  assert.deepEqual(ports[0].sent, [{ type: 'ping', nonce: 'abcdef0123456789', seconds: 8 }]);
  const responses = [
    { t_ms: 120, address: 'AA:BB:CC:DD:EE:FF', rssi: -61, data: '414c4350' + '00'.repeat(16) },
    { t_ms: 220, address: 'AA:BB:CC:DD:EE:FF', rssi: -61, data: '414c4350' + '00'.repeat(16) },
  ];
  ports[0].onMessage.emit({ type: 'ping_result', started_at: '2026-12-21T05:06:07.089Z', responses });
  assert.deepEqual(await p, { ok: true, started_at: '2026-12-21T05:06:07.089Z', responses });
  assert.equal(ports[0].closed, 1);
});

test('ble_ping 失敗: host の error をそのまま返す', async () => {
  const p = ask({ type: 'ble_ping', nonce: '0011223344556677', seconds: 3 });
  await tick();
  ports[0].onMessage.emit({ type: 'error', message: 'Bluetooth がオフです' });
  assert.deepEqual(await p, { ok: false, error: 'Bluetooth がオフです' });
});

test('ble_ping 失敗: host が入っていない', async () => {
  const p = ask({ type: 'ble_ping', nonce: '0011223344556677', seconds: 3 });
  await tick();
  chrome.runtime.lastError = { message: 'Specified native messaging host not found.' };
  ports[0].onDisconnect.emit();
  assert.deepEqual(await p, { ok: false, error: 'host が見つかりません。インストーラを入れてください' });
});

test('ble_ping 失敗: host が答えずに終わった', async () => {
  const p = ask({ type: 'ble_ping', nonce: '0011223344556677', seconds: 3 });
  await tick();
  ports[0].onDisconnect.emit();
  assert.deepEqual(await p, { ok: false, error: 'host が答えずに終了しました' });
});

test('ble_ping 時間切れ: seconds + 10 秒で諦めて切る', async () => {
  mock.timers.enable({ apis: ['setTimeout'] });
  try {
    const p = ask({ type: 'ble_ping', nonce: '0011223344556677', seconds: 20 });
    await tick();
    let settled = false;
    p.then(() => (settled = true));
    mock.timers.tick(29_999);
    await tick();
    assert.equal(settled, false);
    mock.timers.tick(1);
    assert.deepEqual(await p, { ok: false, error: 'host から答えがありません' });
    assert.equal(ports[0].closed, 1);
    // 切った後に届いた答えは無視する
    ports[0].onMessage.emit({ type: 'ping_result', started_at: 'x', responses: [] });
  } finally {
    mock.timers.reset();
  }
});

test('ble_ping 入力の検査: 外れたら host を起こさない', async () => {
  const bad = [
    { nonce: '0011', seconds: 5 },
    { nonce: '00112233445566zz', seconds: 5 },
    { nonce: 1234, seconds: 5 },
    { seconds: 5 },
    { nonce: '0011223344556677', seconds: 0 },
    { nonce: '0011223344556677', seconds: 61 },
    { nonce: '0011223344556677', seconds: 1.5 },
    { nonce: '0011223344556677', seconds: '5' },
    { nonce: '0011223344556677' },
  ];
  for (const m of bad) {
    const r = await ask({ type: 'ble_ping', ...m });
    assert.equal(r.ok, false, JSON.stringify(m));
    assert.match(r.error, /nonce|seconds/);
  }
  assert.equal(ports.length, 0);
  // 端の 1 と 60 は通る
  for (const seconds of [1, 60]) {
    const p = ask({ type: 'ble_ping', nonce: '0011223344556677', seconds });
    await tick();
    ports.at(-1).onMessage.emit({ type: 'ping_result', started_at: 's', responses: [] });
    assert.deepEqual(await p, { ok: true, started_at: 's', responses: [] });
  }
});

test('bt_* 成功: host に 1 通頼み、答えの欄を返して切る', async () => {
  const devices = [{ address: 'AA:BB:CC:DD:EE:FF', name: 'Pixel 7a' }];
  const cases = [
    [{ type: 'bt_local' }, { address: '01:02:03:04:05:06', name: 'MY-PC' }],
    [{ type: 'bt_paired' }, { devices }],
    [{ type: 'bt_paired' }, { devices: [] }],
    [BT[2], { reachable: true, ms: 812, services: 7 }],
    // 届かないのは失敗ではない
    [BT[2], { reachable: false, ms: 5200, services: 0 }],
    [BT[2], { reachable: false, ms: 10_000, services: null }],
  ];
  for (const [msg, result] of cases) {
    const p = ask(msg);
    await tick();
    const port = ports.at(-1);
    assert.equal(port.name, 'org.ippoan.ble_presence');
    assert.deepEqual(port.sent, [msg]);
    port.onMessage.emit({ type: `${msg.type}_result`, ...result });
    assert.deepEqual(await p, { ok: true, ...result });
    assert.equal(port.closed, 1);
  }
});

test('bt_probe: address は大文字にそろえて渡す', async () => {
  const p = ask({ type: 'bt_probe', address: 'aa:bb:cc:dd:ee:0f' });
  await tick();
  assert.deepEqual(ports[0].sent, [{ type: 'bt_probe', address: 'AA:BB:CC:DD:EE:0F' }]);
  ports[0].onMessage.emit({ type: 'bt_probe_result', reachable: true, ms: 1, services: 1 });
  assert.equal((await p).ok, true);
});

test('bt_* 失敗: host の error・入っていない・読めない答え', async () => {
  for (const msg of BT) {
    let p = ask(msg);
    await tick();
    ports.at(-1).onMessage.emit({ type: 'error', message: 'ペアリングされていない機器です' });
    assert.deepEqual(await p, { ok: false, error: 'ペアリングされていない機器です' });

    p = ask(msg);
    await tick();
    ports.at(-1).onMessage.emit({ type: 'hello', version: '0.0.1' });
    assert.deepEqual(await p, { ok: false, error: 'host の答えが読めません' });

    p = ask(msg);
    await tick();
    chrome.runtime.lastError = { message: 'Specified native messaging host not found.' };
    ports.at(-1).onDisconnect.emit();
    assert.deepEqual(await p, { ok: false, error: 'host が見つかりません。インストーラを入れてください' });
    chrome.runtime.lastError = undefined;
  }
});

test('bt_* 時間切れ: bt_local・bt_paired は 10 秒、bt_probe は 20 秒で諦めて切る', async () => {
  mock.timers.enable({ apis: ['setTimeout'] });
  try {
    for (const [i, limit] of [10_000, 10_000, 20_000].entries()) {
      const p = ask(BT[i]);
      await tick();
      let settled = false;
      p.then(() => (settled = true));
      mock.timers.tick(limit - 1);
      await tick();
      assert.equal(settled, false, BT[i].type);
      mock.timers.tick(1);
      assert.deepEqual(await p, { ok: false, error: 'host から答えがありません' });
      assert.equal(ports.at(-1).closed, 1);
    }
  } finally {
    mock.timers.reset();
  }
});

test('bt_probe: address の形が違えば host を起こさない', async () => {
  for (const address of [undefined, null, 12, '', 'AABBCCDDEEFF', 'AA-BB-CC-DD-EE-FF', 'AA:BB:CC:DD:EE', 'AA:BB:CC:DD:EE:FF:00', 'AA:BB:CC:DD:EE:GG', 'AA:BB:CC:DD:EE:FF\n']) {
    const r = await ask({ type: 'bt_probe', address });
    assert.equal(r.ok, false, String(address));
    assert.match(r.error, /address/);
  }
  assert.equal(ports.length, 0);
});
