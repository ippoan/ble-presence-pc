//! Windows (10 以降) の Classic の Bluetooth: この PC のアダプタ・ペアリング済みの一覧・携帯の呼び出し。
//! 呼び出しは SDP の問い合わせ (`GetRfcommServicesWithCacheModeAsync(Uncached)`) で見る。
//! ★ 相手が答えなくても `Error=Success`・`Services` 0 件で返る (実測: 携帯の Bluetooth オフで 3 回とも約 5.2 秒)。
//! 居るときは Success かつ 7 件だったので、Success かつ 1 件以上だけを応答とする (`protocol::is_reachable`)。
//! `FromBluetoothAddressAsync` はキャッシュから返るだけなので、応答の有無には使わない。
//! LE の `GetGattServicesAsync(Uncached)` は携帯が近くにあっても失敗する (実測) ので使わない。

use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::core::{Result as WinResult, RuntimeType, PWSTR};
use windows::Devices::Bluetooth::{
    BluetoothAdapter, BluetoothCacheMode, BluetoothDevice, BluetoothError,
};
use windows::Devices::Enumeration::DeviceInformation;
use windows::Devices::Radios::RadioState;
use windows::Win32::System::SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows_future::IAsyncOperation;

use crate::protocol::{self, BtOutcome, BtRequest, Device, Out, NOT_PAIRED};

const NO_BLUETOOTH: &str = "この PC には Bluetooth がありません";
/// 呼び出しの上限
const PROBE_LIMIT: Duration = Duration::from_secs(10);

pub fn run(req: &BtRequest) -> BtOutcome {
    // SAFETY: 引数なしの初期化。既に初期化済み (S_FALSE・別の方式) でも WinRT は使えるので結果は見ない
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    match req {
        BtRequest::Local => local(),
        BtRequest::Paired => Ok(Out::BtPairedResult { devices: paired()? }),
        BtRequest::Probe { address } => probe(*address),
    }
}

fn failed(e: windows::core::Error) -> String {
    format!("Bluetooth の操作に失敗しました: {e}")
}

/// 既定のアダプタ。無い (null) と join は Err になる
fn adapter() -> Result<BluetoothAdapter, String> {
    BluetoothAdapter::GetDefaultAsync()
        .and_then(|op| op.join())
        .map_err(|_| NO_BLUETOOTH.to_string())
}

/// 既定のアダプタ。PC 側の Bluetooth がオフなら Err (オフのままでは一覧の機器を読めず、呼び出しにも誰も答えない)
fn adapter_on() -> Result<BluetoothAdapter, String> {
    let adapter = adapter()?;
    let radio = adapter
        .GetRadioAsync()
        .and_then(|op| op.join())
        .map_err(|_| NO_BLUETOOTH.to_string())?;
    if radio.State().map_err(failed)? != RadioState::On {
        return Err("Bluetooth がオフです".into());
    }
    Ok(adapter)
}

fn local() -> BtOutcome {
    let address = adapter_on()?.BluetoothAddress().map_err(failed)?;
    Ok(Out::BtLocalResult {
        address: protocol::format_address(address),
        name: computer_name().map_err(|e| format!("PC の名前を読めませんでした: {e}"))?,
    })
}

/// PC の名前 (携帯の Bluetooth の画面に出る名前と同じ、大文字・小文字を保った host 名)
fn computer_name() -> WinResult<String> {
    // DNS の host 名は 63 文字まで
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: buf は len 文字ぶんあり、成功すると len は終端を除いた文字数になる
    unsafe {
        GetComputerNameExW(
            ComputerNameDnsHostname,
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )?;
    }
    Ok(String::from_utf16_lossy(&buf[..len as usize]))
}

/// Classic でペアリング済みの機器 (近くに無くても載る)
fn paired() -> Result<Vec<Device>, String> {
    adapter_on()?;
    let list = BluetoothDevice::GetDeviceSelectorFromPairingState(true)
        .and_then(|aqs| DeviceInformation::FindAllAsyncAqsFilter(&aqs))
        .and_then(|op| op.join())
        .map_err(failed)?;
    let mut devices = Vec::new();
    for i in 0..list.Size().map_err(failed)? {
        let read = list.GetAt(i).and_then(|info| device(&info));
        if let Err(e) = &read {
            eprintln!("ble-presence-host: ペアリング済みの機器を読めません: {e}");
        }
        devices.push(read.map_err(|e| e.to_string()));
    }
    protocol::readable_devices(devices)
}

fn device(info: &DeviceInformation) -> WinResult<Device> {
    let address = BluetoothDevice::FromIdAsync(&info.Id()?)?
        .join()?
        .BluetoothAddress()?;
    Ok(Device {
        address: protocol::format_address(address),
        name: info.Name()?.to_string(),
    })
}

fn probe(address: u64) -> BtOutcome {
    // PC 側の Bluetooth がオフなのは paired が Err にする (「携帯が居ない」と取り違えない)
    if !protocol::is_paired(&paired()?, address) {
        return Err(NOT_PAIRED.into());
    }
    let start = Instant::now();
    let (reachable, services) = call(address, start + PROBE_LIMIT)?;
    Ok(Out::BtProbeResult {
        reachable,
        ms: start.elapsed().as_millis() as u64,
        services,
    })
}

/// 携帯を呼び出す。(応答したか, 見つかったサービスの件数)。件数は時間切れ・失敗で読めなければ None。
/// PC の設定で止められていれば Err
fn call(address: u64, until: Instant) -> Result<(bool, Option<u32>), String> {
    let result = BluetoothDevice::FromBluetoothAddressAsync(address)
        .and_then(|op| wait(&op, until))
        .and_then(|device| match device {
            Some(d) => d
                .GetRfcommServicesWithCacheModeAsync(BluetoothCacheMode::Uncached)
                .and_then(|op| wait(&op, until)),
            None => Ok(None),
        });
    let result = match result {
        Ok(Some(r)) => r,
        other => {
            eprintln!("ble-presence-host: 応答がありません: {other:?}");
            return Ok((false, None));
        }
    };
    let error = result.Error();
    if matches!(
        error,
        Ok(BluetoothError::DisabledByPolicy
            | BluetoothError::DisabledByUser
            | BluetoothError::ConsentRequired)
    ) {
        return Err("Windows の設定で Bluetooth の利用が許可されていません".into());
    }
    let services = result.Services().and_then(|list| list.Size());
    let success = matches!(error, Ok(BluetoothError::Success));
    let reachable = protocol::is_reachable(success, services.as_ref().ok().copied());
    if !reachable {
        eprintln!("ble-presence-host: 応答がありません: {error:?} サービス {services:?}");
    }
    Ok((reachable, services.ok()))
}

/// 非同期の操作を `until` まで待つ。時間切れは None (操作はプロセスの終わりで OS が片付ける)
fn wait<T: RuntimeType + Send + 'static>(
    op: &IAsyncOperation<T>,
    until: Instant,
) -> WinResult<Option<T>> {
    let (tx, rx) = mpsc::channel();
    op.when(move |r| {
        let _ = tx.send(r);
    })?;
    rx.recv_timeout(until.saturating_duration_since(Instant::now()))
        .ok()
        .transpose()
}
