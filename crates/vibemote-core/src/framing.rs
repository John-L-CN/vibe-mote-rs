//! 双端共享流式分帧协议（蓝牙 SPP 与任意字节流传输共用）。
//!
//! 帧格式（5 字节帧头 + 负载）：
//! - `[1B kind][4B u32 big-endian len][payload]`
//! - `kind = 0x01`：UTF-8 JSON 文本帧（`ClientMsg` / `ServerMsg`）
//! - `kind = 0x02`：二进制帧（16 kHz / 单声道 / PCM16 LE 音频块）
//!
//! 单帧负载上限 [`MAX_FRAME_LEN`]（256 KB），超限或未知 `kind` 一律按非法帧拒绝，
//! 防止脏包导致对端 OOM 或协议状态错乱。

use std::io::{self, Read};

/// 专属 128-bit 蓝牙 SPP 服务 UUID，避免与通用串口 / NUS 冲突（双端唯一真相源）。
pub const BT_SPP_SERVICE_UUID_STR: &str = "b8c5e310-7d4a-4f2b-9a1e-5c8d3f2a0001";
/// SDP 服务展示名。
pub const BT_SPP_SERVICE_NAME: &str = "VibeMote SPP";
/// 文本帧：UTF-8 JSON（`ClientMsg` / `ServerMsg`）。
pub const FRAME_KIND_TEXT: u8 = 0x01;
/// 二进制帧：16 kHz / 单声道 / PCM16 LE 音频块。
pub const FRAME_KIND_BINARY: u8 = 0x02;
/// 单帧负载上限（256 KB），防脏包 OOM。
pub const MAX_FRAME_LEN: usize = 256 * 1024;
/// 帧头长度：1 字节 kind + 4 字节大端长度。
pub const FRAME_HEADER_LEN: usize = 5;

fn is_valid_kind(kind: u8) -> bool {
    kind == FRAME_KIND_TEXT || kind == FRAME_KIND_BINARY
}

/// 把一帧编码成字节序列（5 字节帧头 + 负载）。
pub fn encode_frame(kind: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
    if !is_valid_kind(kind) {
        return Err(format!("未知帧类型：0x{kind:02x}"));
    }
    if payload.len() > MAX_FRAME_LEN {
        return Err(format!(
            "帧负载超限：{} 字节 > 上限 {MAX_FRAME_LEN} 字节",
            payload.len()
        ));
    }
    let mut out = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// 写入完整一帧并 flush（便于串口 / RFCOMM 小包立即送达）。
pub fn write_frame<W: io::Write>(writer: &mut W, kind: u8, payload: &[u8]) -> io::Result<()> {
    let frame = encode_frame(kind, payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    writer.write_all(&frame)?;
    writer.flush()
}

fn read_first_byte<R: Read>(reader: &mut R) -> io::Result<Option<u8>> {
    let mut b = [0u8; 1];
    loop {
        match reader.read(&mut b) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(b[0])),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// 读取一帧：
/// - 正常 EOF（首字节前）返回 `Ok(None)`；
/// - 半包 EOF 返回 `UnexpectedEof`；
/// - 未知 `kind` 或长度超过 [`MAX_FRAME_LEN`] 返回 `InvalidData`。
pub fn read_frame<R: Read>(reader: &mut R) -> io::Result<Option<(u8, Vec<u8>)>> {
    let Some(kind) = read_first_byte(reader)? else {
        return Ok(None);
    };
    if !is_valid_kind(kind) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("未知帧类型：0x{kind:02x}"),
        ));
    }
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("帧负载超限：{len} 字节 > 上限 {MAX_FRAME_LEN} 字节"),
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok(Some((kind, payload)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// 模拟串口 / 分段到达：每次 `read` 最多吐出 `step` 字节。
    struct SegmentedReader<'a> {
        data: &'a [u8],
        pos: usize,
        step: usize,
    }

    impl<'a> Read for SegmentedReader<'a> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.data.len() {
                return Ok(0);
            }
            let n = buf.len().min(self.step).min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    #[test]
    fn constants_match_contract() {
        assert_eq!(
            BT_SPP_SERVICE_UUID_STR,
            "b8c5e310-7d4a-4f2b-9a1e-5c8d3f2a0001"
        );
        assert_eq!(BT_SPP_SERVICE_NAME, "VibeMote SPP");
        assert_eq!(FRAME_KIND_TEXT, 0x01);
        assert_eq!(FRAME_KIND_BINARY, 0x02);
        assert_eq!(MAX_FRAME_LEN, 256 * 1024);
        assert_eq!(FRAME_HEADER_LEN, 5);
    }

    #[test]
    fn encode_frame_has_big_endian_header_and_roundtrips() {
        let text = b"{\"type\":\"ping\",\"ts\":1}";
        let frame = encode_frame(FRAME_KIND_TEXT, text).unwrap();
        assert_eq!(frame[0], FRAME_KIND_TEXT);
        assert_eq!(&frame[1..5], &(text.len() as u32).to_be_bytes());
        assert_eq!(&frame[5..], text);
        assert_eq!(frame.len(), FRAME_HEADER_LEN + text.len());

        let pcm = vec![0x11u8, 0x22, 0x33, 0x44, 0x55];
        let frame = encode_frame(FRAME_KIND_BINARY, &pcm).unwrap();
        assert_eq!(frame[0], FRAME_KIND_BINARY);
        assert_eq!(&frame[1..5], &[0, 0, 0, 5]);
        assert_eq!(&frame[5..], &pcm[..]);

        // 空负载合法
        let empty = encode_frame(FRAME_KIND_BINARY, &[]).unwrap();
        assert_eq!(empty, vec![FRAME_KIND_BINARY, 0, 0, 0, 0]);
    }

    #[test]
    fn write_and_read_multiple_frames_from_stream() {
        let mut buf = Vec::new();
        write_frame(&mut buf, FRAME_KIND_TEXT, b"hello").unwrap();
        write_frame(&mut buf, FRAME_KIND_BINARY, &[1, 2, 3, 4]).unwrap();
        write_frame(&mut buf, FRAME_KIND_TEXT, b"").unwrap();

        let mut cur = Cursor::new(buf);
        assert_eq!(
            read_frame(&mut cur).unwrap(),
            Some((FRAME_KIND_TEXT, b"hello".to_vec()))
        );
        assert_eq!(
            read_frame(&mut cur).unwrap(),
            Some((FRAME_KIND_BINARY, vec![1, 2, 3, 4]))
        );
        assert_eq!(
            read_frame(&mut cur).unwrap(),
            Some((FRAME_KIND_TEXT, Vec::new()))
        );
        assert_eq!(read_frame(&mut cur).unwrap(), None);
        assert_eq!(read_frame(&mut cur).unwrap(), None);
    }

    #[test]
    fn read_frame_reassembles_segmented_reads() {
        let payload = vec![0xABu8; 1500];
        let mut wire = encode_frame(FRAME_KIND_TEXT, b"welcome").unwrap();
        wire.extend_from_slice(&encode_frame(FRAME_KIND_BINARY, &payload).unwrap());
        let mut r = SegmentedReader {
            data: &wire,
            pos: 0,
            step: 3,
        };
        assert_eq!(
            read_frame(&mut r).unwrap(),
            Some((FRAME_KIND_TEXT, b"welcome".to_vec()))
        );
        assert_eq!(
            read_frame(&mut r).unwrap(),
            Some((FRAME_KIND_BINARY, payload.clone()))
        );
        assert_eq!(read_frame(&mut r).unwrap(), None);
    }

    #[test]
    fn empty_stream_is_clean_eof() {
        let mut r = Cursor::new(Vec::<u8>::new());
        assert_eq!(read_frame(&mut r).unwrap(), None);
    }

    #[test]
    fn rejects_unknown_kind_both_directions() {
        assert!(encode_frame(0x00, b"x").is_err());
        assert!(encode_frame(0x03, b"x").is_err());
        assert_eq!(encode_frame(0xff, b"").unwrap_err(), "未知帧类型：0xff");
        let mut r = Cursor::new(vec![0x7Fu8, 0, 0, 0, 1, 0x41]);
        let err = read_frame(&mut r).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_overlong_payload_both_directions() {
        let too_big = vec![0u8; MAX_FRAME_LEN + 1];
        let err = encode_frame(FRAME_KIND_BINARY, &too_big).unwrap_err();
        assert!(err.contains("超限"));

        // 手工构造声称 len = MAX_FRAME_LEN + 1 的帧头，不附带负载也必须直接拦截
        let mut wire = vec![FRAME_KIND_TEXT];
        wire.extend_from_slice(&((MAX_FRAME_LEN + 1) as u32).to_be_bytes());
        let mut r = Cursor::new(wire);
        let err = read_frame(&mut r).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // 恰好等于上限允许
        let max = vec![0x5Au8; MAX_FRAME_LEN];
        let encoded = encode_frame(FRAME_KIND_BINARY, &max).unwrap();
        let mut r = Cursor::new(encoded);
        let (kind, got) = read_frame(&mut r).unwrap().unwrap();
        assert_eq!(kind, FRAME_KIND_BINARY);
        assert_eq!(got.len(), MAX_FRAME_LEN);
        assert!(got.iter().all(|&b| b == 0x5A));
    }

    #[test]
    fn partial_frame_reports_unexpected_eof() {
        // 只有 kind，没有长度字段
        let mut r = Cursor::new(vec![FRAME_KIND_TEXT, 0, 0]);
        assert_eq!(
            read_frame(&mut r).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        // 有完整头但负载不足
        let mut wire = vec![FRAME_KIND_BINARY];
        wire.extend_from_slice(&(8u32).to_be_bytes());
        wire.extend_from_slice(&[1, 2, 3]);
        let mut r = Cursor::new(wire);
        assert_eq!(
            read_frame(&mut r).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
