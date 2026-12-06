//! 软同步与全图叠加（2026-12-06）。
//!
//! 弱信号时单个同步脉冲只比噪声高 1 dB 左右，逐个判「有 / 没有」（sync.rs）会漏掉绝大多数，
//! 后面的拟合和出图就只能靠零星几个脉冲，定稿缺行、错位。这里不做逐个判决：
//! 1. 每 0.25 ms 算一个连续的分数 g ∈ [0, 1]：这一刻的频率有多像同步音（1200 Hz + 频偏）；
//!    没有数据（录音断档补的零）时 g = 0，叠加时自然不计；
//! 2. 同步每行出现一次，把一百多行同一相位的分数加起来（epoch folding），
//!    对候选的行周期（含收发时钟偏差）和相位找最大值。噪声互相抵消、同步一行行累加，
//!    一百行就能把同步的信噪比提高约 20 dB；
//! 3. 每一行再用前后几行一起微调相位，吸收缓慢漂移（例如卫星多普勒造成的时间压缩）。

use super::dsp::Demod;

/// 分数序列的步长
pub const STEP: f64 = 0.25e-3;
/// 测频窗口（和 sync.rs 一样）
const WIN: f64 = 1.5e-3;
/// 同步音频率的容差（高斯宽度，Hz）
const SIG_HZ: f64 = 70.0;

pub struct Soft {
    pub t0: f64,
    /// g 的前缀和：cum[i] = g[0] + … + g[i−1]，g[i] 对应 t0 + i·STEP
    cum: Vec<f64>,
}

impl Soft {
    pub fn new(dm: &Demod, df: f64, t0: f64, t1: f64) -> Soft {
        let t0 = t0.max(dm.start());
        let t1 = t1.min(dm.dur()).max(t0);
        let f = dm.smoothed_range(STEP, WIN, t0, t1);
        let mut cum = Vec::with_capacity(f.len() + 1);
        cum.push(0.0);
        let mut acc = 0.0;
        for v in f {
            let g = if v > 0.0 { let d = (v - 1200.0 - df) / SIG_HZ; (-0.5 * d * d).exp() } else { 0.0 };
            acc += g;
            cum.push(acc);
        }
        Soft { t0, cum }
    }

    pub fn end(&self) -> f64 { self.t0 + (self.cum.len() - 1) as f64 * STEP }

    #[inline]
    fn at(&self, t: f64) -> f64 {
        let last = self.cum.len() - 1;
        let p = ((t - self.t0) / STEP).clamp(0.0, last as f64);
        let i = p.floor() as usize;
        if i >= last { return self.cum[last]; }
        self.cum[i] + (self.cum[i + 1] - self.cum[i]) * (p - i as f64)
    }

    /// [t, t+w) 里 g 的平均值（超出范围的部分按 0 算）
    #[inline]
    pub fn mean(&self, t: f64, w: f64) -> f64 { (self.at(t + w) - self.at(t)) / (w / STEP) }
}

/// 叠加结果：第 k 个同步的起点在 a + b·k（a 是 lo 之后的第一个），sigma 是叠加峰高出背景多少个标准差
#[derive(Clone, Copy, Debug)]
pub struct Fold { pub a: f64, pub b: f64, pub sigma: f64 }

/// 稳健的「峰高出背景几个标准差」：(最大 − 中位数) / (1.4826 · 中位绝对偏差)，并给出最大值的位置
fn peak_sigma(p: &[f64]) -> (f64, usize) {
    let (mut im, mut mx) = (0, f64::MIN);
    for (i, &v) in p.iter().enumerate() { if v > mx { mx = v; im = i; } }
    let mut s: Vec<f64> = p.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let med = s[s.len() / 2];
    let mut d: Vec<f64> = s.iter().map(|v| (v - med).abs()).collect();
    d.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mad = d[d.len() / 2] * 1.4826;
    ((mx - med) / mad.max(1e-9), im)
}

/// 周期 b、分辨率 r 时，[lo, lo + n·b) 里各相位的叠加和（每行取宽 w 的同步窗口平均分数）
fn profile(s: &Soft, w: f64, lo: f64, n: i64, b: f64, r: f64, out: &mut Vec<f64>) {
    let np = (b / r).floor() as usize;
    out.clear();
    out.resize(np, 0.0);
    for k in 0..n {
        let base = lo + k as f64 * b;
        for (p, o) in out.iter_mut().enumerate() { *o += s.mean(base + p as f64 * r, w); }
    }
}

/// 在 [lo, hi) 里叠加所有行：周期在 b0·(1 ± ppm) 之间、相位任意，找同步分数之和最大的那一组。
/// 先 1 ms 分辨率粗找，再在附近按 0.25 ms 细找。行数少于 6 不找
pub fn search(s: &Soft, w: f64, lo: f64, hi: f64, b0: f64, ppm: f64) -> Option<Fold> {
    let lo = lo.max(s.t0);
    let hi = hi.min(s.end());
    let n = ((hi - lo) / b0).floor() as i64 - 1;
    if n < 6 { return None; }
    let mut buf = Vec::new();
    // 粗找：周期步长让最后一行的相位差不超过分辨率
    let r = 1e-3;
    let db = r / n as f64;
    let nb = ((b0 * ppm) / db).ceil() as i64;
    let mut best = (f64::MIN, b0, 0usize);
    for ib in -nb..=nb {
        let b = b0 + ib as f64 * db;
        profile(s, w, lo, n, b, r, &mut buf);
        let (sg, im) = peak_sigma(&buf);
        if sg > best.0 { best = (sg, b, im); }
    }
    // 细找：周期 ±1 个粗步长、相位 ±2 ms
    let rf = STEP;
    let (b1, p1) = (best.1, best.2 as f64 * r);
    let mut fine = (f64::MIN, b1, p1);
    let dbf = rf / n as f64;
    let nbf = (db / dbf).ceil() as i64;
    for ib in -nbf..=nbf {
        let b = b1 + ib as f64 * dbf;
        profile(s, w, lo, n, b, rf, &mut buf);
        let (sg, _) = peak_sigma(&buf);
        // 只在粗找到的相位附近取最大
        let c = (p1 / rf).round() as i64;
        let (mut im, mut mx) = (c, f64::MIN);
        for p in (c - 8)..=(c + 8) {
            let q = p.rem_euclid(buf.len() as i64) as usize;
            if buf[q] > mx { mx = buf[q]; im = p; }
        }
        if sg > fine.0 { fine = (sg, b, im as f64 * rf); }
    }
    let (sigma, b, ph) = fine;
    let ph = ph.rem_euclid(b);
    Some(Fold { a: lo + ph, b, sigma })
}

/// 第 k 行附近 ±m 行一起看，相位在 ±d 秒内微调。返回（偏移秒，对比度）：
/// 对比度 = 最好那个偏移上的平均同步分数 − 同一批行在半行之外的平均分数（纯噪声处 ≈ 0）
pub fn local(s: &Soft, w: f64, t_of: &dyn Fn(i64) -> f64, k: i64, m: i64, d: f64) -> (f64, f64) {
    let nd = (d / STEP).round() as i64;
    let (mut best_o, mut best_v) = (0.0, f64::MIN);
    let mut cnt = 0.0f64;
    for o in -nd..=nd {
        let off = o as f64 * STEP;
        let mut v = 0.0;
        cnt = 0.0;
        for j in (k - m)..=(k + m) { v += s.mean(t_of(j) + off, w); cnt += 1.0; }
        if v > best_v { best_v = v; best_o = off; }
    }
    // 背景：每行同步之后半行处
    let mut bg = 0.0;
    for j in (k - m)..=(k + m) {
        let t = t_of(j);
        let half = (t_of(j + 1) - t) * 0.5;
        bg += s.mean(t + half, w);
    }
    (best_o, (best_v - bg) / cnt.max(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    /// 叠加本身的检查（不是评测解码器）：噪声里埋一串每 428.3 ms 一个、9 ms 宽的 1200 Hz 短音，
    /// 单个短音比噪声弱得逐个认不出来，叠加后要能找出周期和相位
    #[test]
    fn 弱同步叠加找得到() {
        let fs = 12000.0;
        let b = 0.4283;
        let a = 0.137;
        let n = (fs * 60.0) as usize;
        let mut seed: u64 = 7;
        let mut rnd = || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; (seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5 };
        let mut ph = 0.0f64;
        let x: Vec<f32> = (0..n).map(|i| {
            let t = i as f64 / fs;
            let k = ((t - a) / b).floor();
            let in_sync = k >= 0.0 && t - a - k * b < 0.009;
            let f = if in_sync { 1200.0 } else { 1500.0 + 800.0 * (0.5 + 0.5 * (t * 37.0).sin()) };
            ph += 2.0 * PI * f / fs;
            (0.25 * ph.sin() + 1.6 * rnd()) as f32
        }).collect();
        let dm = Demod::new(&x, fs);
        let s = Soft::new(&dm, 0.0, 0.0, 60.0);
        let f = search(&s, 0.009, 0.0, 60.0, 0.4282, 600e-6).unwrap();
        assert!(f.sigma > 6.0, "{f:?}");
        assert!((f.b - b).abs() < 20e-6, "{f:?}");
        let e = ((f.a - a) / b - ((f.a - a) / b).round()) * b;
        assert!(e.abs() < 1.5e-3, "相位差 {e} {f:?}");
    }
}
