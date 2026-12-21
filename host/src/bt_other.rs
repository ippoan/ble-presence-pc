//! Windows 以外: Classic の Bluetooth は使えない (CI の Linux で protocol を検査するために組めるだけ)

use crate::protocol::{BtOutcome, BtRequest};

pub fn run(_req: &BtRequest) -> BtOutcome {
    Err("この OS では使えません".into())
}
