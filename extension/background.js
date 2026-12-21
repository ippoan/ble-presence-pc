// ble-presence: alc.ippoan.org の画面 → この拡張 → ble-presence-host (native messaging) で、BLE の呼びかけと応答の受信、ペアリング済みの携帯の呼び出し (Classic) を頼む。
// 判定はしない (受けたものをそのまま画面に返す)。秒数は毎回画面から受け取る。
//
//   画面 → { type: 'ble_status' }                     → { ok: true, extension_version, host_version | null, error? }
//   画面 → { type: 'ble_ping', nonce, seconds }        → { ok: true, started_at, responses } | { ok: false, error }
//   画面 → { type: 'bt_local' }                       → { ok: true, address, name } | { ok: false, error }
//   画面 → { type: 'bt_paired' }                      → { ok: true, devices: [{ address, name }] } | { ok: false, error }
//   画面 → { type: 'bt_probe', address }              → { ok: true, reachable, ms, services } | { ok: false, error }
//   画面 → ほかの type                                 → { ok: false, error: 'unknown' }
//   alc.ippoan.org 以外から → 答えない
//
// host は依頼 1 件ごとに connectNative で起こし、1 通送って答え 1 通で切る。

const HOST_NAME = 'org.ippoan.ble_presence';
const ALLOWED_ORIGIN = 'https://alc.ippoan.org';
// host の起動を含めた hello の待ち時間
const STATUS_TIMEOUT_MS = 10_000;
// ping は呼びかけの秒数 + これだけ待つ
const PING_GRACE_MS = 10_000;
// この PC の Bluetooth と、ペアリング済みの一覧の待ち時間
const BT_INFO_TIMEOUT_MS = 10_000;
// 携帯の呼び出しの待ち時間 (host の中の呼び出しは 10 秒まで)
const BT_PROBE_TIMEOUT_MS = 20_000;
const NOT_INSTALLED = 'host が見つかりません。インストーラを入れてください';

/** host を 1 回だけ起こして msg を頼み、答え 1 通 (か時間切れ・切断) で切る */
function askHost(msg, timeoutMs) {
  return new Promise((resolve) => {
    let port;
    let done = false;
    const finish = (r) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      try {
        port?.disconnect();
      } catch {
        // 既に切れている
      }
      resolve(r);
    };
    const timer = setTimeout(() => finish({ ok: false, error: 'host から答えがありません' }), timeoutMs);
    try {
      port = chrome.runtime.connectNative(HOST_NAME);
    } catch (e) {
      return finish({ ok: false, error: hostError(e?.message) });
    }
    port.onMessage.addListener((m) => finish({ ok: true, message: m }));
    port.onDisconnect.addListener(() => finish({ ok: false, error: hostError(chrome.runtime.lastError?.message) }));
    port.postMessage(msg);
  });
}

/** connectNative の失敗の英語を日本語に */
function hostError(message) {
  if (!message) return 'host が答えずに終了しました';
  if (/not found|forbidden/i.test(message)) return NOT_INSTALLED;
  return `host に繋がりません: ${message}`;
}

async function status() {
  const extension_version = chrome.runtime.getManifest().version;
  const r = await askHost({ type: 'hello' }, STATUS_TIMEOUT_MS);
  if (r.ok && r.message?.type === 'hello') return { ok: true, extension_version, host_version: r.message.version };
  const error = r.ok ? (r.message?.type === 'error' ? r.message.message : 'host の答えが読めません') : r.error;
  return { ok: true, extension_version, host_version: null, error };
}

async function ping(nonce, seconds) {
  if (typeof nonce !== 'string' || !/^[0-9a-fA-F]{16}$/.test(nonce)) return { ok: false, error: 'nonce は 16 桁の 16 進で指定してください' };
  if (!Number.isInteger(seconds) || seconds < 1 || seconds > 60) return { ok: false, error: 'seconds は 1〜60 の整数で指定してください' };
  const r = await askHost({ type: 'ping', nonce: nonce.toLowerCase(), seconds }, seconds * 1000 + PING_GRACE_MS);
  if (!r.ok) return r;
  const m = r.message;
  if (m?.type === 'ping_result') return { ok: true, started_at: m.started_at, responses: m.responses };
  if (m?.type === 'error') return { ok: false, error: m.message };
  return { ok: false, error: 'host の答えが読めません' };
}

/** host に Classic の Bluetooth の依頼 msg を頼み、`<type>_result` の答えから pick した欄を返す */
async function bt(msg, timeoutMs, pick) {
  const r = await askHost(msg, timeoutMs);
  if (!r.ok) return r;
  const m = r.message;
  if (m?.type === `${msg.type}_result`) return { ok: true, ...pick(m) };
  if (m?.type === 'error') return { ok: false, error: m.message };
  return { ok: false, error: 'host の答えが読めません' };
}

const btLocal = () => bt({ type: 'bt_local' }, BT_INFO_TIMEOUT_MS, ({ address, name }) => ({ address, name }));

const btPaired = () => bt({ type: 'bt_paired' }, BT_INFO_TIMEOUT_MS, ({ devices }) => ({ devices }));

async function btProbe(address) {
  if (typeof address !== 'string' || !/^[0-9a-fA-F]{2}(:[0-9a-fA-F]{2}){5}$/.test(address)) {
    return { ok: false, error: 'address は AA:BB:CC:DD:EE:FF の形で指定してください' };
  }
  return bt({ type: 'bt_probe', address: address.toUpperCase() }, BT_PROBE_TIMEOUT_MS, ({ reachable, ms, services }) => ({ reachable, ms, services }));
}

chrome.runtime.onMessageExternal.addListener((msg, sender, sendResponse) => {
  if (sender?.origin !== ALLOWED_ORIGIN) return false;
  if (msg?.type === 'ble_status') {
    status().then(sendResponse);
    return true;
  }
  if (msg?.type === 'ble_ping') {
    ping(msg.nonce, msg.seconds).then(sendResponse);
    return true;
  }
  if (msg?.type === 'bt_local') {
    btLocal().then(sendResponse);
    return true;
  }
  if (msg?.type === 'bt_paired') {
    btPaired().then(sendResponse);
    return true;
  }
  if (msg?.type === 'bt_probe') {
    btProbe(msg.address).then(sendResponse);
    return true;
  }
  sendResponse({ ok: false, error: 'unknown' });
  return false;
});
