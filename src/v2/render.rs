//! 按拟合好的定时取像素、拼成 RGB 图。
//!
//! 每个像素取以它为中心的一小段时间里的平均频率（dsp::Demod::freq）。
//! 亮度（以及 RGB 模式的三色）窗口固定一个像素长，最清晰；
//! 色度窗口按这张图的噪声自适应：噪声大时加长到几个像素，压住彩色噪点。噪声从同步脉冲（恒定 1200 Hz）里直接量。
//! 收发时钟不一致时，行内各段按同样比例伸缩（Fit::scale）。

use super::dsp::{Demod, Nc};
use super::modes::{Chan, Layout, Seg, SegKind, Spec};

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    /// 每一行有没有真实数据（超出音频范围的行是黑的）
    pub row_has_data: Vec<bool>,
}

#[inline]
pub(crate) fn lum(f: Option<f64>, df: f64) -> f64 {
    match f {
        Some(f) => ((f - df - 1500.0) / 800.0 * 255.0).clamp(0.0, 255.0),
        None => 0.0,
    }
}

/// YUV → RGB，按 ITU-R BT.601 演播室幅度（Y 16–235、色差以 128 为中心），和 MMSSTV 编码时用的一致。
/// ISS 等发射端大多用 MMSSTV，按全幅公式解会偏暗、偏淡。
#[inline]
pub(crate) fn yuv(y: f64, u: f64, v: f64) -> [u8; 3] {
    let (y, u, v) = (1.164457 * (y - 16.0), u - 128.0, v - 128.0);
    let r = y + 1.596128 * v;
    let g = y - 0.813022 * v - 0.391786 * u;
    let b = y + 2.017364 * u;
    [r.clamp(0.0, 255.0) as u8, g.clamp(0.0, 255.0) as u8, b.clamp(0.0, 255.0) as u8]
}

/// 候选窗口长度（像素数的倍数）
const KS: [f64; 7] = [1.0, 1.25, 1.5, 2.0, 2.5, 3.0, 4.0];
/// 目标：像素噪声（灰度级）不超过这个值就不再加长窗口
const TARGET_GRAY: f64 = 6.0;

/// 用同步脉冲量噪声：在每个同步里按窗口 w 切成几段测频率，看偏离中值有多少（稳健标准差，Hz）
fn sync_noise(dm: &Demod, segs: &[Seg], times: &[Option<f64>], sc: f64, w: f64) -> Option<f64> {
    let sync = segs.iter().find(|s| matches!(s.kind, SegKind::Sync))?;
    let (a0, a1) = ((sync.start_ms + 0.6) * sc / 1e3, (sync.start_ms + sync.len_ms - 0.6) * sc / 1e3);
    if a1 - a0 < 2.0 * w { return None; }
    let mut dev = Vec::new();
    let stride = (times.len() / 120).max(1);
    for t in times.iter().step_by(stride).flatten() {
        let mut f: Vec<f64> = Vec::new();
        let mut x = t + a0;
        while x + w <= t + a1 { if let Some(v) = dm.freq(x, x + w) { f.push(v); } x += w; }
        if f.len() < 2 { continue; }
        let mut g = f.clone();
        g.sort_by(|p, q| p.partial_cmp(q).unwrap());
        let m = g[g.len() / 2];
        dev.extend(f.iter().map(|v| (v - m).abs()));
    }
    if dev.len() < 20 { return None; }
    dev.sort_by(|p, q| p.partial_cmp(q).unwrap());
    Some(dev[dev.len() / 2] * 1.4826)
}

/// 给像素时长 px（秒）挑窗口：最短的、噪声不超过目标的那个
fn pick_window(dm: &Demod, segs: &[Seg], times: &[Option<f64>], sc: f64, px: f64, kmax: f64) -> f64 {
    let target_hz = TARGET_GRAY / 255.0 * 800.0;
    for &k in KS.iter().filter(|&&k| k <= kmax) {
        match sync_noise(dm, segs, times, sc, px * k) {
            Some(s) if s <= target_hz => return px * k,
            Some(_) => continue,
            None => return px * k,
        }
    }
    px * kmax
}

/// 亮度窗口：1 个像素的噪声（灰度级）不超过 LUMA_NOISY 就用 1 个像素（信号强时保住锐度）；
/// 超过了再按噪声加长，最多 2.5 个像素
const LUMA_NOISY: f64 = 20.0;
fn luma_window(dm: &Demod, segs: &[Seg], times: &[Option<f64>], sc: f64, px: f64) -> f64 {
    match sync_noise(dm, segs, times, sc, px) {
        Some(s) if s > LUMA_NOISY / 255.0 * 800.0 => pick_window(dm, segs, times, sc, px, 2.5),
        _ => px,
    }
}

/// times[j]：第 j 个同步周期的同步起点（秒）；sc：行内时间缩放；
/// [t_lo, t_hi) 之外的数据不用（属于别的图或者没有信号）
/// nc：扣掉噪声对测频的拉偏（见 Demod::freq_nc；默认值 = 不扣）
pub fn render(dm: &Demod, sp: &Spec, times: &[Option<f64>], sc: f64, df: f64, nc: Nc, t_lo: f64, t_hi: f64) -> Image {
    let w = sp.width as usize;
    let h = sp.height as usize;
    let mut rgb = vec![0u8; w * h * 3];
    let mut has = vec![false; h];
    let segs = sp.segments();
    let syncs = sp.syncs() as i64;

    // 每个通道的窗口长度
    let mut win: Vec<(Chan, f64)> = Vec::new();
    for s in &segs {
        if let SegKind::Img(c) = s.kind {
            if win.iter().any(|x| x.0 == c) { continue; }
            let px = sc * s.len_ms / 1e3 / w as f64;
            // 亮度（含 RGB 模式的三色）固定 1 个像素，保住细节；只有色度按噪声加长窗口（人眼对颜色细节不敏感，
            // 彩色噪点却很显眼）。2026-12-05 用户比较后觉得亮度也平滑的定稿比逐行预览糊
            let chroma = matches!(c, Chan::U | Chan::V | Chan::C);
            // 亮度在信号强时固定 1 个像素；弱信号（1 个像素的噪声超过 LUMA_NOISY 灰度级）时也按噪声加长，
            // 最多 2.5 个像素：弱信号的定稿原来满是噪点，比边收边画的预览还难看（2026-12-06）
            let w = if chroma { pick_window(dm, &segs, times, sc, px, 4.0) } else { luma_window(dm, &segs, times, sc, px) };
            win.push((c, w));
        }
    }
    if std::env::var("SSTV_V2_DEBUG").is_ok() {
        let s: Vec<String> = win.iter().map(|(c, x)| {
            let px = segs.iter().find(|s| matches!(s.kind, SegKind::Img(cc) if cc == *c)).map(|s| sc * s.len_ms / 1e3 / w as f64).unwrap_or(1.0);
            format!("{:?} ×{:.2}", c, x / px)
        }).collect();
        eprintln!("  像素窗口：{}", s.join("，"));
    }
    // 取一个通道的一行像素
    let chan = |t: f64, ch: Chan| -> Option<Vec<f64>> {
        let s = segs.iter().find(|s| matches!(s.kind, SegKind::Img(c) if c == ch))?;
        let t_a = t + sc * s.start_ms / 1e3;
        let t_b = t_a + sc * s.len_ms / 1e3;
        if t_a < t_lo.max(0.0) || t_b > t_hi.min(dm.dur()) { return None; }
        let px = (t_b - t_a) / w as f64;
        let hw = win.iter().find(|x| x.0 == ch).map_or(px, |x| x.1) / 2.0;
        Some((0..w).map(|x| {
            let c = t_a + px * (x as f64 + 0.5);
            // 窗口不越出本通道，免得把门廊、同步混进边上的像素
            let (a, b) = ((c - hw).max(t_a), (c + hw).min(t_b));
            lum(dm.freq_nc(a, b, nc), df)
        }).collect())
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
                let f = dm.freq_nc(t + sc * (sep.start_ms + 0.5) / 1e3, t + sc * (sep.start_ms + sep.len_ms - 0.5) / 1e3, nc);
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
