//! UDP 局域网主机自动发现：广播 `VIBEMOTE_DISCOVER_V1` 到 `255.255.255.255:18789`
//! 并兼容子网广播地址，在超时时间内收集去重后的 PC 应答（附源 IP）。

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use vibemote_core::protocol::{DiscoverReply, DISCOVER_PORT, DISCOVER_REQUEST, PROTOCOL_VERSION};

/// 发现到的局域网 PC（`host` 为应答源 IP，`port` 为 PC 实际监听的 WS 端口）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DiscoveredHost {
    pub host: String,
    pub port: u16,
    pub reply: DiscoverReply,
}

/// 由本机主路由地址推导 /24 子网广播地址（兼容部分 Android 设备对 255.255.255.255 的限制）。
fn primary_local_ipv4() -> Option<Ipv4Addr> {
    for target in ["8.8.8.8:80", "192.168.1.1:80", "10.0.0.1:80"] {
        if let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    if let IpAddr::V4(v4) = addr.ip() {
                        if !v4.is_loopback() && !v4.is_unspecified() {
                            return Some(v4);
                        }
                    }
                }
            }
        }
    }
    None
}

fn broadcast_targets() -> Vec<SocketAddr> {
    let mut targets = vec![SocketAddr::new(
        IpAddr::V4(Ipv4Addr::BROADCAST),
        DISCOVER_PORT,
    )];
    if let Some(local) = primary_local_ipv4() {
        let o = local.octets();
        let subnet = Ipv4Addr::new(o[0], o[1], o[2], 255);
        let addr = SocketAddr::new(IpAddr::V4(subnet), DISCOVER_PORT);
        if !targets.contains(&addr) {
            targets.push(addr);
        }
    }
    targets
}

/// 解析并校验一条 UDP 发现应答。
pub fn parse_discover_reply(data: &[u8]) -> Option<DiscoverReply> {
    let reply: DiscoverReply = serde_json::from_slice(data).ok()?;
    if reply.protocol_version != PROTOCOL_VERSION {
        return None;
    }
    Some(reply)
}

/// 广播发现局域网 PC，最多等待 `timeout_ms` 毫秒（限制在 100..=10000）。
pub fn discover_hosts(timeout_ms: u64) -> Vec<DiscoveredHost> {
    let timeout = Duration::from_millis(timeout_ms.clamp(100, 10_000));
    let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) else {
        return Vec::new();
    };
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(80)));

    let targets = broadcast_targets();
    for target in &targets {
        let _ = sock.send_to(DISCOVER_REQUEST, target);
    }

    let start = Instant::now();
    let deadline = start + timeout;
    let mut next_resend = start + Duration::from_millis(300);
    let mut seen: HashSet<(String, u16, String)> = HashSet::new();
    let mut out = Vec::new();
    let mut buf = [0u8; 1024];

    while Instant::now() < deadline {
        let now = Instant::now();
        if now >= next_resend && next_resend < deadline {
            // 兼容 Wi-Fi 省电模式下首包丢失：中途补发一次
            for target in &targets {
                let _ = sock.send_to(DISCOVER_REQUEST, target);
            }
            next_resend = deadline + Duration::from_secs(3600);
        }
        match sock.recv_from(&mut buf) {
            Ok((n, src)) => {
                let Some(reply) = parse_discover_reply(&buf[..n]) else {
                    continue;
                };
                if reply.ws_port == 0 {
                    continue;
                }
                let key = (src.ip().to_string(), reply.ws_port, reply.host_name.clone());
                if seen.insert(key) {
                    out.push(DiscoveredHost {
                        host: src.ip().to_string(),
                        port: reply.ws_port,
                        reply,
                    });
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_discover_reply_and_rejects_wrong_version() {
        let reply = DiscoverReply {
            protocol_version: PROTOCOL_VERSION,
            server_version: "0.3.0".into(),
            host_name: "DESKTOP-TEST".into(),
            ws_port: 18788,
            active_preset: Some("cursor".into()),
        };
        let json = serde_json::to_vec(&reply).unwrap();
        assert_eq!(parse_discover_reply(&json), Some(reply));
        assert!(parse_discover_reply(b"not json").is_none());

        let wrong = DiscoverReply {
            protocol_version: PROTOCOL_VERSION + 1,
            server_version: "0.3.0".into(),
            host_name: "X".into(),
            ws_port: 18788,
            active_preset: None,
        };
        assert!(parse_discover_reply(&serde_json::to_vec(&wrong).unwrap()).is_none());
    }

    #[test]
    fn broadcast_targets_include_limited_broadcast() {
        let targets = broadcast_targets();
        assert!(targets
            .contains(&SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), DISCOVER_PORT)));
        assert!(!targets.is_empty());
    }

    #[test]
    fn discover_with_short_timeout_returns_without_panic() {
        let hosts = discover_hosts(100);
        // 测试环境可能没有回应的 PC，不要求非空，只要求迅速安全返回
        assert!(hosts.len() < 64);
    }
}
