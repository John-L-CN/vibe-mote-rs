//! 遥控器麦克风音频：ATVV 128B IMA ADPCM -> 16 kHz 单声道 f32 -> 豆包 ASR 用的 PCM16。
//!
//! 与 Python 版 voice.py 的处理链保持同一套参数：
//! IMA 解码（高 nibble 先）→ 去直流 → 100 Hz 二阶高通 → AGC / 固定增益 →
//! tanh 软限幅 → int16。另外输出 0..1 的电平供悬浮麦克风标志做波形动画。
//!
//! 手机端 WiFi/USB 直连走 [`AudioPipeline::feed_pcm16`]，复用双端共享的
//! [`vibemote_core::pcm::Pcm16Framer`] 完成 640B 分帧与 RMS 电平统计。

use vibemote_core::pcm::Pcm16Framer;

pub const STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408,
    449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066,
    2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630,
    9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794,
    32767,
];

pub const INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

pub const SR_IN: f32 = 16000.0;
pub const FRAME_BYTES: usize = 640; // 20 ms @ 16 kHz mono i16

#[derive(Default)]
pub struct ImaDecoder {
    predictor: i32,
    index: i32,
}

impl ImaDecoder {
    pub fn reset(&mut self) {
        self.predictor = 0;
        self.index = 0;
    }

    /// ATVV 是**高 nibble 先**。128 字节 -> 256 个 i16 样本。
    pub fn decode(&mut self, data: &[u8], out: &mut Vec<i16>) {
        out.clear();
        let mut pred = self.predictor;
        let mut idx = self.index;
        for &byte in data {
            for nib in [(byte >> 4) & 0x0f, byte & 0x0f] {
                let step = STEP_TABLE[idx as usize];
                let mut diff = step >> 3;
                if nib & 1 != 0 {
                    diff += step >> 2;
                }
                if nib & 2 != 0 {
                    diff += step >> 1;
                }
                if nib & 4 != 0 {
                    diff += step;
                }
                pred = if nib & 8 != 0 { pred - diff } else { pred + diff };
                pred = pred.clamp(-32768, 32767);
                idx += INDEX_TABLE[nib as usize];
                idx = idx.clamp(0, 88);
                out.push(pred as i16);
            }
        }
        self.predictor = pred;
        self.index = idx;
    }
}

pub struct DcBlocker {
    a: f32,
    x1: f32,
    y1: f32,
}

impl DcBlocker {
    pub fn new() -> Self {
        Self {
            a: 0.995,
            x1: 0.0,
            y1: 0.0,
        }
    }
    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }
    pub fn process(&mut self, x: &mut [f32]) {
        let a = self.a;
        let (mut x1, mut y1) = (self.x1, self.y1);
        for v in x.iter_mut() {
            let y = *v - x1 + a * y1;
            x1 = *v;
            y1 = y;
            *v = y;
        }
        self.x1 = x1;
        self.y1 = y1;
    }
}

pub struct HighPass {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl HighPass {
    pub fn new(fc: f32, sr: f32, q: f32) -> Self {
        let w0 = 2.0 * std::f32::consts::PI * fc / sr;
        let cw = w0.cos();
        let sw = w0.sin();
        let alpha = sw / (2.0 * q);
        let a0 = 1.0 + alpha;
        let b0 = ((1.0 + cw) / 2.0) / a0;
        let b1 = -(1.0 + cw) / a0;
        let b2 = ((1.0 + cw) / 2.0) / a0;
        let a1 = (-2.0 * cw) / a0;
        let a2 = (1.0 - alpha) / a0;
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }
    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.x2 = 0.0;
        self.y1 = 0.0;
        self.y2 = 0.0;
    }
    pub fn process(&mut self, x: &mut [f32]) {
        let (b0, b1, b2, a1, a2) = (self.b0, self.b1, self.b2, self.a1, self.a2);
        let (mut x1, mut x2, mut y1, mut y2) = (self.x1, self.x2, self.y1, self.y2);
        for v in x.iter_mut() {
            let vv = *v;
            let y = b0 * vv + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
            x2 = x1;
            x1 = vv;
            y2 = y1;
            y1 = y;
            *v = y;
        }
        self.x1 = x1;
        self.x2 = x2;
        self.y1 = y1;
        self.y2 = y2;
    }
}

pub struct Agc {
    target: f32,
    lo: f32,
    hi: f32,
    decay: f32,
    peak: f32,
    gain: f32,
}

impl Agc {
    /// 遥控器麦克风原始电平偏小，初始增益从 3.5 起步，避免开头前几百毫秒声音过小被 VAD 丢弃。
    const INIT_GAIN: f32 = 3.5;
    /// 低于该峰值视为静音/环境底噪（约 -36 dBFS），不再继续拉高增益，避免静音期间把底噪泵浦到上限。
    const NOISE_FLOOR: f32 = 0.015;

    pub fn new() -> Self {
        Self {
            target: 0.35,
            lo: 1.0,
            hi: 8.0,
            decay: 0.992,
            peak: 0.0,
            gain: Self::INIT_GAIN,
        }
    }
    pub fn reset(&mut self) {
        self.peak = 0.0;
        self.gain = Self::INIT_GAIN;
    }
    pub fn process(&mut self, x: &mut [f32]) {
        let mut peak: f32 = 0.0;
        for v in x.iter() {
            let a = v.abs();
            if a > peak {
                peak = a;
            }
        }
        self.peak = peak.max(self.peak * self.decay);
        if self.peak >= Self::NOISE_FLOOR {
            let want = (self.target / self.peak).clamp(self.lo, self.hi);
            // 大声快压（attack）、小声缓升（release），避免硬跳或冷启动锁死在 1.0
            let alpha = if want < self.gain { 0.25 } else { 0.06 };
            self.gain += (want - self.gain) * alpha;
        } else {
            // 静音/环境底噪期间缓慢回归默认增益，避免把底噪放大到上限污染 VAD 与首音节削波
            self.gain += (Self::INIT_GAIN - self.gain) * 0.01;
        }
        let g = self.gain;
        for v in x.iter_mut() {
            *v *= g;
        }
    }
}

pub struct AudioPipeline {
    decoder: ImaDecoder,
    dc: DcBlocker,
    hp: HighPass,
    agc: Agc,
    use_agc: bool,
    gain: f32,
    pending: Vec<u8>,
    tmp_i16: Vec<i16>,
    tmp_f32: Vec<f32>,
    level: f32,
    // 手机端 PCM16 直通分帧器（不经过 ADPCM 解码，apply_gain = false）
    framer: Pcm16Framer,
}

impl AudioPipeline {
    pub fn new(gain: f32, use_agc: bool) -> Self {
        Self {
            decoder: ImaDecoder::default(),
            dc: DcBlocker::new(),
            hp: HighPass::new(100.0, SR_IN, 0.707),
            agc: Agc::new(),
            use_agc,
            gain: gain.max(0.1),
            pending: Vec::with_capacity(1024),
            tmp_i16: Vec::with_capacity(256),
            tmp_f32: Vec::with_capacity(256),
            level: 0.0,
            framer: Pcm16Framer::new(false),
        }
    }

    pub fn reset(&mut self) {
        self.decoder.reset();
        self.dc.reset();
        self.hp.reset();
        self.agc.reset();
        self.pending.clear();
        self.level = 0.0;
        self.framer.reset();
    }

    /// 手机端原始 16 kHz 单声道 PCM16 LE 直通分帧（复用共享 `Pcm16Framer`）。
    /// 返回所有凑满 640B（20 ms）的帧，并同步更新当前 RMS 电平。
    pub fn feed_pcm16(&mut self, pcm: &[u8]) -> Vec<Vec<u8>> {
        let frames = self.framer.feed(pcm);
        self.level = self.framer.level();
        frames
    }

    /// 手机端语音收尾：把不足 640B 的 PCM 尾巴补零成一帧。
    pub fn flush_pcm16_partial(&mut self) -> Option<Vec<u8>> {
        let tail = self.framer.flush_partial();
        self.level = self.framer.level();
        tail
    }

    /// 收尾统一入口：ADPCM 链路（遥控器）或 PCM16 链路（手机）的未成帧尾部二选一。
    pub fn flush_tail(&mut self) -> Option<Vec<u8>> {
        self.flush_partial().or_else(|| self.flush_pcm16_partial())
    }

    pub fn set_params(&mut self, gain: f32, use_agc: bool) {
        self.gain = gain.max(0.1);
        self.use_agc = use_agc;
    }

    /// 当前平滑电平（0.0..=1.0），给悬浮麦克风标志的波形用。
    pub fn level(&self) -> f32 {
        self.level.clamp(0.0, 1.0)
    }

    /// 喂一帧 128B ADPCM，返回所有凑满 20 ms（640B）的 PCM16 帧。
    pub fn feed_adpcm(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        self.decoder.decode(frame, &mut self.tmp_i16);
        self.tmp_f32.clear();
        self.tmp_f32
            .extend(self.tmp_i16.iter().map(|&v| v as f32 / 32768.0));
        self.dc.process(&mut self.tmp_f32);
        self.hp.process(&mut self.tmp_f32);
        if self.use_agc {
            self.agc.process(&mut self.tmp_f32);
        } else {
            let g = self.gain;
            for v in self.tmp_f32.iter_mut() {
                *v *= g;
            }
        }
        // 软限幅 + 转 int16；同时累计这一帧的 RMS 做电平
        let k = 0.9f32;
        let mut sum_sq = 0.0f32;
        let n = self.tmp_f32.len().max(1) as f32;
        for v in self.tmp_f32.iter_mut() {
            let y = k * (v.clone() / k).tanh();
            sum_sq += y * y;
            let s = (y * 32767.0) as i16;
            self.pending.extend_from_slice(&s.to_le_bytes());
        }
        let rms = (sum_sq / n).sqrt();
        self.level = (self.level * 0.82 + (rms * 3.2).min(1.0) * 0.18).clamp(0.0, 1.0);
        let mut out = Vec::new();
        while self.pending.len() >= FRAME_BYTES {
            let chunk: Vec<u8> = self.pending.drain(..FRAME_BYTES).collect();
            out.push(chunk);
        }
        out
    }

    /// 收尾：把不足 640B 的尾巴补零成一帧（若有）；没有残留返回 None。
    pub fn flush_partial(&mut self) -> Option<Vec<u8>> {
        if self.pending.is_empty() {
            return None;
        }
        let rem: Vec<u8> = self.pending.drain(..).collect();
        let mut chunk = vec![0u8; FRAME_BYTES];
        let n = rem.len().min(FRAME_BYTES);
        chunk[..n].copy_from_slice(&rem[..n]);
        Some(chunk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ima_decode_silence_is_zero() {
        let mut dec = ImaDecoder::default();
        let mut out = Vec::new();
        dec.decode(&[0u8; 128], &mut out);
        assert_eq!(out.len(), 256);
        assert!(out.iter().all(|&v| v == 0));
    }

    #[test]
    fn pipeline_emits_640_byte_frames() {
        let mut p = AudioPipeline::new(4.0, false);
        let mut all: Vec<u8> = Vec::new();
        for i in 0..8u8 {
            let mut frame = [0u8; 128];
            for (j, b) in frame.iter_mut().enumerate() {
                *b = i.wrapping_add(j as u8);
            }
            for chunk in p.feed_adpcm(&frame) {
                all.extend_from_slice(&chunk);
            }
        }
        // 8 * 128B ADPCM -> 2048 samples -> 4096 bytes -> 6 帧(3840B) + 256B 尾巴
        assert_eq!(all.len(), 6 * 640);
        let tail = p.flush_partial().unwrap();
        assert_eq!(tail.len(), 640);
        assert!(p.flush_partial().is_none());
    }

    #[test]
    fn feed_pcm16_frames_and_updates_level() {
        let mut p = AudioPipeline::new(4.0, true);
        let mut pcm = Vec::new();
        for i in 0..2100usize {
            let v = ((i as f32 * 0.25).sin() * 18000.0) as i16;
            pcm.extend_from_slice(&v.to_le_bytes());
        }
        // 4200B -> 6 帧整 (3840B) + 360B 尾
        let frames = p.feed_pcm16(&pcm);
        assert_eq!(frames.len(), 6);
        assert!(frames.iter().all(|f| f.len() == 640));
        assert!(p.level() > 0.05, "level={}", p.level());
        let tail = p.flush_pcm16_partial().expect("应有尾部帧");
        assert_eq!(tail.len(), 640);
        assert!(tail[360..].iter().all(|&b| b == 0));
        assert!(p.flush_pcm16_partial().is_none());
        p.reset();
        assert_eq!(p.level(), 0.0);
    }

    #[test]
    fn agc_does_not_pump_low_background_noise() {
        let mut agc = Agc::new();
        for _ in 0..100 {
            let mut noise = [0.005f32; 256];
            agc.process(&mut noise);
        }
        // 低底噪下增益应维持在默认 INIT_GAIN 附近，不会被拉高到上限
        assert!((agc.gain - Agc::INIT_GAIN).abs() < 0.2, "gain={}", agc.gain);
    }
}
