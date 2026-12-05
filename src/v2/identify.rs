//! 模式识别和定时拟合（同一套计算）。
//!
//! 对每个候选模式：
//! 1. 只留脉宽对得上的同步脉冲；
//! 2. 用相邻脉冲间隔估周期（允许 ±0.6% 时钟误差）；
//! 3. 找最多脉冲落在同一把「梳子」上的相位，对梳子上的脉冲做稳健直线拟合 t = a + b·k，
//!    得到精确周期 b 和起点 a（中间丢行、插进噪声脉冲都不影响）；
//! 4. 打分 = 覆盖率（该有的行里有几成找到了同步）× 纯度（脉宽对得上的脉冲里有几成在梳子上）
//!    × 行内结构吻合度（同步段、门廊、分隔音是不是在该在的位置、是该有的频率）。
//!
//! 周期相近的模式（Martin M1 446 ms 和 Scottie S1 428 ms）靠脉宽和行内结构分开；
//! 成倍数的模式（Robot 36 的 150 ms 和 Robot 72 的 300 ms）靠纯度和结构分开。

use super::dsp::Demod;
use super::modes::{SegKind, Spec, SPECS};
use super::sync::Pulse;

#[derive(Clone, Debug)]
pub struct Fit {
    pub spec: &'static Spec,
    /// 第 k 个同步在 a + b·k 秒
    pub a: f64,
    pub b: f64,
    /// 有同步脉冲的 k 范围
    pub k_min: i64,
    pub k_max: i64,
    pub inliers: usize,
    pub coverage: f64,
    pub purity: f64,
    pub structure: f64,
    pub score: f64,
    /// 拟合残差（毫秒，均方根）
    pub rms_ms: f64,
    /// 拟合范围内脉宽对得上的脉冲数
    pub in_span: usize,
}

impl Fit {
    pub fn t(&self, k: i64) -> f64 { self.a + self.b * k as f64 }
    /// 时钟误差（ppm）
    pub fn skew_ppm(&self) -> f64 { (self.b * 1000.0 / self.spec.line_ms - 1.0) * 1e6 }
    /// 行内时间缩放（收发时钟不一致时，行内各段也按同样比例伸缩）
    pub fn scale(&self) -> f64 { self.b * 1000.0 / self.spec.line_ms }

    /// 弱信号也认：分数低（漏了一半同步）但落在梳子上的同步远多于纯噪声碰巧能对上的数量，
    /// 残差小、行内结构也对得上。噪声脉冲随机落进 ±0.6 ms 的概率是 1.2 / 周期(ms)，
    /// 再乘 20 算上搜索周期和相位时多试的那些次数。
    pub fn significant(&self) -> bool {
        let chance = self.in_span as f64 * 1.2 / self.spec.line_ms * 20.0;
        self.inliers >= 12 && self.inliers as f64 >= 3.0 * chance && self.rms_ms < 0.45 && self.structure >= 0.5
    }

    /// 能不能拿来出图
    pub fn acceptable(&self) -> bool { self.score >= 0.3 || self.significant() }
}

fn width_ok(spec: &Spec, w: f64) -> bool {
    (w - spec.sync_ms).abs() <= (0.35 * spec.sync_ms).max(1.8)
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

/// 直线拟合 t = a + b·k
fn lsq(pts: &[(f64, f64)]) -> (f64, f64) {
    let n = pts.len() as f64;
    let (sk, st) = pts.iter().fold((0.0, 0.0), |s, p| (s.0 + p.0, s.1 + p.1));
    let (mk, mt) = (sk / n, st / n);
    let (mut sxx, mut sxy) = (0.0, 0.0);
    for p in pts {
        sxx += (p.0 - mk) * (p.0 - mk);
        sxy += (p.0 - mk) * (p.1 - mt);
    }
    let b = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    (mt - b * mk, b)
}

/// 在 [t0, t1) 内按某个模式拟合
pub fn fit_mode(dm: &Demod, spec: &'static Spec, pulses: &[Pulse], t0: f64, t1: f64, df: f64) -> Option<Fit> {
    let tm = spec.line_ms / 1000.0;
    let cand: Vec<f64> = pulses.iter().filter(|p| p.t >= t0 && p.t < t1 && width_ok(spec, p.width_ms)).map(|p| p.t).collect();
    if cand.len() < 6 { return None; }
    // 周期
    let mut est = Vec::new();
    for i in 0..cand.len() {
        for j in i + 1..(i + 6).min(cand.len()) {
            let d = cand[j] - cand[i];
            let r = (d / tm).round();
            if (1.0..=4.0).contains(&r) && (d / r - tm).abs() < 0.006 * tm {
                est.push(d / r);
            }
        }
    }
    if est.len() < 4 { return None; }
    let period = median(&mut est);
    // 相位：最多脉冲落在同一把梳子上的参考点
    let tol = 1.5e-3;
    let stride = (cand.len() / 300).max(1);
    let mut best_ref = cand[0];
    let mut best_n = 0;
    for &r in cand.iter().step_by(stride) {
        let n = cand.iter().filter(|&&t| {
            let x = (t - r) / period;
            (x - x.round()).abs() * period < tol
        }).count();
        if n > best_n { best_n = n; best_ref = r; }
    }
    if best_n < 6 { return None; }
    // 稳健拟合：先 1.5 ms 内的点，再按拟合结果收紧到 1 ms、0.6 ms
    let mut pts: Vec<(f64, f64)> = cand.iter().filter_map(|&t| {
        let x = (t - best_ref) / period;
        if (x - x.round()).abs() * period < tol { Some((x.round(), t)) } else { None }
    }).collect();
    let (mut a, mut b) = lsq(&pts);
    for &lim in &[1.0e-3, 0.6e-3] {
        let sel: Vec<(f64, f64)> = cand.iter().filter_map(|&t| {
            let k = ((t - a) / b).round();
            if (t - (a + b * k)).abs() < lim { Some((k, t)) } else { None }
        }).collect();
        if sel.len() < 6 { break; }
        pts = sel;
        let r = lsq(&pts);
        a = r.0;
        b = r.1;
    }
    if (b / tm - 1.0).abs() > 0.008 { return None; }
    // 去重：同一个 k 只留离拟合线最近的
    pts.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap().then((x.1 - (a + b * x.0)).abs().partial_cmp(&(y.1 - (a + b * y.0)).abs()).unwrap()));
    pts.dedup_by(|x, y| x.0 == y.0);
    // 只留同步最密的那一段：中间断开超过 8 行就切开，取点最多的一段。
    // 噪声里零星有几个脉冲碰巧落在梳子上，不能让它们把行号范围拉长、稀释覆盖率
    let mut best_run: (usize, usize) = (0, 0);
    let mut start = 0;
    for i in 1..=pts.len() {
        if i == pts.len() || pts[i].0 - pts[i - 1].0 > 8.0 {
            if i - start > best_run.1 - best_run.0 { best_run = (start, i); }
            start = i;
        }
    }
    let pts: Vec<(f64, f64)> = pts[best_run.0..best_run.1].to_vec();
    let inliers = pts.len();
    if inliers < 6 { return None; }
    let (a, b) = lsq(&pts);
    let k_min = pts.first().unwrap().0 as i64;
    let k_max = pts.last().unwrap().0 as i64;
    let rms = (pts.iter().map(|p| (p.1 - (a + b * p.0)).powi(2)).sum::<f64>() / inliers as f64).sqrt() * 1e3;
    let coverage = inliers as f64 / (k_max - k_min + 1) as f64;
    let span_lo = a + b * k_min as f64 - b / 2.0;
    let span_hi = a + b * k_max as f64 + b / 2.0;
    let in_span = cand.iter().filter(|&&t| t >= span_lo && t < span_hi).count().max(1);
    let purity = (inliers as f64 / in_span as f64).min(1.0);
    let mut fit = Fit { spec, a, b, k_min, k_max, inliers, coverage, purity, structure: 0.0, score: 0.0, rms_ms: rms, in_span };
    fit.structure = structure(dm, &fit, df);
    fit.score = fit.coverage * fit.purity * fit.structure;
    Some(fit)
}

/// 行内结构吻合度：已知频率的各段（同步、门廊、分隔音）在多少行上对得上，按时长加权
fn structure(dm: &Demod, fit: &Fit, df: f64) -> f64 {
    let segs = fit.spec.segments();
    let sc = fit.scale();
    let nlines = (fit.k_max - fit.k_min + 1).max(1);
    let stride = (nlines / 80).max(1);
    let (mut wsum, mut ok) = (0.0, 0.0);
    let mut sep36: Option<f64> = None;
    for s in &segs {
        let expect: Option<f64> = match s.kind {
            SegKind::Sync => Some(1200.0),
            SegKind::Tone(f) => Some(f),
            SegKind::Sep36 => None,
            SegKind::Img(_) => continue,
        };
        // 短于 1 ms 的音（Martin 的 0.572 ms 门廊）比解调的时间分辨率还短，测不准，不拿来判断
        if s.len_ms < 1.0 { continue; }
        let m = (s.len_ms * 0.25).min(1.0);
        let w = s.len_ms.min(10.0).max(1.0);
        let (mut n, mut good) = (0, 0);
        let mut k = fit.k_min;
        while k <= fit.k_max {
            let t = fit.t(k);
            let f = dm.freq(t + sc * (s.start_ms + m) / 1e3, t + sc * (s.start_ms + s.len_ms - m) / 1e3);
            if let Some(f) = f {
                n += 1;
                let f = f - df;
                let hit = match expect {
                    Some(e) => (f - e).abs() < 130.0,
                    None => (f - 1500.0).abs() < 150.0 || (f - 2300.0).abs() < 150.0,
                };
                if hit { good += 1; }
            }
            k += stride;
        }
        if n > 0 {
            wsum += w;
            ok += w * good as f64 / n as f64;
            if matches!(s.kind, SegKind::Sep36) { sep36 = Some(good as f64 / n as f64); }
        }
    }
    let mut r = if wsum > 0.0 { ok / wsum } else { 0.0 };
    // Robot 36 独有的特征是奇偶行交替的分隔音（1500 / 2300 Hz）。没有它，多半是周期同为 150 ms 的黑白模式或别的信号
    if let Some(x) = sep36 { if x < 0.35 { r *= 0.4; } }
    r
}

/// 所有模式都试一遍，按分数排序
pub fn rank(dm: &Demod, pulses: &[Pulse], t0: f64, t1: f64, df: f64) -> Vec<Fit> {
    let mut v: Vec<Fit> = SPECS.iter().filter_map(|s| fit_mode(dm, s, pulses, t0, t1, df)).collect();
    v.sort_by(|x, y| y.score.partial_cmp(&x.score).unwrap());
    v
}
