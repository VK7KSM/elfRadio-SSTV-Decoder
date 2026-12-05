//! 同步脉冲检测：在平滑频率曲线上找「低于门限」的连续段，量出起点、宽度、中心频率。
//!
//! 门限取 1200 和 1500 Hz 的中点（加上频偏）。平滑窗 1.5 ms，比最短的同步（Martin 4.862 ms）短得多，
//! 所以 4.9 / 5.5 / 9 / 20 ms 几种脉宽都量得出来。

use super::dsp::Demod;

#[derive(Clone, Copy, Debug)]
pub struct Pulse {
    /// 下降沿（进入 1200 Hz）的时刻，秒
    pub t: f64,
    /// 宽度，毫秒
    pub width_ms: f64,
    /// 脉冲中段的平均频率
    pub freq: f64,
}

pub const STEP: f64 = 0.25e-3; // 扫描步长 0.25 ms
const WIN: f64 = 1.5e-3;

pub fn detect(dm: &Demod, df: f64) -> Vec<Pulse> {
    detect_range(dm, df, dm.start(), dm.dur())
}

/// 只在 [t0, t1) 里找。流式时每次只看新来的一段（前面多带一点，免得切断脉冲）
pub fn detect_range(dm: &Demod, df: f64, t0: f64, t1: f64) -> Vec<Pulse> {
    let thr = 1350.0 + df;
    let fsm = dm.smoothed_range(STEP, WIN, t0, t1);
    let n = fsm.len();
    let below = |i: usize| fsm[i] > 0.0 && fsm[i] < thr;
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        if !below(i) { i += 1; continue; }
        // 一段连续低于门限（中间不到 0.75 ms 的跳出也算连续）
        let a = i;
        let mut b = i;
        let mut j = i;
        while j < n {
            if below(j) { b = j; j += 1; continue; }
            let mut k = j;
            while k < n && !below(k) && (k - j) as f64 * STEP < 0.75e-3 { k += 1; }
            if k < n && below(k) { j = k; } else { break; }
        }
        i = b + 1;
        // 边沿插值到门限交叉点
        let edge = |p: usize, q: usize| -> f64 {
            let (fp, fq) = (fsm[p], fsm[q]);
            if (fq - fp).abs() < 1e-9 { return q as f64; }
            p as f64 + (thr - fp) / (fq - fp) * (q as f64 - p as f64)
        };
        let ts = t0 + if a > 0 { edge(a - 1, a) } else { a as f64 } * STEP;
        let te = t0 + if b + 1 < n { edge(b, b + 1) } else { b as f64 } * STEP;
        let w = (te - ts) * 1e3;
        if !(2.5..=30.0).contains(&w) { continue; }
        let m = (w * 0.2).min(2.0) * 1e-3;
        let f = dm.freq(ts + m, te - m).unwrap_or(0.0);
        out.push(Pulse { t: ts, width_ms: w, freq: f });
    }
    out
}

/// 用脉冲的中心频率估频偏：取宽度像同步（4–22 ms）的脉冲频率的中位数减 1200
pub fn estimate_offset(p: &[Pulse]) -> Option<f64> {
    let mut v: Vec<f64> = p.iter().filter(|x| (4.0..22.0).contains(&x.width_ms)).map(|x| x.freq).collect();
    if v.len() < 6 { return None; }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Some((v[v.len() / 2] - 1200.0).clamp(-250.0, 250.0))
}
