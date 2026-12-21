//! ble-presence-host: Chrome 拡張 (extension/) が依頼 1 件ごとに native messaging で起こす。
//!
//!   拡張 ──stdin──▶ hello | ping { nonce, seconds }        (1 通だけ)
//!   拡張 ◀─stdout── hello { version } | ping_result { started_at, responses } | error { message }
//!
//! 答えを 1 通書いたら終わる。ping の間に拡張が切った (stdin が閉じた) ら、待たずに終わる (呼びかけも止まる)。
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
    // ping の間に拡張が切ったら (時間切れ・画面が閉じた) すぐ終わる。BLE は止めずに抜けてよい (プロセスの終わりで OS が止める)。
    // hello は待たずに答えるので見張らない (stdin が先に閉じていても答えを書き切る)
    if matches!(
        protocol::parse_request(&body),
        Ok(protocol::Request::Ping { .. })
    ) {
        thread::spawn(|| {
            let mut sink = [0u8; 256];
            let mut stdin = io::stdin().lock();
            while matches!(stdin.read(&mut sink), Ok(n) if n > 0) {}
            process::exit(0);
        });
    }
    let out = protocol::handle(&body, env!("CARGO_PKG_VERSION"), ble::ping);
    if let Err(e) = protocol::write(&mut io::stdout().lock(), &out) {
        eprintln!("ble-presence-host: {e}");
        process::exit(1);
    }
}
