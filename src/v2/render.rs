//! 按拟合好的定时取像素、拼成 RGB 图。
//!
//! 每个像素取它那一小段时间里的平均频率（dsp::Demod::freq），等于按像素时长做匹配滤波。
//! 收发时钟不一致时，行内各段按同样比例伸缩（Fit::scale）。

use super::dsp::Demod;
use super::modes::{Chan, Layout, SegKind, Spec};

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    /// 每一行有没有真实数据（超出音频范围的行是黑的）
    pub row_has_data: Vec<bool>,
}

#[inline]
fn lum(f: Option<f64>, df: f64) -> f64 {
    match f {
        Some(f) => ((f - df - 1500.0) / 800.0 * 255.0).clamp(0.0, 255.0),
        None => 0.0,
    }
}

#[inline]
fn yuv(y: f64, u: f64, v: f64) -> [u8; 3] {
    let r = (100.0 * y + 140.0 * v - 17850.0) / 100.0;
    let g = (100.0 * y - 71.0 * v - 33.0 * u + 13260.0) / 100.0;
    let b = (100.0 * y + 178.0 * u - 22695.0) / 100.0;
    [r.clamp(0.0, 255.0) as u8, g.clamp(0.0, 255.0) as u8, b.clamp(0.0, 255.0) as u8]
}

/// times[j]：第 j 个同步周期的同步起点（秒）；sc：行内时间缩放；
/// [t_lo, t_hi) 之外的数据不用（属于别的图或者没有信号）
pub fn render(dm: &Demod, sp: &Spec, times: &[Option<f64>], sc: f64, df: f64, t_lo: f64, t_hi: f64) -> Image {
    let w = sp.width as usize;
    let h = sp.height as usize;
    let mut rgb = vec![0u8; w * h * 3];
    let mut has = vec![false; h];
    let segs = sp.segments();
    let syncs = sp.syncs() as i64;

    // 取一个通道的一行像素
    let chan = |t: f64, ch: Chan| -> Option<Vec<f64>> {
        let s = segs.iter().find(|s| matches!(s.kind, SegKind::Img(c) if c == ch))?;
        let t_a = t + sc * s.start_ms / 1e3;
        let t_b = t_a + sc * s.len_ms / 1e3;
        if t_a < t_lo.max(0.0) || t_b > t_hi.min(dm.dur()) { return None; }
        let px = (t_b - t_a) / w as f64;
        Some((0..w).map(|x| lum(dm.freq(t_a + px * x as f64, t_a + px * (x + 1) as f64), df)).collect())
    };
    let put = |rgb: &mut Vec<u8>, row: usize, x: usize, c: [u8; 3]| {
        let i = (row * w + x) * 3;
        rgb[i..i + 3].copy_from_slice(&c);
    };

    match sp.layout {
        Layout::Martin | Layout::Scottie | Layout::Wraase | Layout::Pasokon => {
            for j in 0..syncs {
                let Some(t) = times[j as usize] else { continue };
                let (r, g, b) = (chan(t, Chan::R), chan(t, Chan::G), chan(t, Chan::B));
                if r.is_none() && g.is_none() && b.is_none() { continue; }
                let z = vec![0.0; w];
                let (r, g, b) = (r.unwrap_or_else(|| z.clone()), g.unwrap_or_else(|| z.clone()), b.unwrap_or(z));
                for x in 0..w { put(&mut rgb, j as usize, x, [r[x] as u8, g[x] as u8, b[x] as u8]); }
                has[j as usize] = true;
            }
        }
        Layout::Robot72 => {
            for j in 0..syncs {
                let Some(t) = times[j as usize] else { continue };
                let Some(y) = chan(t, Chan::Y) else { continue };
                let v = chan(t, Chan::V).unwrap_or_else(|| vec![128.0; w]);
                let u = chan(t, Chan::U).unwrap_or_else(|| vec![128.0; w]);
                for x in 0..w { put(&mut rgb, j as usize, x, yuv(y[x], u[x], v[x])); }
                has[j as usize] = true;
            }
        }
        Layout::Pd => {
            for j in 0..syncs {
                let Some(t) = times[j as usize] else { continue };
                let (y0, y1) = (chan(t, Chan::Y0), chan(t, Chan::Y1));
                if y0.is_none() && y1.is_none() { continue; }
                let v = chan(t, Chan::V).unwrap_or_else(|| vec![128.0; w]);
                let u = chan(t, Chan::U).unwrap_or_else(|| vec![128.0; w]);
                for (row, y) in [(2 * j as usize, y0), (2 * j as usize + 1, y1)] {
                    let Some(y) = y else { continue };
                    for x in 0..w { put(&mut rgb, row, x, yuv(y[x], u[x], v[x])); }
                    has[row] = true;
                }
            }
        }
        Layout::Robot36 => {
            // 先取每行的 Y、色度和分隔音（判断这一行的色度是 R−Y 还是 B−Y）
            let sep = segs.iter().find(|s| matches!(s.kind, SegKind::Sep36)).copied().unwrap();
            let mut ys: Vec<Option<Vec<f64>>> = Vec::with_capacity(h);
            let mut cs: Vec<Option<Vec<f64>>> = Vec::with_capacity(h);
            let mut is_v: Vec<bool> = Vec::with_capacity(h);
            for j in 0..syncs {
                let Some(t) = times[j as usize] else {
                    ys.push(None); cs.push(None); is_v.push(j % 2 == 0); continue;
                };
                ys.push(chan(t, Chan::Y));
                cs.push(chan(t, Chan::C));
                let f = dm.freq(t + sc * (sep.start_ms + 0.5) / 1e3, t + sc * (sep.start_ms + sep.len_ms - 0.5) / 1e3);
                is_v.push(match f {
                    Some(f) if (f - df) < 1800.0 => true,
                    Some(_) => false,
                    None => j % 2 == 0,
                });
            }
            let n = syncs as usize;
            let near = |j: usize, want_v: bool| -> Option<&Vec<f64>> {
                for d in [0isize, 1, -1, 2, -2] {
                    let k = j as isize + d;
                    if k < 0 || k as usize >= n { continue; }
                    let k = k as usize;
                    if is_v[k] == want_v { if let Some(c) = &cs[k] { return Some(c); } }
                }
                None
            };
            let mid = vec![128.0; w];
            for j in 0..n {
                let Some(y) = &ys[j] else { continue };
                let v = near(j, true).unwrap_or(&mid);
                let u = near(j, false).unwrap_or(&mid);
                for x in 0..w { put(&mut rgb, j, x, yuv(y[x], u[x], v[x])); }
                has[j] = true;
            }
        }
    }
    Image { width: sp.width, height: sp.height, rgb, row_has_data: has }
}
