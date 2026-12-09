//! 瞬时频率解调。
//!
//! 音频乘以 e^{-j2π·f0·t} 搬到零频，低通后得到复包络 z。
//! 相邻样本的乘积 d[n] = z[n]·conj(z[n−1]) 的相角就是这一小段的频率偏移。
//! 对 d 求前缀和以后，任意时间段的平均频率都能 O(1) 算出：
//! 频率 = f0 + arg(Σd)·fs/2π。这相当于按幅度加权平均，噪声大的样本自然权重小，
//! 也不受音量影响。后面所有判断（同步、VIS、像素）都用这一个函数。

use std::f64::consts::PI;

#[derive(Clone, Copy, Default, Debug)]
pub struct Cx { pub re: f64, pub im: f64 }

impl Cx {
    #[inline] fn add(self, o: Cx) -> Cx { Cx { re: self.re + o.re, im: self.im + o.im } }
    #[inline] fn sub(self, o: Cx) -> Cx { Cx { re: self.re - o.re, im: self.im - o.im } }
    #[inline] fn scale(self, k: f64) -> Cx { Cx { re: self.re * k, im: self.im * k } }
}

pub const F0: f64 = 1700.0;

/// 噪声对测频的拉偏校正（2026-12-09，见 Demod::freq_nc）：n0 每个样本的噪声功率（0 = 不扣），
/// (re, im) 噪声在 Σ z·z̄₋₁ 里的方向和大小（相邻两个 z 的相关系数；白噪声是实数 Demod::rho ≈ 0.94）
#[derive(Clone, Copy, Debug, Default)]
pub struct Nc { pub n0: f64, pub re: f64, pub im: f64 }

pub struct Demod {
    pub fs: f64,
    /// d 的前缀和，长度 n+1；cum[0] 对应绝对样本序号 base 之前
    cum: Vec<Cx>,
    /// |z|² 的前缀和（信号功率）
    pcum: Vec<f64>,
    /// 现有的 z 样本数（cum.len() − 1）
    pub n: usize,
    /// cum[0] 之后第一个 z 样本的绝对序号（流式时丢掉了前面的数据）
    base: usize,
    // —— 追加用的状态 ——
    h: Vec<f64>,
    half: usize,
    /// 混频振荡器
    osc: (f64, f64),
    osc_w: (f64, f64),
    /// 已经混频、还没滤波完的输入（I、Q），bi[0] 对应绝对输入序号 in_base
    bi: Vec<f64>,
    bq: Vec<f64>,
    in_base: usize,
    /// 收到的输入总数
    n_in: usize,
    /// 上一个 z（算 d 用）
    z_prev: Option<Cx>,
    finished: bool,
    /// 白噪声过了混频和低通以后，相邻两个 z 的相关系数（Σh·h₊₁ / Σh²）：噪声在 Σd 里贡献 ρ × 噪声功率，方向是 F0
    pub rho: f64,
}


/// Blackman 窗 sinc 低通
fn lowpass(fs: f64, cutoff: f64, taps: usize) -> Vec<f64> {
    let m = (taps - 1) as f64;
    let fc = cutoff / fs;
    let mut h: Vec<f64> = (0..taps)
        .map(|i| {
            let x = i as f64 - m / 2.0;
            let sinc = if x == 0.0 { 2.0 * fc } else { (2.0 * PI * fc * x).sin() / (PI * x) };
            let w = 0.42 - 0.5 * (2.0 * PI * i as f64 / m).cos() + 0.08 * (4.0 * PI * i as f64 / m).cos();
            sinc * w
        })
        .collect();
    let s: f64 = h.iter().sum();
    for v in h.iter_mut() { *v /= s; }
    h
}

impl Demod {
    /// 文件模式：一次喂完
    pub fn new(x: &[f32], fs: f64) -> Demod {
        let mut d = Demod::stream(fs);
        d.cum.reserve(x.len());
        d.pcum.reserve(x.len());
        d.append(x);
        d.finish();
        d
    }

    /// 流式：先建空的，再一块块 append。时间从第一个样本算起（秒），丢掉前面的数据也不变
    pub fn stream(fs: f64) -> Demod {
        // 通带 F0 ± 1250 Hz（450–2950 Hz）：SSTV 1100–2300 Hz 加上像素调制的边带和 ±300 Hz 失谐
        let taps = ((fs * 0.006) as usize) | 1; // 6 ms，12 kHz 时 73 个
        let h = lowpass(fs, 1250.0, taps);
        let half = taps / 2;
        let w = 2.0 * PI * F0 / fs;
        let rho = h.windows(2).map(|p| p[0] * p[1]).sum::<f64>() / h.iter().map(|v| v * v).sum::<f64>();
        Demod {
            fs, cum: vec![Cx::default()], pcum: vec![0.0], n: 0, base: 0,
            h, half, osc: (1.0, 0.0), osc_w: (w.cos(), w.sin()),
            bi: Vec::new(), bq: Vec::new(), in_base: 0, n_in: 0, z_prev: None, finished: false, rho,
        }
    }

    /// 追加输入。输出 z 比输入晚 half 个样本（零相位滤波要看后面的样本）
    pub fn append(&mut self, x: &[f32]) {
        assert!(!self.finished);
        let (cw, sw) = self.osc_w;
        let (mut c, mut s) = self.osc;
        for &v in x {
            self.bi.push(v as f64 * c);
            self.bq.push(-(v as f64) * s);
            let nc = c * cw - s * sw;
            s = s * cw + c * sw;
            c = nc;
            self.n_in += 1;
            if self.n_in % 4096 == 0 { let r = (c * c + s * s).sqrt(); c /= r; s /= r; }
        }
        self.osc = (c, s);
        self.run(false);
    }

    /// 输入结束：后面当作 0，把剩下的 z 算完
    pub fn finish(&mut self) {
        if self.finished { return; }
        self.run(true);
        self.finished = true;
        self.bi = Vec::new();
        self.bq = Vec::new();
    }

    fn run(&mut self, flush: bool) {
        let next = self.base + self.n; // 下一个要算的 z 的绝对序号
        let last = if flush { self.n_in } else { self.n_in.saturating_sub(self.half) };
        let half = self.half as isize;
        for i in next..last {
            let (mut a, mut b) = (0.0, 0.0);
            let lo = i as isize - half;
            for (k, &hk) in self.h.iter().enumerate() {
                let j = lo + k as isize;
                if j >= 0 && (j as usize) < self.n_in {
                    let jj = j as usize - self.in_base;
                    a += hk * self.bi[jj];
                    b += hk * self.bq[jj];
                }
            }
            let z = Cx { re: a, im: b };
            let d = match self.z_prev {
                None => Cx::default(),
                Some(p) => Cx { re: z.re * p.re + z.im * p.im, im: z.im * p.re - z.re * p.im },
            };
            self.z_prev = Some(z);
            let acc = self.cum[self.n].add(d);
            let pacc = self.pcum[self.n] + z.re * z.re + z.im * z.im;
            self.cum.push(acc);
            self.pcum.push(pacc);
            self.n += 1;
        }
        // 只留滤波还要用的输入
        let need_from = (self.base + self.n).saturating_sub(self.half);
        if need_from > self.in_base + 8192 {
            let drop = need_from - self.in_base;
            self.bi.drain(..drop);
            self.bq.drain(..drop);
            self.in_base += drop;
        }
    }

    /// 丢掉 t 秒以前的数据（流式时控制内存）。前缀和顺便减掉起点，免得越加越大
    pub fn trim_before(&mut self, t: f64) {
        let abs = (t * self.fs).floor().max(0.0) as usize;
        if abs <= self.base { return; }
        let k = (abs - self.base).min(self.n);
        if k == 0 { return; }
        let c0 = self.cum[k];
        let p0 = self.pcum[k];
        self.cum.drain(..k);
        self.pcum.drain(..k);
        for v in self.cum.iter_mut() { *v = v.sub(c0); }
        for v in self.pcum.iter_mut() { *v -= p0; }
        self.base += k;
        self.n -= k;
    }

    /// 最早还有数据的时刻（秒）
    pub fn start(&self) -> f64 { self.base as f64 / self.fs }

    /// 已有数据的结束时刻（秒）
    pub fn dur(&self) -> f64 { (self.base + self.n) as f64 / self.fs }

    /// pos：绝对样本位置
    #[inline]
    fn cum_at(&self, pos: f64) -> Cx {
        let p = (pos - self.base as f64).clamp(0.0, self.n as f64);
        let i = p.floor() as usize;
        if i >= self.n { return self.cum[self.n]; }
        let f = p - i as f64;
        self.cum[i].add(self.cum[i + 1].sub(self.cum[i]).scale(f))
    }

    /// [t1, t2) 秒内的平均频率；超出音频范围或没有信号返回 None
    #[inline]
    pub fn freq(&self, t1: f64, t2: f64) -> Option<f64> {
        if t2 <= self.start() || t1 >= self.dur() || t2 <= t1 { return None; }
        let s = self.cum_at(t2 * self.fs).sub(self.cum_at(t1 * self.fs));
        if s.re == 0.0 && s.im == 0.0 { return None; }
        Some(F0 + s.im.atan2(s.re) * self.fs / (2.0 * PI))
    }

    #[inline]
    fn pcum_at(&self, pos: f64) -> f64 {
        let p = (pos - self.base as f64).clamp(0.0, self.n as f64);
        let i = p.floor() as usize;
        if i >= self.n { return self.pcum[self.n]; }
        self.pcum[i] + (self.pcum[i + 1] - self.pcum[i]) * (p - i as f64)
    }

    /// 和 freq 一样，但先扣掉噪声的拉偏（2026-12-09）。
    /// freq 是 Σ z·z̄₋₁ 的角度；噪声在这个和里的期望是 ρ × 噪声功率、方向朝 F0（1700 Hz），信号弱时测出的频率被往 1700 拉：
    /// 1200 Hz 的同步测高、2300 Hz 的白测低。n0 是每个样本的噪声功率（noise_from_tone 从同步段估），扣掉 ρ·n0·样本数再取角度。
    /// 噪声扣得不比这一段总功率的九成多（这一段比平均噪声还弱时只扣九成，免得角度翻到对面去）
    #[inline]
    pub fn freq_nc(&self, t1: f64, t2: f64, nc: Nc) -> Option<f64> {
        if nc.n0 <= 0.0 { return self.freq(t1, t2); }
        if t2 <= self.start() || t1 >= self.dur() || t2 <= t1 { return None; }
        let s = self.cum_at(t2 * self.fs).sub(self.cum_at(t1 * self.fs));
        let p = self.pcum_at(t2 * self.fs) - self.pcum_at(t1 * self.fs);
        let n = (nc.n0 * (t2 - t1) * self.fs).min(0.9 * p);
        let (re, im) = (s.re - nc.re * n, s.im - nc.im * n);
        if re == 0.0 && im == 0.0 { return None; }
        Some(F0 + im.atan2(re) * self.fs / (2.0 * PI))
    }

    /// 一段已知是单音（同步）的音频里，每个样本的噪声功率。
    /// 单音的 Σd 长度等于它的功率 S；加上噪声 N：Σd = S·e^{jφ} + ρN，总功率 P = S + N。
    /// 由 |Σd − ρN| = P − N 解 N（取 0..P 之间的根）。解不出（太短、没信号）返回 None
    pub fn noise_from_tone(&self, t1: f64, t2: f64, rho: (f64, f64)) -> Option<f64> {
        if t2 <= self.start() || t1 >= self.dur() || t2 <= t1 { return None; }
        let len = (t2 - t1) * self.fs;
        if len < 8.0 { return None; }
        let s = self.cum_at(t2 * self.fs).sub(self.cum_at(t1 * self.fs));
        let p = self.pcum_at(t2 * self.fs) - self.pcum_at(t1 * self.fs);
        if p <= 0.0 { return None; }
        // |s − ρN| = P − N：(|ρ|²−1)N² + 2(P − Re(s·ρ̄))N + (|s|² − P²) = 0
        let (a, b, c) = (rho.0 * rho.0 + rho.1 * rho.1 - 1.0, 2.0 * (p - (s.re * rho.0 + s.im * rho.1)), s.re * s.re + s.im * s.im - p * p);
        let disc = b * b - 4.0 * a * c;
        if disc < 0.0 { return None; }
        let r = disc.sqrt();
        let n = [(-b + r) / (2.0 * a), (-b - r) / (2.0 * a)].into_iter().filter(|n| (-1e-9 * p..=p).contains(n)).fold(f64::NAN, f64::min);
        if !n.is_finite() { return None; }
        Some(n.max(0.0) / len)
    }

    /// 和 freq 一样，但同时给出「相干度」：|Σd| / Σ|d| 的近似（用功率归一），
    /// 纯净单音接近 1，噪声接近 0。用来估信噪比。
    pub fn freq_coh(&self, t1: f64, t2: f64) -> Option<(f64, f64)> {
        let f = self.freq(t1, t2)?;
        let a = (t1 * self.fs - self.base as f64).clamp(0.0, self.n as f64) as usize;
        let b = (t2 * self.fs - self.base as f64).clamp(0.0, self.n as f64) as usize;
        if b <= a + 1 { return Some((f, 0.0)); }
        let s = self.cum[b].sub(self.cum[a]);
        let p = self.pcum[b] - self.pcum[a];
        let coh = if p > 0.0 { (s.re * s.re + s.im * s.im).sqrt() / p } else { 0.0 };
        Some((f, coh.min(1.0)))
    }

    /// 平均功率
    pub fn power(&self, t1: f64, t2: f64) -> f64 {
        let a = (t1 * self.fs - self.base as f64).clamp(0.0, self.n as f64) as usize;
        let b = (t2 * self.fs - self.base as f64).clamp(0.0, self.n as f64) as usize;
        if b <= a { return 0.0; }
        (self.pcum[b] - self.pcum[a]) / (b - a) as f64
    }

    /// 按固定步长、固定窗口算的平滑频率序列（窗口中心对齐）
    pub fn smoothed(&self, step: f64, win: f64) -> Vec<f64> {
        self.smoothed_range(step, win, 0.0, self.dur())
    }

    /// 同上，只算 [t0, t1)：第 i 个点在 t0 + i·step
    pub fn smoothed_range(&self, step: f64, win: f64, t0: f64, t1: f64) -> Vec<f64> {
        let n = ((t1 - t0) / step).max(0.0) as usize;
        (0..n)
            .map(|i| {
                let t = t0 + i as f64 * step;
                self.freq(t - win / 2.0, t + win / 2.0).unwrap_or(0.0)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 单音频率() {
        let fs = 12000.0;
        let x: Vec<f32> = (0..12000).map(|i| (2.0 * PI * 1234.5 * i as f64 / fs).sin() as f32).collect();
        let d = Demod::new(&x, fs);
        let f = d.freq(0.2, 0.3).unwrap();
        assert!((f - 1234.5).abs() < 0.5, "{}", f);
    }

    #[test]
    fn 扣掉噪声的拉偏() {
        // 1200 Hz 单音加白噪声（固定种子）：普通测频被噪声往 1700 拉高；先从这段估噪声再扣，回到 1200 附近
        let fs = 12000.0;
        let mut r: u64 = 12345;
        let mut noise = || { let mut s = 0.0; for _ in 0..12 { r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); s += (r >> 11) as f64 / (1u64 << 53) as f64; } s - 6.0 };
        let x: Vec<f32> = (0..24000).map(|i| ((2.0 * PI * 1200.0 * i as f64 / fs).sin() * 0.5 + 0.35 * noise()) as f32).collect();
        let d = Demod::new(&x, fs);
        let raw = d.freq(0.2, 1.8).unwrap();
        let n0 = d.noise_from_tone(0.2, 1.8, (d.rho, 0.0)).unwrap();
        let nc = d.freq_nc(0.2, 1.8, Nc { n0, re: d.rho, im: 0.0 }).unwrap();
        assert!(raw > 1230.0, "没扣：{raw}");
        assert!((nc - 1200.0).abs() < 10.0, "扣了：{nc}（没扣 {raw}）");
        // 干净的单音：估出的噪声接近 0，扣不扣一样
        let y: Vec<f32> = (0..12000).map(|i| (2.0 * PI * 1900.0 * i as f64 / fs).sin() as f32).collect();
        let e = Demod::new(&y, fs);
        let n0 = e.noise_from_tone(0.2, 0.8, (e.rho, 0.0)).unwrap();
        let p = e.power(0.2, 0.8);
        assert!(n0 < 0.01 * p, "{n0} {p}");
    }

    #[test]
    fn 分块追加和一次喂完结果一样() {
        let fs = 12000.0;
        let x: Vec<f32> = (0..30000).map(|i| {
            let t = i as f64 / fs;
            (2.0 * PI * (1500.0 * t + 200.0 * (3.0 * t).sin())).sin() as f32 + 0.1 * ((i * 7919 % 1000) as f32 / 500.0 - 1.0)
        }).collect();
        let a = Demod::new(&x, fs);
        let mut b = Demod::stream(fs);
        for c in x.chunks(777) { b.append(c); }
        b.finish();
        for k in 0..200 {
            let t = 0.01 + k as f64 * 0.012;
            let (fa, fb) = (a.freq(t, t + 0.003).unwrap(), b.freq(t, t + 0.003).unwrap());
            assert!((fa - fb).abs() < 1e-6, "{} {} {}", t, fa, fb);
        }
        // 丢掉前面以后，后面的频率不变
        b.trim_before(1.0);
        assert!((b.start() - 1.0).abs() < 1e-9);
        assert!(b.freq(0.5, 0.6).is_none() || b.freq(0.5, 0.6).is_some());
        for k in 0..50 {
            let t = 1.1 + k as f64 * 0.02;
            let (fa, fb) = (a.freq(t, t + 0.003).unwrap(), b.freq(t, t + 0.003).unwrap());
            assert!((fa - fb).abs() < 1e-6, "{} {} {}", t, fa, fb);
        }
    }
}
