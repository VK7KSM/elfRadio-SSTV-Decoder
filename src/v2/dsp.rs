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

pub struct Demod {
    pub fs: f64,
    /// d 的前缀和，长度 n+1
    cum: Vec<Cx>,
    /// |z|² 的前缀和（信号功率）
    pcum: Vec<f64>,
    pub n: usize,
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
    pub fn new(x: &[f32], fs: f64) -> Demod {
        // 通带 F0 ± 1250 Hz（450–2950 Hz）：SSTV 1100–2300 Hz 加上像素调制的边带和 ±300 Hz 失谐
        let taps = ((fs * 0.006) as usize) | 1; // 6 ms，12 kHz 时 73 个
        let h = lowpass(fs, 1250.0, taps);
        let half = taps / 2;
        let n = x.len();
        let w = 2.0 * PI * F0 / fs;
        // 混频
        let mut bi = vec![0f64; n];
        let mut bq = vec![0f64; n];
        let (mut c, mut s) = (1.0f64, 0.0f64);
        let (cw, sw) = (w.cos(), w.sin());
        for i in 0..n {
            bi[i] = x[i] as f64 * c;
            bq[i] = -(x[i] as f64) * s;
            let nc = c * cw - s * sw;
            s = s * cw + c * sw;
            c = nc;
            if i % 4096 == 0 { let r = (c * c + s * s).sqrt(); c /= r; s /= r; }
        }
        // 低通（零相位对齐：输出 i 对应输入 i）
        let mut z = vec![Cx::default(); n];
        for i in 0..n {
            let (mut a, mut b) = (0.0, 0.0);
            let lo = i as isize - half as isize;
            for (k, &hk) in h.iter().enumerate() {
                let j = lo + k as isize;
                if j >= 0 && (j as usize) < n {
                    a += hk * bi[j as usize];
                    b += hk * bq[j as usize];
                }
            }
            z[i] = Cx { re: a, im: b };
        }
        let mut cum = Vec::with_capacity(n + 1);
        let mut pcum = Vec::with_capacity(n + 1);
        cum.push(Cx::default());
        pcum.push(0.0);
        let (mut acc, mut pacc) = (Cx::default(), 0.0);
        for i in 0..n {
            let d = if i == 0 { Cx::default() } else {
                let (a, b) = (z[i], z[i - 1]);
                Cx { re: a.re * b.re + a.im * b.im, im: a.im * b.re - a.re * b.im }
            };
            acc = acc.add(d);
            pacc += z[i].re * z[i].re + z[i].im * z[i].im;
            cum.push(acc);
            pcum.push(pacc);
        }
        Demod { fs, cum, pcum, n }
    }

    pub fn dur(&self) -> f64 { self.n as f64 / self.fs }

    #[inline]
    fn cum_at(&self, pos: f64) -> Cx {
        let p = pos.clamp(0.0, self.n as f64);
        let i = p.floor() as usize;
        if i >= self.n { return self.cum[self.n]; }
        let f = p - i as f64;
        self.cum[i].add(self.cum[i + 1].sub(self.cum[i]).scale(f))
    }

    /// [t1, t2) 秒内的平均频率；超出音频范围或没有信号返回 None
    #[inline]
    pub fn freq(&self, t1: f64, t2: f64) -> Option<f64> {
        if t2 <= 0.0 || t1 >= self.dur() || t2 <= t1 { return None; }
        let s = self.cum_at(t2 * self.fs).sub(self.cum_at(t1 * self.fs));
        if s.re == 0.0 && s.im == 0.0 { return None; }
        Some(F0 + s.im.atan2(s.re) * self.fs / (2.0 * PI))
    }

    /// 和 freq 一样，但同时给出「相干度」：|Σd| / Σ|d| 的近似（用功率归一），
    /// 纯净单音接近 1，噪声接近 0。用来估信噪比。
    pub fn freq_coh(&self, t1: f64, t2: f64) -> Option<(f64, f64)> {
        let f = self.freq(t1, t2)?;
        let a = (t1 * self.fs).clamp(0.0, self.n as f64) as usize;
        let b = (t2 * self.fs).clamp(0.0, self.n as f64) as usize;
        if b <= a + 1 { return Some((f, 0.0)); }
        let s = self.cum[b].sub(self.cum[a]);
        let p = self.pcum[b] - self.pcum[a];
        let coh = if p > 0.0 { (s.re * s.re + s.im * s.im).sqrt() / p } else { 0.0 };
        Some((f, coh.min(1.0)))
    }

    /// 平均功率
    pub fn power(&self, t1: f64, t2: f64) -> f64 {
        let a = (t1 * self.fs).clamp(0.0, self.n as f64) as usize;
        let b = (t2 * self.fs).clamp(0.0, self.n as f64) as usize;
        if b <= a { return 0.0; }
        (self.pcum[b] - self.pcum[a]) / (b - a) as f64
    }

    /// 按固定步长、固定窗口算的平滑频率序列（窗口中心对齐）
    pub fn smoothed(&self, step: f64, win: f64) -> Vec<f64> {
        let n = (self.dur() / step) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 * step;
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
}
