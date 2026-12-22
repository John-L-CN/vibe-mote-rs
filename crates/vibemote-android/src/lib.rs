//! VibeMote Android 5.0+ 原生核心库（`libvibemote_android.so`）：
//! - [`discovery`]：UDP 18789 局域网主机自动发现；
//! - [`net`]：纯同步 `ws://` 客户端（无 Tokio、无 TLS）、指数退避重连、10s 心跳 RTT、PCM16 分帧；
//! - [`jni_bridge`]：薄 JNI 桥（全方法 `catch_unwind` + 零 `unwrap`，绝不让 panic 跨 FFI）。

pub mod discovery;
pub mod jni_bridge;
pub mod net;
