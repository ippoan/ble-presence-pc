//! OS に依存しない部分: native messaging の枠 (4 バイトの長さ + UTF-8 JSON)、入力の検査、呼びかけの中身の組み立て、
//! 応答の中身の判定、答えの JSON。Linux の CI で検査されるのはここだけなので、ロジックは全部ここに寄せる。
//!
//! stdout にはこの枠以外を書かない (ログは stderr)。

use std::io::{self, Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

/// 呼びかけ・応答の manufacturer data の company id (試作の間は 0xFFFF = 未割り当て)
pub const COMPANY_ID: u16 = 0xFFFF;
/// 呼びかけ (PC → スマホ) の中身の頭。続けて nonce 8 バイト
pub const REQUEST_MAGIC: &[u8; 4] = b"ALCQ";
/// 応答 (スマホ → PC) の中身の頭。続けて端末 ID 8 バイト + HMAC の先頭 8 バイト
pub const RESPONSE_MAGIC: &[u8; 4] = b"ALCP";
/// 呼びかけの秒数の範囲 (画面から毎回受け取る。既定値は持たない)
pub const SECONDS_MIN: u64 = 1;
pub const SECONDS_MAX: u64 = 60;

/// 拡張から来るのは小さな依頼 1 通だけなので小さくてよい
const MAX_IN: usize = 64 * 1024;

/// 拡張 → host の依頼 (検査済み)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Hello,
    /// `nonce` は 8 バイト、`seconds` は 1〜60
    Ping {
        nonce: [u8; 8],
        seconds: u32,
    },
    Bt(BtRequest),
}

/// Classic の Bluetooth の依頼 (検査済み)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BtRequest {
    /// この PC の既定のアダプタ
    Local,
    /// ペアリング済みの機器の一覧
    Paired,
    /// ペアリング済みの機器を 1 回呼び出す。`address` は下位 48 ビット
    Probe { address: u64 },
}

/// host → 拡張の答え
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Out {
    Hello {
        version: String,
    },
    PingResult {
        started_at: String,
        responses: Vec<Response>,
    },
    BtLocalResult {
        address: String,
        name: String,
    },
    BtPairedResult {
        devices: Vec<Device>,
    },
    BtProbeResult {
        reachable: bool,
        ms: u64,
        /// 見つかったサービスの件数 (切り分け用)。読めなければ null
        services: Option<u32>,
    },
    Error {
        message: String,
    },
}

/// ペアリング済みの機器 1 台
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Device {
    /// `AA:BB:CC:DD:EE:FF`
    pub address: String,
    pub name: String,
}

/// 受けた応答 1 件。受けたものをそのまま返す (重複も全部)
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Response {
    /// 呼びかけ開始からの ms
    pub t_ms: u64,
    /// `AA:BB:CC:DD:EE:FF`
    pub address: String,
    /// dBm
    pub rssi: i32,
    /// company id の後ろの中身 (小文字の 16 進)
    pub data: String,
}

/// 1 通を読む。stdin が閉じていれば None
pub fn read(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_ne_bytes(len) as usize;
    if len > MAX_IN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "native message too large",
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

/// 1 通を書く
pub fn write(w: &mut impl Write, msg: &Out) -> io::Result<()> {
    let body = serde_json::to_vec(msg).map_err(io::Error::other)?;
    w.write_all(&(body.len() as u32).to_ne_bytes())?;
    w.write_all(&body)?;
    w.flush()
}

/// 依頼の JSON を検査する。外れたら日本語の理由
pub fn parse_request(body: &[u8]) -> Result<Request, String> {
    let v: Value =
        serde_json::from_slice(body).map_err(|_| "読めないメッセージです".to_string())?;
    match v.get("type").and_then(Value::as_str) {
        Some("hello") => Ok(Request::Hello),
        Some("ping") => {
            let nonce = v
                .get("nonce")
                .and_then(Value::as_str)
                .ok_or("nonce がありません")?;
            let nonce = parse_nonce(nonce)?;
            let seconds = parse_seconds(v.get("seconds"))?;
            Ok(Request::Ping { nonce, seconds })
        }
        Some("bt_local") => Ok(Request::Bt(BtRequest::Local)),
        Some("bt_paired") => Ok(Request::Bt(BtRequest::Paired)),
        Some("bt_probe") => {
            let address = v
                .get("address")
                .and_then(Value::as_str)
                .ok_or("address がありません")?;
            let address = parse_address(address)?;
            Ok(Request::Bt(BtRequest::Probe { address }))
        }
        _ => Err("知らない依頼です".into()),
    }
}

/// 16 桁の 16 進 (大文字・小文字どちらも) → 8 バイト
pub fn parse_nonce(s: &str) -> Result<[u8; 8], String> {
    const BAD: &str = "nonce は 16 桁の 16 進で指定してください";
    if s.len() != 16 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(BAD.into());
    }
    let mut out = [0u8; 8];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|_| BAD.to_string())?;
    }
    Ok(out)
}

/// 1〜60 の整数 (1.0 のような小数の形・文字列は受けない)
pub fn parse_seconds(v: Option<&Value>) -> Result<u32, String> {
    match v.and_then(Value::as_u64) {
        Some(n) if (SECONDS_MIN..=SECONDS_MAX).contains(&n) => Ok(n as u32),
        _ => Err(format!(
            "seconds は {SECONDS_MIN}〜{SECONDS_MAX} の整数で指定してください"
        )),
    }
}

/// 呼びかけの中身 (company id の後ろ) = "ALCQ" + nonce
pub fn request_payload(nonce: &[u8; 8]) -> Vec<u8> {
    let mut v = REQUEST_MAGIC.to_vec();
    v.extend_from_slice(nonce);
    v
}

/// 応答の中身か ("ALCP" で始まるか。長さ・署名は見ない = 画面の仕事)
pub fn is_response(data: &[u8]) -> bool {
    data.starts_with(RESPONSE_MAGIC)
}

/// 受けた広告の manufacturer data 1 つから応答を作る。company id が違う・"ALCP" で始まらなければ None
pub fn response(
    t_ms: u64,
    address: u64,
    rssi: i32,
    company_id: u16,
    data: &[u8],
) -> Option<Response> {
    (company_id == COMPANY_ID && is_response(data)).then(|| Response {
        t_ms,
        address: format_address(address),
        rssi,
        data: hex(data),
    })
}

/// WinRT の BluetoothAddress (下位 48 ビット) → `AA:BB:CC:DD:EE:FF`
pub fn format_address(addr: u64) -> String {
    (0..6)
        .rev()
        .map(|i| format!("{:02X}", (addr >> (i * 8)) & 0xFF))
        .collect::<Vec<_>>()
        .join(":")
}

/// `AA:BB:CC:DD:EE:FF` (大文字・小文字どちらも) → 下位 48 ビット
pub fn parse_address(s: &str) -> Result<u64, String> {
    let parts: Vec<&str> = s.split(':').collect();
    let ok = parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()));
    ok.then(|| u64::from_str_radix(&parts.concat(), 16).ok())
        .flatten()
        .ok_or_else(|| "address は AA:BB:CC:DD:EE:FF の形で指定してください".into())
}

/// 1 台ずつ読んだ結果 → 返す一覧。読めない機器は除くが、在るのに 1 台も読めなければ「機器が無い」と取り違えないよう Err
pub fn readable_devices(read: Vec<Result<Device, String>>) -> Result<Vec<Device>, String> {
    let mut devices = Vec::new();
    let mut error = None;
    for r in read {
        match r {
            Ok(d) => devices.push(d),
            Err(e) => error = error.or(Some(e)),
        }
    }
    match error {
        Some(e) if devices.is_empty() => {
            Err(format!("ペアリング済みの機器を読めませんでした: {e}"))
        }
        _ => Ok(devices),
    }
}

/// ペアリング済みの一覧に在るか
pub fn is_paired(devices: &[Device], address: u64) -> bool {
    let address = format_address(address);
    devices.iter().any(|d| d.address == address)
}

/// 携帯が呼び出しに答えたか。WinRT は相手が答えなくても Success・0 件で返すので、Success かつ 1 件以上だけを応答とする。
/// `services` は件数 (読めなければ None)
pub fn is_reachable(success: bool, services: Option<u32>) -> bool {
    success && services.is_some_and(|n| n > 0)
}

/// 小文字の 16 進
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// ISO 8601 (UTC、ミリ秒まで) 例: `2026-12-21T05:06:07.089Z`
pub fn iso8601(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs();
    let (y, m, day) = civil_from_days((secs / 86_400) as i64);
    let s = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        s / 3600,
        s / 60 % 60,
        s % 60,
        d.subsec_millis()
    )
}

/// 1970-01-01 からの日数 → (年, 月, 日)。Howard Hinnant の civil_from_days
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

/// BLE の呼びかけと受信の結果: (呼びかけ開始の時刻, 受けた応答)
pub type PingOutcome = Result<(SystemTime, Vec<Response>), String>;

/// 呼び出す機器がペアリング済みの一覧に無いとき
pub const NOT_PAIRED: &str = "ペアリングされていない機器です";
/// Classic の Bluetooth の結果 (答えの `Out::Bt…Result` か、日本語の理由)
pub type BtOutcome = Result<Out, String>;

/// 依頼 1 通 → 答え 1 通。BLE は `ping`、Classic は `bt` に任せる (Windows は WinRT、ほかは「使えません」、テストは偽物)
pub fn handle(
    body: &[u8],
    version: &str,
    ping: impl FnOnce(&[u8; 8], u32) -> PingOutcome,
    bt: impl FnOnce(&BtRequest) -> BtOutcome,
) -> Out {
    match parse_request(body) {
        Ok(Request::Hello) => Out::Hello {
            version: version.into(),
        },
        Ok(Request::Ping { nonce, seconds }) => match ping(&nonce, seconds) {
            Ok((started, responses)) => Out::PingResult {
                started_at: iso8601(started),
                responses,
            },
            Err(message) => Out::Error { message },
        },
        Ok(Request::Bt(req)) => bt(&req).unwrap_or_else(|message| Out::Error { message }),
        Err(message) => Out::Error { message },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn no_bt(_: &BtRequest) -> BtOutcome {
        unreachable!()
    }

    fn frame(v: &Value) -> Vec<u8> {
        let body = serde_json::to_vec(v).unwrap();
        let mut f = (body.len() as u32).to_ne_bytes().to_vec();
        f.extend(body);
        f
    }

    #[test]
    fn reads_one_message_then_eof() {
        let mut input = frame(&json!({"type": "hello"}));
        input.extend(frame(&json!({"type": "ping"})));
        let mut r = input.as_slice();
        assert_eq!(read(&mut r).unwrap().unwrap(), br#"{"type":"hello"}"#);
        assert_eq!(read(&mut r).unwrap().unwrap(), br#"{"type":"ping"}"#);
        assert!(read(&mut r).unwrap().is_none());
    }

    #[test]
    fn rejects_too_large_message() {
        let input = ((MAX_IN + 1) as u32).to_ne_bytes();
        assert_eq!(
            read(&mut input.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn truncated_body_is_error() {
        let mut input = 10u32.to_ne_bytes().to_vec();
        input.extend(b"{}");
        assert!(read(&mut input.as_slice()).is_err());
    }

    #[test]
    fn writes_framed_json() {
        let mut out = Vec::new();
        write(
            &mut out,
            &Out::Hello {
                version: "0.0.1".into(),
            },
        )
        .unwrap();
        let len = u32::from_ne_bytes(out[..4].try_into().unwrap()) as usize;
        assert_eq!(len, out.len() - 4);
        assert_eq!(
            serde_json::from_slice::<Value>(&out[4..]).unwrap(),
            json!({"type": "hello", "version": "0.0.1"})
        );
    }

    #[test]
    fn out_json_shapes() {
        let r = Out::PingResult {
            started_at: "2026-12-21T00:00:00.000Z".into(),
            responses: vec![Response {
                t_ms: 5,
                address: "AA:BB:CC:DD:EE:FF".into(),
                rssi: -60,
                data: "414c4350".into(),
            }],
        };
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            json!({"type": "ping_result", "started_at": "2026-12-21T00:00:00.000Z",
                   "responses": [{"t_ms": 5, "address": "AA:BB:CC:DD:EE:FF", "rssi": -60, "data": "414c4350"}]})
        );
        assert_eq!(
            serde_json::to_value(Out::Error {
                message: "x".into()
            })
            .unwrap(),
            json!({"type": "error", "message": "x"})
        );
    }

    #[test]
    fn parses_hello_and_ping() {
        assert_eq!(parse_request(br#"{"type":"hello"}"#), Ok(Request::Hello));
        assert_eq!(
            parse_request(br#"{"type":"ping","nonce":"0123456789abcdef","seconds":10}"#),
            Ok(Request::Ping {
                nonce: [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
                seconds: 10
            })
        );
    }

    #[test]
    fn nonce_accepts_upper_and_lower_case() {
        assert_eq!(
            parse_nonce("ABCDEF0123456789"),
            parse_nonce("abcdef0123456789")
        );
        assert_eq!(
            parse_nonce("AbCdEf0123456789").unwrap(),
            [0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89]
        );
    }

    #[test]
    fn nonce_rejects_bad_values() {
        for bad in [
            "",
            "0123456789abcde",
            "0123456789abcdef0",
            "0123456789abcdeg",
            "+123456789abcdef",
            "０123456789abcde",
        ] {
            assert!(parse_nonce(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse_request(br#"{"type":"ping","seconds":10}"#),
            Err("nonce がありません".into())
        );
        assert!(parse_request(br#"{"type":"ping","nonce":12,"seconds":10}"#).is_err());
    }

    #[test]
    fn seconds_must_be_integer_in_range() {
        assert_eq!(parse_seconds(Some(&json!(1))), Ok(1));
        assert_eq!(parse_seconds(Some(&json!(60))), Ok(60));
        for bad in [
            json!(0),
            json!(61),
            json!(-1),
            json!(1.5),
            json!(10.0),
            json!("10"),
            json!(null),
            json!(u64::MAX),
        ] {
            assert!(parse_seconds(Some(&bad)).is_err(), "{bad}");
        }
        assert!(parse_seconds(None).is_err());
    }

    #[test]
    fn unknown_or_broken_request() {
        assert_eq!(
            parse_request(br#"{"type":"scan"}"#),
            Err("知らない依頼です".into())
        );
        assert_eq!(parse_request(br#"{}"#), Err("知らない依頼です".into()));
        assert_eq!(
            parse_request(b"not json"),
            Err("読めないメッセージです".into())
        );
    }

    #[test]
    fn request_payload_is_magic_and_nonce() {
        let p = request_payload(&[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(p, b"ALCQ\x01\x02\x03\x04\x05\x06\x07\x08");
        assert_eq!(p.len(), 12);
    }

    #[test]
    fn response_is_judged_only_by_magic() {
        assert!(is_response(b"ALCP"));
        assert!(is_response(&[b"ALCP".as_slice(), &[0u8; 16]].concat()));
        assert!(!is_response(b"ALCQ12345678"));
        assert!(!is_response(b"ALC"));
        assert!(!is_response(b""));
    }

    #[test]
    fn response_keeps_data_as_is() {
        let data = [b"ALCP".as_slice(), &[0x11; 8], &[0xAB; 8]].concat();
        let r = response(12, 0x0000_A1B2_C3D4_E5F6, -71, COMPANY_ID, &data).unwrap();
        assert_eq!(r.t_ms, 12);
        assert_eq!(r.address, "A1:B2:C3:D4:E5:F6");
        assert_eq!(r.rssi, -71);
        assert_eq!(
            r.data,
            format!("414c4350{}{}", "11".repeat(8), "ab".repeat(8))
        );
        // 長さは見ない (受けたものをそのまま返す)
        assert_eq!(
            response(0, 0, -50, COMPANY_ID, b"ALCPx").unwrap().data,
            "414c435078"
        );
        // company id が違う・頭が違う
        assert!(response(0, 0, -50, 0x004C, &data).is_none());
        assert!(response(0, 0, -50, COMPANY_ID, b"ALCQ12345678").is_none());
    }

    #[test]
    fn address_format() {
        assert_eq!(format_address(0), "00:00:00:00:00:00");
        assert_eq!(format_address(0x0000_0102_0304_0506), "01:02:03:04:05:06");
        // 上位 16 ビットは捨てる
        assert_eq!(format_address(0xFFFF_FFFF_FFFF_FFFF), "FF:FF:FF:FF:FF:FF");
    }

    #[test]
    fn iso8601_utc_millis() {
        assert_eq!(iso8601(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        // 2026-12-21T05:06:07.089Z = 1797829567.089
        assert_eq!(
            iso8601(UNIX_EPOCH + Duration::from_millis(1_797_829_567_089)),
            "2026-12-21T05:06:07.089Z"
        );
        // 閏日
        assert_eq!(
            iso8601(UNIX_EPOCH + Duration::from_secs(951_782_400)),
            "2000-02-29T00:00:00.000Z"
        );
        assert_eq!(
            iso8601(UNIX_EPOCH + Duration::from_secs(1_709_251_199)),
            "2024-02-29T23:59:59.000Z"
        );
    }

    #[test]
    fn handle_hello() {
        let out = handle(
            br#"{"type":"hello"}"#,
            "0.0.1",
            |_, _| unreachable!(),
            no_bt,
        );
        assert_eq!(
            out,
            Out::Hello {
                version: "0.0.1".into()
            }
        );
    }

    #[test]
    fn handle_ping_passes_lowercased_nonce_and_seconds() {
        let started = UNIX_EPOCH + Duration::from_secs(1);
        let resp = Response {
            t_ms: 3,
            address: "01:02:03:04:05:06".into(),
            rssi: -40,
            data: "414c4350".into(),
        };
        let r2 = resp.clone();
        let out = handle(
            br#"{"type":"ping","nonce":"FFEEDDCCBBAA9988","seconds":7}"#,
            "0.0.1",
            move |nonce, seconds| {
                assert_eq!(hex(nonce), "ffeeddccbbaa9988");
                assert_eq!(seconds, 7);
                Ok((started, vec![r2.clone(), r2]))
            },
            no_bt,
        );
        assert_eq!(
            out,
            Out::PingResult {
                started_at: "1970-01-01T00:00:01.000Z".into(),
                responses: vec![resp.clone(), resp]
            }
        );
    }

    #[test]
    fn handle_ping_error_and_bad_input() {
        let out = handle(
            br#"{"type":"ping","nonce":"0011223344556677","seconds":5}"#,
            "0.0.1",
            |_, _| Err("Bluetooth がオフです".into()),
            no_bt,
        );
        assert_eq!(
            out,
            Out::Error {
                message: "Bluetooth がオフです".into()
            }
        );
        // 検査で落ちたら BLE に触らない
        let out = handle(
            br#"{"type":"ping","nonce":"0011223344556677","seconds":0}"#,
            "0.0.1",
            |_, _| unreachable!(),
            no_bt,
        );
        assert!(matches!(out, Out::Error { .. }));
    }

    #[test]
    fn parses_bt_requests() {
        assert_eq!(
            parse_request(br#"{"type":"bt_local"}"#),
            Ok(Request::Bt(BtRequest::Local))
        );
        assert_eq!(
            parse_request(br#"{"type":"bt_paired"}"#),
            Ok(Request::Bt(BtRequest::Paired))
        );
        for address in ["A1:B2:C3:D4:E5:F6", "a1:b2:c3:d4:e5:f6"] {
            assert_eq!(
                parse_request(
                    json!({"type": "bt_probe", "address": address})
                        .to_string()
                        .as_bytes()
                ),
                Ok(Request::Bt(BtRequest::Probe {
                    address: 0xA1B2_C3D4_E5F6
                }))
            );
        }
    }

    #[test]
    fn address_rejects_bad_values() {
        for bad in [
            "",
            "A1B2C3D4E5F6",
            "A1-B2-C3-D4-E5-F6",
            "A1:B2:C3:D4:E5",
            "A1:B2:C3:D4:E5:F6:07",
            "A1:B2:C3:D4:E5:G6",
            "A1:B2:C3:D4:E5:+6",
            "A1:B2:C3:D4:E5F:6",
            " A1:B2:C3:D4:E5:F6",
            "A1:B2:C3:D4:E5:６",
        ] {
            assert!(parse_address(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse_request(br#"{"type":"bt_probe"}"#),
            Err("address がありません".into())
        );
        assert!(parse_request(br#"{"type":"bt_probe","address":12}"#).is_err());
    }

    #[test]
    fn paired_is_judged_by_address() {
        let devices = [Device {
            address: "A1:B2:C3:D4:E5:F6".into(),
            name: "Pixel".into(),
        }];
        assert!(is_paired(&devices, 0xA1B2_C3D4_E5F6));
        assert!(!is_paired(&devices, 0xA1B2_C3D4_E5F7));
        assert!(!is_paired(&[], 0xA1B2_C3D4_E5F6));
    }

    #[test]
    fn unreadable_devices_are_error_only_when_none_is_readable() {
        let d = |name: &str| Device {
            address: "A1:B2:C3:D4:E5:F6".into(),
            name: name.into(),
        };
        // 1 台もペアリングしていないのは失敗ではない
        assert_eq!(readable_devices(vec![]), Ok(vec![]));
        assert_eq!(
            readable_devices(vec![Ok(d("a")), Ok(d("b"))]),
            Ok(vec![d("a"), d("b")])
        );
        // 一部だけ読めないなら、読めた分を返す
        assert_eq!(
            readable_devices(vec![Err("x".into()), Ok(d("b"))]),
            Ok(vec![d("b")])
        );
        // 全部読めないなら最初の理由
        assert_eq!(
            readable_devices(vec![Err("x".into()), Err("y".into())]),
            Err("ペアリング済みの機器を読めませんでした: x".into())
        );
    }

    #[test]
    fn reachable_needs_success_and_services() {
        assert!(is_reachable(true, Some(7)));
        assert!(is_reachable(true, Some(1)));
        // 携帯の Bluetooth がオフでも WinRT は Success・0 件を返す
        assert!(!is_reachable(true, Some(0)));
        assert!(!is_reachable(true, None));
        assert!(!is_reachable(false, Some(7)));
        assert!(!is_reachable(false, Some(0)));
        assert!(!is_reachable(false, None));
    }

    #[test]
    fn bt_json_shapes() {
        for (out, want) in [
            (
                Out::BtLocalResult {
                    address: "AA:BB:CC:DD:EE:FF".into(),
                    name: "PC".into(),
                },
                json!({"type": "bt_local_result", "address": "AA:BB:CC:DD:EE:FF", "name": "PC"}),
            ),
            (
                Out::BtPairedResult {
                    devices: vec![Device {
                        address: "AA:BB:CC:DD:EE:FF".into(),
                        name: "Pixel".into(),
                    }],
                },
                json!({"type": "bt_paired_result",
                       "devices": [{"address": "AA:BB:CC:DD:EE:FF", "name": "Pixel"}]}),
            ),
            (
                Out::BtProbeResult {
                    reachable: false,
                    ms: 7700,
                    services: Some(0),
                },
                json!({"type": "bt_probe_result", "reachable": false, "ms": 7700, "services": 0}),
            ),
            (
                Out::BtProbeResult {
                    reachable: false,
                    ms: 10_000,
                    services: None,
                },
                json!({"type": "bt_probe_result", "reachable": false, "ms": 10_000, "services": null}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&out).unwrap(), want);
        }
    }

    #[test]
    fn handle_bt_passes_request_and_result() {
        let body = br#"{"type":"bt_probe","address":"a1:b2:c3:d4:e5:f6"}"#;
        let done = Out::BtProbeResult {
            reachable: true,
            ms: 600,
            services: Some(7),
        };
        let out = handle(
            body,
            "0.0.1",
            |_, _| unreachable!(),
            |req| {
                assert_eq!(
                    req,
                    &BtRequest::Probe {
                        address: 0xA1B2_C3D4_E5F6
                    }
                );
                Ok(done.clone())
            },
        );
        assert_eq!(out, done);
        let out = handle(
            body,
            "0.0.1",
            |_, _| unreachable!(),
            |_| Err(NOT_PAIRED.into()),
        );
        assert_eq!(
            out,
            Out::Error {
                message: "ペアリングされていない機器です".into()
            }
        );
        // 検査で落ちたら Bluetooth に触らない
        let out = handle(
            br#"{"type":"bt_probe","address":"x"}"#,
            "0.0.1",
            |_, _| unreachable!(),
            no_bt,
        );
        assert!(matches!(out, Out::Error { .. }));
    }
}
