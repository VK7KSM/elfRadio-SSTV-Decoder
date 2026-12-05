//! VIS 码检测。
//!
//! 结构：1900 Hz 引导音 300 ms → 1200 Hz 间隔 10 ms → 1900 Hz 引导音 300 ms
//! → 起始位 1200 Hz 30 ms → 7 个数据位 + 1 个偶校验位（各 30 ms，低位在前，1100 Hz = 1，1300 Hz = 0）
//! → 停止位 1200 Hz 30 ms。之后紧接图像。
//!
//! 引导音的实测频率顺便给出频偏。

use super::dsp::Demod;
use super::modes::{by_vis, Spec};

#[derive(Clone, Copy, Debug)]
pub struct Vis {
    /// 引导音开始（用来切分多张图）
    pub t_leader: f64,
    /// 起始位开始
    pub t_start_bit: f64,
    /// 停止位结束 = 图像开始
    pub t_image: f64,
    pub code: u8,
    pub spec: &'static Spec,
    pub df: f64,
    /// 各位判决的平均余量（Hz），越大越可靠
    pub margin: f64,
}

pub fn detect(dm: &Demod) -> Vec<Vis> {
    detect_range(dm, dm.start(), dm.dur())
}

/// 只在 [t0, t1) 里找引导音（流式用）
pub fn detect_range(dm: &Demod, t0: f64, t1: f64) -> Vec<Vis> {
    let step = 2e-3;
    let f10 = dm.smoothed_range(step, 10e-3, t0, t1);
    let n = f10.len();
    let mut out: Vec<Vis> = Vec::new();
    // 找稳定的 1650–2150 Hz 单音，长度 ≥ 150 ms
    let mut i = 0;
    while i < n {
        let ok = |k: usize| f10[k] > 1650.0 && f10[k] < 2150.0
            && k >= 10 && (f10[k] - f10[k - 10]).abs() < 60.0;
        if !ok(i) { i += 1; continue; }
        let a = i;
        while i < n && ok(i) { i += 1; }
        let b = i; // 不稳定的第一个点
        let dur = (b - a) as f64 * step;
        if dur < 0.15 { continue; }
        let mut seg: Vec<f64> = f10[a..b].to_vec();
        seg.sort_by(|x, y| x.partial_cmp(y).unwrap());
        let df = seg[seg.len() / 2] - 1900.0;
        let t_end = t0 + b as f64 * step;
        if std::env::var("SSTV_V2_DEBUG").is_ok() {
            eprintln!("  引导音候选 {:.3}–{:.3}s 频率 {:.0}", t0 + a as f64 * step, t_end, df + 1900.0);
        }
        if let Some(v) = decode_bits(dm, t_end, df, t0 + a as f64 * step) {
            if !out.iter().any(|o| (o.t_start_bit - v.t_start_bit).abs() < 0.2) {
                out.push(v);
            }
        }
    }
    out
}

/// 在引导音结束附近找起始位，读出 8 位
fn decode_bits(dm: &Demod, t_end: f64, df: f64, t_leader: f64) -> Option<Vis> {
    let f1200 = 1200.0 + df;
    let mut best: Option<Vis> = None;
    let mut t = t_end - 0.025;
    while t <= t_end + 0.025 {
        let bit = |k: usize| dm.freq(t + 0.030 * k as f64 + 0.006, t + 0.030 * (k + 1) as f64 - 0.006);
        let start = bit(0)?;
        if (start - f1200).abs() > 70.0 { t += 0.001; continue; }
        let mut code: u8 = 0;
        let mut ones = 0;
        let mut margin = 0.0;
        let mut good = true;
        for k in 0..8 {
            let f = bit(k + 1)?;
            let d = f1200 - f; // >0 → 1100 Hz → 1
            if d.abs() < 25.0 || d.abs() > 220.0 { good = false; break; }
            margin += d.abs();
            if d > 0.0 {
                ones += 1;
                if k < 7 { code |= 1 << k; }
            }
        }
        if !good || ones % 2 != 0 { t += 0.001; continue; }
        // 停止位
        let stop = bit(9)?;
        if (stop - f1200).abs() > 90.0 { t += 0.001; continue; }
        if let Some(spec) = by_vis(code) {
            let m = margin / 8.0;
            if best.map_or(true, |b| m > b.margin) {
                best = Some(Vis { t_leader, t_start_bit: t, t_image: t + 0.300, code, spec, df, margin: m });
            }
        }
        t += 0.001;
    }
    best
}
