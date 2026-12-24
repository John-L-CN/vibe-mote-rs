//! VibeMote 双端共享核心（PC 上位机 + Android 原生库共用）。
//!
//! 本 crate 只依赖 `serde` / `serde_json`，不引入任何平台或异步运行时依赖，
//! 可直接编译进 Android `.so`（arm64-v8a / armeabi-v7a）与 Windows 上位机。

pub mod framing;
pub mod pcm;
pub mod presets;
pub mod protocol;
