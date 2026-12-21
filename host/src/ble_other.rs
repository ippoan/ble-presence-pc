//! Windows 以外: BLE は使えない (CI の Linux で protocol を検査するために組めるだけ)

use crate::protocol::PingOutcome;

pub fn ping(_nonce: &[u8; 8], _seconds: u32) -> PingOutcome {
    Err("この OS では使えません".into())
}
