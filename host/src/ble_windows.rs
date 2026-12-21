//! Windows (10 以降) の BLE: WinRT の `Windows.Devices.Bluetooth.Advertisement`。
//! 呼びかけ (Publisher: manufacturer data 0xFFFF + "ALCQ"+nonce) を出しながら、Watcher (Active scan) で受け、
//! 指定秒数で両方止めて、"ALCP" で始まる応答を受けた順にそのまま返す (判定は `protocol`・画面に任せる)。
//! Received は WinRT のスレッドプールから来るので `Arc<Mutex<Vec<_>>>` に積む。

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use windows::core::{Ref, Result as WinResult};
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementPublisher, BluetoothLEAdvertisementPublisherStatus,
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEAdvertisementWatcherStatus, BluetoothLEManufacturerData, BluetoothLEScanningMode,
};
use windows::Devices::Bluetooth::BluetoothAdapter;
use windows::Devices::Radios::RadioState;
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use crate::protocol::{self, PingOutcome, Response, COMPANY_ID};

const NO_BLUETOOTH: &str = "この PC には Bluetooth がありません";
/// 呼びかけと受信を始め、`until` まで (途中で止まったらそこまで) 待つ
fn drive(
    publisher: &BluetoothLEAdvertisementPublisher,
    watcher: &BluetoothLEAdvertisementWatcher,
    until: Instant,
) -> Result<(), String> {
    w(publisher.Start())?;
    w(watcher.Start())?;
    while Instant::now() < until && aborted(publisher, watcher).is_none() {
        thread::sleep(POLL.min(until.saturating_duration_since(Instant::now())));
    }
    match aborted(publisher, watcher) {
        Some(message) => Err(message.to_string()),
        None => Ok(()),
    }
}

/// 途中で止まったかを見る間隔
const POLL: Duration = Duration::from_millis(100);

pub fn ping(nonce: &[u8; 8], seconds: u32) -> PingOutcome {
    // SAFETY: 引数なしの初期化。既に初期化済み (S_FALSE・別の方式) でも WinRT は使えるので結果は見ない
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    check_adapter()?;
    run(nonce, seconds)
}

/// Bluetooth が無い・BLE に対応していない・オフを見分ける
fn check_adapter() -> Result<(), String> {
    // 既定のアダプタが無い (null) と join は Err になる
    let adapter = BluetoothAdapter::GetDefaultAsync()
        .and_then(|op| op.join())
        .map_err(|_| NO_BLUETOOTH.to_string())?;
    if !adapter.IsLowEnergySupported().unwrap_or(false) {
        return Err("この PC の Bluetooth は BLE に対応していません".into());
    }
    let radio = adapter
        .GetRadioAsync()
        .and_then(|op| op.join())
        .map_err(|_| NO_BLUETOOTH.to_string())?;
    match radio.State() {
        Ok(RadioState::On) => Ok(()),
        Ok(_) => Err("Bluetooth がオフです".into()),
        Err(e) => Err(failed(e)),
    }
}

fn failed(e: windows::core::Error) -> String {
    format!("Bluetooth の操作に失敗しました: {e}")
}

fn w<T>(r: WinResult<T>) -> Result<T, String> {
    r.map_err(failed)
}

fn run(nonce: &[u8; 8], seconds: u32) -> PingOutcome {
    let publisher = w(BluetoothLEAdvertisementPublisher::new())?;
    let md = w(BluetoothLEManufacturerData::new())?;
    w(md.SetCompanyId(COMPANY_ID))?;
    w(md.SetData(&w(to_buffer(&protocol::request_payload(nonce)))?))?;
    w(publisher
        .Advertisement()
        .and_then(|a| a.ManufacturerData())
        .and_then(|list| list.Append(&md)))?;

    let watcher = w(BluetoothLEAdvertisementWatcher::new())?;
    w(watcher.SetScanningMode(BluetoothLEScanningMode::Active))?;

    let got: Arc<Mutex<Vec<Response>>> = Arc::default();
    let started_at = SystemTime::now();
    let start = Instant::now();
    let sink = Arc::clone(&got);
    let handler = TypedEventHandler::<
        BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementReceivedEventArgs,
    >::new(
        move |_, args: Ref<BluetoothLEAdvertisementReceivedEventArgs>| {
            let args = args.ok()?;
            let t_ms = start.elapsed().as_millis() as u64;
            let address = args.BluetoothAddress()?;
            let rssi = i32::from(args.RawSignalStrengthInDBm()?);
            let list = args.Advertisement()?.ManufacturerData()?;
            for i in 0..list.Size()? {
                let md = list.GetAt(i)?;
                if let Some(r) = protocol::response(
                    t_ms,
                    address,
                    rssi,
                    md.CompanyId()?,
                    &from_buffer(&md.Data()?)?,
                ) {
                    sink.lock().unwrap_or_else(|p| p.into_inner()).push(r);
                }
            }
            Ok(())
        },
    );
    let token = w(watcher.Received(&handler))?;

    let result = drive(
        &publisher,
        &watcher,
        start + Duration::from_secs(u64::from(seconds)),
    );

    // 止め損ねてもプロセスの終わりで OS が止める
    let _ = publisher.Stop();
    let _ = watcher.Stop();
    let _ = watcher.RemoveReceived(token);
    result?;
    let responses = std::mem::take(&mut *got.lock().unwrap_or_else(|p| p.into_inner()));
    Ok((started_at, responses))
}

/// 呼びかけと受信を始め、`until` まで (途中で止まったらそこまで) 待つ
fn drive(
    publisher: &BluetoothLEAdvertisementPublisher,
    watcher: &BluetoothLEAdvertisementWatcher,
    until: Instant,
) -> Result<(), String> {
    w(publisher.Start())?;
    w(watcher.Start())?;
    while Instant::now() < until && aborted(publisher, watcher).is_none() {
        thread::sleep(POLL.min(until.saturating_duration_since(Instant::now())));
    }
    match aborted(publisher, watcher) {
        Some(message) => Err(message.to_string()),
        None => Ok(()),
    }
}

/// 途中で止まった (Bluetooth がオフになった・広告を出せない) ときの理由
fn aborted(
    publisher: &BluetoothLEAdvertisementPublisher,
    watcher: &BluetoothLEAdvertisementWatcher,
) -> Option<&'static str> {
    if publisher.Status().ok() == Some(BluetoothLEAdvertisementPublisherStatus::Aborted) {
        return Some("呼びかけ (BLE の広告) を出せませんでした。Bluetooth がオフになったか、この PC の Bluetooth が広告に対応していません");
    }
    if watcher.Status().ok() == Some(BluetoothLEAdvertisementWatcherStatus::Aborted) {
        return Some("受信が止まりました。Bluetooth がオフになった可能性があります");
    }
    None
}

fn to_buffer(data: &[u8]) -> WinResult<IBuffer> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(data)?;
    writer.DetachBuffer()
}

fn from_buffer(buf: &IBuffer) -> WinResult<Vec<u8>> {
    let mut v = vec![0u8; buf.Length()? as usize];
    DataReader::FromBuffer(buf)?.ReadBytes(&mut v)?;
    Ok(v)
}
