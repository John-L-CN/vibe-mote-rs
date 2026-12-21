//! Google TV / Chromecast 蓝牙遥控器：ATVV 语音服务（WinRT BLE，直连 GATT）。
//!
//! 与 Python 版 voice.py 走同一套 WinRT API，但不依赖 bleak / Python：
//!   - 按蓝牙地址直接 `BluetoothLEDevice::FromBluetoothAddressAsync`（不依赖广播 ——
//!     系统 HID 拿着唯一 BLE 连接时遥控器根本不广播）
//!   - 服务 `AB5E0001-5A21-4F05-BC7D-AF01F617B664`：
//!       `...0002` 写控制（GET_CAPS）  `...0003` 音频通知  `...0004` 状态通知
//!   - 状态通知首字节：0x04 = 按下语音键开始录音，0x00 = 松开
//!   - 音频通知：128 字节一帧的 16 kHz IMA ADPCM（去 audio.rs 解码）
//!
//! 线程模型：一个后台线程负责连接/重连，WinRT 通知回调里只做"拷出字节 → mpsc 发送"。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use windows::core::{GUID, Ref};
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristic, GattClientCharacteristicConfigurationDescriptorValue,
    GattCommunicationStatus, GattValueChangedEventArgs, GattWriteOption,
};
use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothConnectionStatus, BluetoothLEDevice};
use windows::Foundation::TypedEventHandler;
use windows::Security::Cryptography::CryptographicBuffer;
use windows::Storage::Streams::{DataReader, IBuffer};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

const ATVV_SERVICE: u128 = 0xAB5E0001_5A21_4F05_BC7D_AF01F617B664;
const ATVV_TX: u128 = 0xAB5E0002_5A21_4F05_BC7D_AF01F617B664;
const ATVV_AUDIO: u128 = 0xAB5E0003_5A21_4F05_BC7D_AF01F617B664;
const ATVV_CTL: u128 = 0xAB5E0004_5A21_4F05_BC7D_AF01F617B664;
const GET_CAPS: [u8; 5] = [0x0A, 0x00, 0x04, 0x00, 0x01];

#[derive(Debug)]
pub enum RemoteEvent {
    Connected,
    Disconnected(String),
    Status(Vec<u8>),
    Audio(Vec<u8>),
}

pub struct RemoteHandle {
    stop: Arc<AtomicBool>,
}

impl RemoteHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for RemoteHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn parse_addr(s: &str) -> Option<u64> {
    let clean: String = s
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>();
    if clean.len() != 12 {
        return None;
    }
    u64::from_str_radix(&clean, 16).ok()
}

pub fn spawn_remote(addr: String, tx: mpsc::Sender<RemoteEvent>) -> Arc<RemoteHandle> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let _ = thread::Builder::new()
        .name("remote-ble".into())
        .spawn(move || run(addr, tx, stop2));
    Arc::new(RemoteHandle { stop })
}

fn run(addr: String, tx: mpsc::Sender<RemoteEvent>, stop: Arc<AtomicBool>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let Some(address) = parse_addr(&addr) else {
        let _ = tx.send(RemoteEvent::Disconnected(format!(
            "遥控器地址无效：{addr:?}（应形如 47:54:51:4C:AE:A3）"
        )));
        return;
    };
    let mut backoff = Duration::from_millis(900);
    while !stop.load(Ordering::Relaxed) {
        match connect_once(address, &tx, &stop) {
            Ok(()) => {
                let _ = tx.send(RemoteEvent::Disconnected("连接已断开".into()));
                backoff = Duration::from_millis(700);
            }
            Err(e) => {
                let _ = tx.send(RemoteEvent::Disconnected(e));
            }
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        // 可被 stop 打断的退避等待
        let mut waited = 0u64;
        let ms = backoff.as_millis() as u64;
        while waited < ms && !stop.load(Ordering::Relaxed) {
            let step = (ms - waited).min(100);
            thread::sleep(Duration::from_millis(step));
            waited += step;
        }
        backoff = (backoff * 3 / 2).min(Duration::from_millis(3000));
    }
}

unsafe fn read_buffer(buf: &IBuffer) -> Option<Vec<u8>> {
    let reader = DataReader::FromBuffer(buf).ok()?;
    let len = reader.UnconsumedBufferLength().ok()? as usize;
    if len == 0 {
        return None;
    }
    let mut v = vec![0u8; len];
    reader.ReadBytes(&mut v).ok()?;
    Some(v)
}

fn status_ok(s: GattCommunicationStatus) -> bool {
    s == GattCommunicationStatus::Success
}

fn connect_once(
    address: u64,
    tx: &mpsc::Sender<RemoteEvent>,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    unsafe {
        let device = BluetoothLEDevice::FromBluetoothAddressAsync(address)
            .map_err(|e| format!("取蓝牙设备失败：{e}"))?
            .join()
            .map_err(|e| format!("取蓝牙设备失败：{e}"))?;
        let res = connect_with_device(&device, tx, stop);
        let _ = device.Close();
        res
    }
}

unsafe fn connect_with_device(
    device: &BluetoothLEDevice,
    tx: &mpsc::Sender<RemoteEvent>,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    let want_svc = GUID::from_u128(ATVV_SERVICE);
    // ★ 必须 Uncached：Windows 的 GATT 缓存会返回过期的服务/特征表，后续读写报
    //   AccessDenied（Python 版用 winrt={"use_cached_services": False} 就是为这个）
    let svc_res = device
        .GetGattServicesForUuidWithCacheModeAsync(want_svc, BluetoothCacheMode::Uncached)
        .map_err(|e| format!("枚举 GATT 服务失败：{e}"))?
        .join()
        .map_err(|e| format!("枚举 GATT 服务失败：{e}"))?;
    let st = svc_res
        .Status()
        .map_err(|e| format!("读 GATT 状态失败：{e}"))?;
    if !status_ok(st) {
        return Err(format!("GATT 服务发现失败（status={}）", st.0));
    }
    let services = svc_res
        .Services()
        .map_err(|e| format!("读 GATT 服务表失败：{e}"))?;
    let mut atvv = None;
    for i in 0..services
        .Size()
        .map_err(|e| format!("读 GATT 服务数量失败：{e}"))?
    {
        if let Ok(s) = services.GetAt(i) {
            if s.Uuid().ok() == Some(want_svc) {
                atvv = Some(s);
                break;
            }
        }
    }
    let service = atvv.ok_or_else(|| {
        "缺少 ATVV 语音服务（ab5e0001）—— 遥控器可能没有语音功能，或另一个客户端正占着蓝牙通道"
            .to_string()
    })?;

    let inner = (|| -> Result<(), String> {
        let chr_res = service
            .GetCharacteristicsWithCacheModeAsync(BluetoothCacheMode::Uncached)
            .map_err(|e| format!("枚举语音特征失败：{e}"))?
            .join()
            .map_err(|e| format!("枚举语音特征失败：{e}"))?;
        let st = chr_res
            .Status()
            .map_err(|e| format!("读特征状态失败：{e}"))?;
        if !status_ok(st) {
            return Err(format!("GATT 特征发现失败（status={}）", st.0));
        }
        let chars = chr_res
            .Characteristics()
            .map_err(|e| format!("读特征表失败：{e}"))?;
        let (u_tx, u_audio, u_ctl) = (
            GUID::from_u128(ATVV_TX),
            GUID::from_u128(ATVV_AUDIO),
            GUID::from_u128(ATVV_CTL),
        );
        let (mut tx_chr, mut audio_chr, mut ctl_chr) = (None, None, None);
        for i in 0..chars
            .Size()
            .map_err(|e| format!("读特征数量失败：{e}"))?
        {
            if let Ok(c) = chars.GetAt(i) {
                let u = c.Uuid().ok();
                if u == Some(u_tx) {
                    tx_chr = Some(c);
                } else if u == Some(u_audio) {
                    audio_chr = Some(c);
                } else if u == Some(u_ctl) {
                    ctl_chr = Some(c);
                }
            }
        }
        let tx_chr = tx_chr.ok_or("缺少 ATVV 控制写特征 ab5e0002")?;
        let audio_chr = audio_chr.ok_or("缺少 ATVV 音频特征 ab5e0003")?;
        let ctl_chr = ctl_chr.ok_or("缺少 ATVV 状态特征 ab5e0004")?;

        // 先订阅音频、再订阅状态（与 Python 版一致，避免丢起始帧）
        let st = audio_chr
            .WriteClientCharacteristicConfigurationDescriptorAsync(
                GattClientCharacteristicConfigurationDescriptorValue::Notify,
            )
            .map_err(|e| format!("订阅音频通知失败：{e}"))?
            .join()
            .map_err(|e| format!("订阅音频通知失败：{e}"))?;
        if !status_ok(st) {
            return Err(format!("订阅音频通知失败（status={}）", st.0));
        }
        let st = ctl_chr
            .WriteClientCharacteristicConfigurationDescriptorAsync(
                GattClientCharacteristicConfigurationDescriptorValue::Notify,
            )
            .map_err(|e| format!("订阅状态通知失败：{e}"))?
            .join()
            .map_err(|e| format!("订阅状态通知失败：{e}"))?;
        if !status_ok(st) {
            return Err(format!("订阅状态通知失败（status={}）", st.0));
        }

        // 通知回调：只拷字节并丢进 channel（不阻塞 WinRT 线程）
        let tx_a = tx.clone();
        let audio_token = audio_chr
            .ValueChanged(&TypedEventHandler::<
                GattCharacteristic,
                GattValueChangedEventArgs,
            >::new(
                move |_sender: Ref<GattCharacteristic>,
                      args: Ref<GattValueChangedEventArgs>| {
                    if let Some(args) = args.as_ref() {
                        if let Ok(buf) = args.CharacteristicValue() {
                            if let Some(v) = read_buffer(&buf) {
                                let _ = tx_a.send(RemoteEvent::Audio(v));
                            }
                        }
                    }
                    Ok(())
                },
            ))
            .map_err(|e| format!("挂音频通知回调失败：{e}"))?;
        let tx_c = tx.clone();
        let ctl_token = match ctl_chr.ValueChanged(&TypedEventHandler::<
            GattCharacteristic,
            GattValueChangedEventArgs,
        >::new(
            move |_sender: Ref<GattCharacteristic>, args: Ref<GattValueChangedEventArgs>| {
                if let Some(args) = args.as_ref() {
                    if let Ok(buf) = args.CharacteristicValue() {
                        if let Some(v) = read_buffer(&buf) {
                            let _ = tx_c.send(RemoteEvent::Status(v));
                        }
                    }
                }
                Ok(())
            },
        )) {
            Ok(t) => t,
            Err(e) => {
                let _ = audio_chr.RemoveValueChanged(audio_token);
                return Err(format!("挂状态通知回调失败：{e}"));
            }
        };

        // GET_CAPS：让遥控器进入录音态
        let run_res = (|| -> Result<(), String> {
            let caps = CryptographicBuffer::CreateFromByteArray(&GET_CAPS)
                .map_err(|e| format!("构造 GET_CAPS 失败：{e}"))?;
            let st = tx_chr
                .WriteValueWithOptionAsync(&caps, GattWriteOption::WriteWithoutResponse)
                .map_err(|e| format!("发送 GET_CAPS 失败：{e}"))?
                .join()
                .map_err(|e| format!("发送 GET_CAPS 失败：{e}"))?;
            if !status_ok(st) {
                return Err(format!("发送 GET_CAPS 失败（status={}）", st.0));
            }

            let _ = tx.send(RemoteEvent::Connected);

            // 保持连接：轮询连接状态；掉线就返回重连。保持各 WinRT 对象存活到循环结束。
            let mut miss = 0u32;
            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let connected = device
                    .ConnectionStatus()
                    .map(|s| s == BluetoothConnectionStatus::Connected)
                    .unwrap_or(false);
                if connected {
                    miss = 0;
                } else {
                    miss += 1;
                    if miss >= 3 {
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(300));
            }
            Ok(())
        })();

        // 显式注销 WinRT 回调，避免重连时残留幽灵占用（GATT status=3 / AccessDenied）
        let _ = audio_chr.RemoveValueChanged(audio_token);
        let _ = ctl_chr.RemoveValueChanged(ctl_token);
        run_res
    })();

    let _ = service.Close();
    inner
}

// 让 windows crate 的接口 trait 在未显式使用时也不报 unused（编译期零开销）
#[allow(dead_code)]
fn _keep_traits(_: Option<DataReader>) {}
