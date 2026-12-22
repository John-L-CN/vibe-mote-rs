//! 双端共享 PCM16 分帧器：16 kHz 单声道 i16 LE 字节 -> 640 字节（20 ms）帧。
//!
//! 手机端麦克风录音直通时 `apply_gain = false`（跳过激进放大，仅原样切帧并统计 RMS 电平）；
//! 需要轻度防削波软限幅时传 `apply_gain = true`。

/// 采样率：16 kHz。
pub const PCM_SAMPLE_RATE: u32 = 16_000;
/// 声道数：单声道。
pub const PCM_CHANNELS: u8 = 1;
/// 一帧 20 ms @ 16 kHz 单声道 i16 的字节数。
pub const PCM_FRAME_BYTES: usize = 640;
/// 一帧时长（毫秒）。
pub const PCM_FRAME_MS: u32 = 20;

#[derive(Clone, Debug)]
pub struct Pcm16Framer {
    pending: Vec<u8>,
    level: f32,
    apply_gain: bool,
}

impl Pcm16Framer {
    /// `apply_gain = false`：手机直通，原样分帧（不做增益/软限幅，只计算电平）。
    /// `apply_gain = true`：做轻度防削波软限幅（tanh 软膝 + 轻微预增益）。
    pub fn new(apply_gain: bool) -> Self {
        Self {
            pending: Vec::with_capacity(PCM_FRAME_BYTES * 2),
            level: 0.0,
            apply_gain,
        }
    }

    pub fn apply_gain(&self) -> bool {
        self.apply_gain
    }

    /// 当前平滑 RMS 电平（0.0..=1.0），用于手机端声波柱与 PC 端状态回传。
    pub fn level(&self) -> f32 {
        self.level.clamp(0.0, 1.0)
    }

    /// 喂入原始 PCM16 LE 字节切片，返回所有凑满 640 字节的帧。
    pub fn feed(&mut self, pcm: &[u8]) -> Vec<Vec<u8>> {
        if pcm.is_empty() {
            return Vec::new();
        }
        self.pending.extend_from_slice(pcm);
        let mut out = Vec::new();
        while self.pending.len() >= PCM_FRAME_BYTES {
            let frame: Vec<u8> = self.pending.drain(..PCM_FRAME_BYTES).collect();
            let frame = if self.apply_gain {
                Self::soft_limit_frame(&frame)
            } else {
                frame
            };
            self.update_level(&frame);
            out.push(frame);
        }
        out
    }

    /// 收尾：把不足 640 字节的尾巴补零成完整一帧；没有残留时返回 None。
    pub fn flush_partial(&mut self) -> Option<Vec<u8>> {
        if self.pending.is_empty() {
            return None;
        }
        let rem = std::mem::take(&mut self.pending);
        let mut frame = vec![0u8; PCM_FRAME_BYTES];
        let n = rem.len().min(PCM_FRAME_BYTES);
        frame[..n].copy_from_slice(&rem[..n]);
        if self.apply_gain {
            frame = Self::soft_limit_frame(&frame);
        }
        Some(frame)
    }

    /// 清空未成帧残留与电平（新一段语音开始/结束时调用）。
    pub fn reset(&mut self) {
        self.pending.clear();
        self.level = 0.0;
    }

    /// 轻度防削波：tanh 软限幅（k = 0.9，预增益 1.35）后回写 i16 LE。
    fn soft_limit_frame(frame: &[u8]) -> Vec<u8> {
        const K: f32 = 0.9;
        const PRE_GAIN: f32 = 1.35;
        let mut out = Vec::with_capacity(frame.len());
        for chunk in frame.chunks_exact(2) {
            let s = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0;
            let y = K * ((s * PRE_GAIN) / K).tanh();
            let v = (y.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    fn update_level(&mut self, frame: &[u8]) {
        let mut sum_sq = 0.0f64;
        let mut n = 0usize;
        for chunk in frame.chunks_exact(2) {
            let s = i16::from_le_bytes([chunk[0], chunk[1]]) as f64 / 32768.0;
            sum_sq += s * s;
            n += 1;
        }
        let rms = if n > 0 {
            (sum_sq / n as f64).sqrt() as f32
        } else {
            0.0
        };
        let target = (rms * 3.2).clamp(0.0, 1.0);
        self.level = (self.level * 0.8 + target * 0.2).clamp(0.0, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm_sine(samples: usize, amp: f32) -> Vec<u8> {
        let mut out = Vec::with_capacity(samples * 2);
        for i in 0..samples {
            let t = i as f32 / PCM_SAMPLE_RATE as f32;
            let v = ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * amp * 32767.0) as i16;
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    #[test]
    fn frames_are_exactly_640_bytes() {
        let mut f = Pcm16Framer::new(false);
        // 1600 samples = 3200 bytes = 5 帧整
        let pcm = pcm_sine(1600, 0.5);
        let frames = f.feed(&pcm);
        assert_eq!(frames.len(), 5);
        assert!(frames.iter().all(|fr| fr.len() == PCM_FRAME_BYTES));
        // 原样直通：帧内容与输入一致
        assert_eq!(frames.concat(), pcm);
        assert!(f.flush_partial().is_none());
    }

    #[test]
    fn partial_tail_zero_padded_and_reset() {
        let mut f = Pcm16Framer::new(false);
        let pcm = vec![0x11u8; 1000];
        assert_eq!(f.feed(&pcm).len(), 1); // 640B 成 1 帧，剩 360B
        let tail = f.flush_partial().expect("应有尾部帧");
        assert_eq!(tail.len(), PCM_FRAME_BYTES);
        assert_eq!(tail[..360], vec![0x11u8; 360][..]);
        assert!(tail[360..].iter().all(|&b| b == 0));
        assert!(f.flush_partial().is_none());

        let _ = f.feed(&pcm_sine(64, 0.8));
        assert!(f.level() > 0.0);
        f.reset();
        assert_eq!(f.level(), 0.0);
    }

    #[test]
    fn level_tracks_signal_and_is_clamped() {
        let mut f = Pcm16Framer::new(false);
        assert_eq!(f.level(), 0.0);
        for _ in 0..10 {
            let _ = f.feed(&pcm_sine(640, 1.0));
        }
        let lv = f.level();
        assert!(lv > 0.2 && lv <= 1.0, "level={lv}");
    }

    #[test]
    fn soft_limit_keeps_pcm16_range_and_differs_from_raw() {
        let mut raw = Pcm16Framer::new(false);
        let mut lim = Pcm16Framer::new(true);
        let pcm = pcm_sine(640, 0.98);
        let a = raw.feed(&pcm);
        let b = lim.feed(&pcm);
        assert_eq!(b[0].len(), PCM_FRAME_BYTES);
        assert_ne!(a[0], b[0], "apply_gain 应产生软限幅后的样本");
        // 峰值不应削顶到 i16 边界以外（i16 天然有界，检查软限幅后峰值 < 32767）
        let peak = b[0]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(peak < 32767, "peak={peak}");
    }
}
