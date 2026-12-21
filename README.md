# ble-presence-pc

個人の Windows PC で、本人のスマホが近くにあるかを BLE の呼びかけ・応答で確かめる Chrome 拡張 + host (試作)。
Refs [ippoan/alc-app#1228](https://github.com/ippoan/alc-app/issues/1228)

alc-app の画面のボタン → この拡張 → host が BLE で呼びかけ、スマホの試作アプリ ([ippoan/ble-presence-android](https://github.com/ippoan/ble-presence-android)) の応答を受けて、**受けたものをそのまま**画面に返す。
署名の検算・判定・閾値は画面 (alc-app) がやる。host と拡張は判定をせず、秒数などの数値も毎回画面から受け取る。

| フォルダ | 中身 |
|---|---|
| `host/` | native messaging の `ble-presence-host` (Rust)。`protocol.rs` が OS に依存しない部分 (枠・検査・組み立て・判定・JSON とテスト)、`ble_windows.rs` が WinRT の BLE、`bt_windows.rs` が WinRT の Classic (携帯の呼び出し) |
| `extension/` | Chrome 拡張 (MV3)。`alc.ippoan.org` から呼ばれ、依頼 1 件ごとに host を起こす |
| `installer/` | per-user の MSI (管理者権限なし) |

対象は Windows 10 以降 (Windows 7 向けは作らない)。

## 入れ方

Chrome を使う Windows のユーザーで行う (管理者権限は要らない)。

1. Release (または CI の artifact `ble-presence-windows`) の `ble-presence-host.msi` をダブルクリックして入れる。
   host を `%LOCALAPPDATA%\ble-presence\ble-presence-host.exe` に置き、
   `HKCU\Software\Google\Chrome\NativeMessagingHosts\org.ippoan.ble_presence` に登録し、
   拡張を `%LOCALAPPDATA%\ble-presence\extension` に置く。最後の画面に拡張のフォルダのパスが出る
2. `chrome://extensions` → 右上の「デベロッパー モード」を ON → 「パッケージ化されていない拡張機能を読み込む」で
   `%LOCALAPPDATA%\ble-presence\extension` を選ぶ (MSI の最後の画面の [完了] で開くフォルダをドラッグ&ドロップしてもよい)。
   MSI を使わずに試すときは `ble-presence-extension.zip` を展開したフォルダを読み込む (host は別に要る)
3. 拡張の ID が **`lianbigglihkamponggnblemkpjfdomp`** であること (manifest の `key` で固定。違うと host に繋がらない)

外すとき: 「アプリ」の一覧から「ble-presence スマホの近接確認」をアンインストール (登録と `%LOCALAPPDATA%\ble-presence` を消す) のあと、`chrome://extensions` で削除。

## メッセージ

### 画面 → 拡張 (`chrome.runtime.sendMessage("lianbigglihkamponggnblemkpjfdomp", …)`。`https://alc.ippoan.org` 以外からは答えない)

| 送る | 答え |
|---|---|
| `{ type: "ble_status" }` | `{ ok: true, extension_version, host_version }`。host が起動できなければ `host_version: null` と `error` (日本語)。拡張の待ちは 10 秒 |
| `{ type: "ble_ping", nonce: "<16 桁の 16 進>", seconds: <1〜60 の整数> }` | 成功 `{ ok: true, started_at: "<ISO8601>", responses: [{ t_ms, address, rssi, data }] }` / 失敗 `{ ok: false, error: "<日本語>" }`。拡張の待ちは `seconds + 10` 秒 |
| `{ type: "bt_local" }` | この PC の Bluetooth の既定のアダプタ: `{ ok: true, address, name: "<PC の名前>" }`。拡張の待ちは 10 秒 |
| `{ type: "bt_paired" }` | Classic でペアリング済みの機器 (近くに無くても載る): `{ ok: true, devices: [{ address, name }] }`。拡張の待ちは 10 秒 |
| `{ type: "bt_probe", address: "AA:BB:CC:DD:EE:FF" }` | ペアリング済みの携帯を 1 回呼び出す: `{ ok: true, reachable: true \| false, ms: <整数>, services: <件数> }`。呼び出しは 10 秒まで、拡張の待ちは 20 秒 |
| ほかの `type` | `{ ok: false, error: "unknown" }` |

- `responses` は company id `0xFFFF` の manufacturer data が `"ALCP"` で始まるものだけを受けた順に、重複も全部。
  `t_ms` は呼びかけ開始からの ms、`address` は `AA:BB:CC:DD:EE:FF`、`rssi` は dBm、`data` は company id の後ろの中身 (小文字の 16 進)
- nonce は大文字・小文字どちらも受け、小文字にそろえて使う
- `bt_*` の失敗も `{ ok: false, error: "<日本語>" }`。`address` は大文字で返し、受けるときは大文字・小文字どちらもよい
- `bt_probe` は Classic の SDP の問い合わせ (キャッシュを使わない) に答えたかだけを見る。携帯が答えないのは `reachable: false`。
  Windows は携帯が答えなくても「成功・サービス 0 件」を返すので、1 件以上見つかったときだけ `true`。`services` はその件数 (切り分け用。時間切れなどで読めなければ `null`)
  ペアリングされていない機器 (「ペアリングされていない機器です」) などは `ok: false`
- PC の Bluetooth がオフのとき、`bt_*` は 3 つとも `ok: false` (「Bluetooth がオフです」)
- `bt_paired` の `devices: []` は、ペアリング済みの機器が 1 台も無いときだけ。一部の機器を読めなければ読めた分だけを返し、
  在るのに 1 台も読めなければ `ok: false`
- 失敗の例: 「Bluetooth がオフです」「この PC には Bluetooth がありません」「この OS では使えません」「host が見つかりません。インストーラを入れてください」

### 拡張 ↔ host (native messaging `org.ippoan.ble_presence`。4 バイトの長さ + UTF-8 JSON)

依頼 1 件ごとに `connectNative` で起こし、1 通送って答え 1 通で切る。

| 拡張 → host | host → 拡張 |
|---|---|
| `{ type: "hello" }` | `{ type: "hello", version }` |
| `{ type: "ping", nonce, seconds }` | `{ type: "ping_result", started_at, responses }` / `{ type: "error", message }` |
| `{ type: "bt_local" }` | `{ type: "bt_local_result", address, name }` / `error` |
| `{ type: "bt_paired" }` | `{ type: "bt_paired_result", devices }` / `error` |
| `{ type: "bt_probe", address }` | `{ type: "bt_probe_result", reachable, ms, services }` / `error` |

host も nonce (16 桁の 16 進)・seconds (1〜60 の整数)・address の形を検査し、外れたら `error`。hello 以外は、答える前に拡張が切ったら待たずに終わる。

### BLE (確定。変えない)

- 呼びかけ (PC → スマホ): manufacturer data、company id `0xFFFF`、中身 `"ALCQ"` (4B) + nonce 8B
- 応答 (スマホ → PC): manufacturer data、company id `0xFFFF`、中身 `"ALCP"` (4B) + 端末 ID 8B + HMAC 先頭 8B

## 開発

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings   # Windows の BLE は CI の windows job で検査される
cargo test
node --test 'extension/test/*.test.mjs'
```

CI (`.github/workflows/ci.yml`): push (全 branch)・PR で linux job (上の 4 つと版の揃い) と windows job
(clippy・test・release build・MSI と拡張 zip・MSI を入れて確かめて外す・artifact `ble-presence-windows`)。

## 版の上げ方

host と拡張は**揃えて** patch を上げる: `host/Cargo.toml` の `version` と `extension/manifest.json` の `version` を同じ値にする
(CI が揃いを確かめる)。`cargo build` で `Cargo.lock` も更新して commit。main に入れた後、タグ `v<版>` を打つと CI が
Release を作り `ble-presence-host.msi` と `ble-presence-extension.zip` を付ける (タグと版が違うと落ちる)。
