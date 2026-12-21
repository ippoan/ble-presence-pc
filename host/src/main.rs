//! ble-presence-host: Chrome 拡張 (extension/) が依頼 1 件ごとに native messaging で起こす。
//!
//!   拡張 ──stdin──▶ hello | ping { nonce, seconds } | bt_local | bt_paired | bt_probe { address }        (1 通だけ)
//!   拡張 ◀─stdout── hello { version } | ping_result { started_at, responses } | bt_local_result { address, name }
//!                   | bt_paired_result { devices } | bt_probe_result { reachable, ms, services } | error { message }
//!
//! 答えを 1 通書いたら終わる。Bluetooth を使う間 (hello 以外) に拡張が切った (stdin が閉じた) ら、待たずに終わる (呼びかけも止まる)。
//! 判定はしない: "ALCP" で始まる応答を受けた順にそのまま返す。秒数も毎回拡張 (画面) から受け取る。
//! stdout には native messaging の枠以外を書かない (ログは stderr)。

// 呼びかけの組み立て・応答の判定は Windows の BLE だけが使う (ほかの OS ではテストだけが使う)
#[cfg_attr(not(windows), allow(dead_code))]
mod protocol;

#[cfg(windows)]
#[path = "ble_windows.rs"]
mod ble;
#[cfg(not(windows))]
#[path = "ble_other.rs"]
mod ble;

#[cfg(windows)]
#[path = "bt_windows.rs"]
mod bt;
#[cfg(not(windows))]
#[path = "bt_other.rs"]
mod bt;

use std::io::{self, Read};
use std::{process, thread};

fn main() {
    let mut stdin = io::stdin().lock();
    let body = match protocol::read(&mut stdin) {
        Ok(Some(b)) => b,
        Ok(None) => return,
        Err(e) => {
            eprintln!("ble-presence-host: {e}");
            process::exit(1);
        }
    };
    drop(stdin);
    // Bluetooth を使う間に拡張が切ったら (時間切れ・画面が閉じた) すぐ終わる。Bluetooth は止めずに抜けてよい (プロセスの終わりで OS が止める)。
    // hello は待たずに答えるので見張らない (stdin が先に閉じていても答えを書き切る)
    if matches!(
        protocol::parse_request(&body),
        Ok(protocol::Request::Ping { .. } | protocol::Request::Bt(_))
    ) {
        thread::spawn(|| {
            let mut sink = [0u8; 256];
            let mut stdin = io::stdin().lock();
            while matches!(stdin.read(&mut sink), Ok(n) if n > 0) {}
            process::exit(0);
        });
    }
    let out = protocol::handle(&body, env!("CARGO_PKG_VERSION"), ble::ping, bt::run);
    if let Err(e) = protocol::write(&mut io::stdout().lock(), &out) {
        eprintln!("ble-presence-host: {e}");
        process::exit(1);
    }
}
