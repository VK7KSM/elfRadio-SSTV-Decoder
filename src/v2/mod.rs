//! v2 解码核心。设计见 docs/v2-设计.md。
//!
//! 流程：瞬时频率（dsp）→ 同步脉冲（sync）→ VIS（vis）→ 逐个模式拟合打分（identify）
//! → 定行号 → 取像素出图（render）。一段音频里可以有多张图，前后不同模式也行。

pub mod dsp;
pub mod identify;
pub mod modes;
pub mod render;
pub mod stream;
pub mod sync;
pub mod vis;

use dsp::Demod;
use identify::Fit;
use modes::{Layout, Spec};

pub use modes::Mode;

/// 一张解出的图
pub struct Decoded {
    pub spec: &'static Spec,
    pub image: render::Image,
    /// 模式是靠 VIS 码认出的
    pub via_vis: bool,
    pub score: f64,
    pub coverage: f64,
    pub structure: f64,
    pub skew_ppm: f64,
    pub df: f64,
    /// 图像开始、结束的时间（秒）
    pub t_start: f64,
    pub t_end: f64,
    /// 有数据的行数
    pub rows: u32,
    /// 不完整（没收到开头或结尾）
    pub partial: bool,
}

/// 内部采样率。elfradio-ft8 的频道音频也是 12 kHz。
pub const FS: u32 = 12000;

/// 选频偏：HF 失谐常见 ±200 Hz。按 50 Hz 一档试门限，看哪一档找到的脉冲里，
/// 「中心频率紧紧聚在 1200+频偏 附近」的最多。真正的同步脉冲频率很集中；
/// 门限抬太高时混进来的暗色画面，频率是散的，不会被选中。
pub(crate) fn choose_df(dm: &Demod) -> (f64, Vec<sync::Pulse>) {
    let tight = |p: &[sync::Pulse], e: f64| p.iter()
        .filter(|x| (4.0..22.0).contains(&x.width_ms) && (x.freq - 1200.0 - e).abs() < 35.0).count();
    let mut best: (f64, Vec<sync::Pulse>, usize) = (0.0, Vec::new(), 0);
    let mut c = -250.0;
    while c <= 250.0 {
        let p = sync::detect(dm, c);
        if let Some(e) = sync::estimate_offset(&p) {
            if (e - c).abs() <= 40.0 {
                let n = tight(&p, e);
                if n > best.2 { best = (e, p, n); }
            }
        }
        c += 50.0;
    }
    if best.2 == 0 { return (0.0, sync::detect(dm, 0.0)); }
    // 用最终的频偏再找一次
    let p = sync::detect(dm, best.0);
    (best.0, p)
}

/// Scottie 的第一个同步在 G、B 之后：VIS 结束后先有一个起始同步（9 ms），再是分隔、G、分隔、B，然后才是第 0 行的同步
pub(crate) fn first_sync_offset(sp: &Spec) -> f64 {
    if sp.layout == Layout::Scottie { (sp.sync_ms + 2.0 * sp.sep_ms + 2.0 * sp.chan_ms()) / 1e3 } else { 0.0 }
}

/// 解一段 12 kHz 的音频（文件模式：一次喂完）
pub fn decode(x: &[f32], fs: f64) -> Vec<Decoded> {
    let prof = std::env::var("SSTV_V2_PROF").is_ok();
    let t = std::time::Instant::now();
    let dm = Demod::new(x, fs);
    let t_dm = t.elapsed().as_secs_f64();
    let dur = dm.dur();
    let viss = vis::detect(&dm);
    let t_vis = t.elapsed().as_secs_f64();
    let (df_global, pulses_global) = choose_df(&dm);
    let t_df = t.elapsed().as_secs_f64();
    if prof { eprintln!("  [批量] {:.0} 秒：解调 {:.3} VIS {:.3} 频偏 {:.3}（同步 {} 个）", dur, t_dm, t_vis - t_dm, t_df - t_vis, pulses_global.len()); }

    // 按 VIS 切段：每个 VIS 的图像开始到下一个 VIS 的引导音
    let mut segs: Vec<(f64, f64, Option<vis::Vis>)> = Vec::new();
    let first_leader = viss.first().map_or(dur, |v| v.t_leader);
    if first_leader > 3.0 { segs.push((0.0, first_leader, None)); }
    for (i, v) in viss.iter().enumerate() {
        let end = viss.get(i + 1).map_or(dur, |n| n.t_leader);
        segs.push((v.t_image, end, Some(*v)));
    }

    let mut out = Vec::new();
    for (s0, s1, v) in segs {
        // 这一段的频偏：有 VIS 用 VIS 的
        match v {
            Some(v) => {
                let (df, pulses) = if (v.df - df_global).abs() > 60.0 { (v.df, sync::detect(&dm, v.df)) }
                                   else { (df_global, pulses_global.clone()) };
                decode_segment(&dm, &pulses, s0, s1, df, Some(v), &mut out, 0);
            }
            None => {
                // 没有 VIS：频偏可能被噪声带偏，同时按估出的频偏和 0 Hz 各解一遍，取总分高的
                let mut a = Vec::new();
                decode_segment(&dm, &pulses_global, s0, s1, df_global, None, &mut a, 0);
                if df_global.abs() > 40.0 {
                    let p0 = sync::detect(&dm, 0.0);
                    let mut b = Vec::new();
                    decode_segment(&dm, &p0, s0, s1, 0.0, None, &mut b, 0);
                    let worth = |v: &Vec<Decoded>| v.iter().map(|d| d.score * d.rows as f64).sum::<f64>();
                    if worth(&b) > worth(&a) { a = b; }
                }
                out.extend(a);
            }
        }
    }
    if prof { eprintln!("  [批量] 分段解码 {:.3}，合计 {:.3}", t.elapsed().as_secs_f64() - t_df, t.elapsed().as_secs_f64()); }
    out.sort_by(|a, b| a.t_start.partial_cmp(&b.t_start).unwrap());
    out
}

fn decode_segment(dm: &Demod, pulses: &[sync::Pulse], s0: f64, s1: f64, df: f64,
                  v: Option<vis::Vis>, out: &mut Vec<Decoded>, depth: u32) {
    if depth > 4 || s1 - s0 < 1.0 { return; }
    let ranked = identify::rank(dm, pulses, s0, s1, df);
    if std::env::var("SSTV_V2_DEBUG").is_ok() {
        let np = pulses.iter().filter(|p| p.t >= s0 && p.t < s1).count();
        eprintln!("段 {:.1}–{:.1}s 脉冲 {} 频偏 {:.0} VIS {:?}", s0, s1, np, df, v.map(|v| v.spec.name));
        let mut hist = [0usize; 8];
        for p in pulses.iter().filter(|p| p.t >= s0 && p.t < s1) {
            let b = match p.width_ms { w if w < 4.0 => 0, w if w < 6.0 => 1, w if w < 8.0 => 2, w if w < 11.0 => 3,
                                       w if w < 15.0 => 4, w if w < 18.0 => 5, w if w < 24.0 => 6, _ => 7 };
            hist[b] += 1;
        }
        eprintln!("  脉宽分布 <4:{} 4-6:{} 6-8:{} 8-11:{} 11-15:{} 15-18:{} 18-24:{} >24:{}",
                  hist[0], hist[1], hist[2], hist[3], hist[4], hist[5], hist[6], hist[7]);
        for f in ranked.iter().take(6) {
            eprintln!("  {:<14} 分 {:.2} 覆盖 {:.2} 纯度 {:.2} 结构 {:.2} 同步 {} k {}..{} 周期 {:.3}ms 残差 {:.2}ms",
                      f.spec.name, f.score, f.coverage, f.purity, f.structure, f.inliers, f.k_min, f.k_max, f.b * 1e3, f.rms_ms);
        }
    }
    let (fit, via_vis): (Fit, bool) = match v {
        Some(v) => {
            let own = ranked.iter().find(|f| f.spec.mode == v.spec.mode && f.score >= 0.12).cloned();
            match own {
                Some(f) => (f, true),
                None => {
                    if let Some(b) = ranked.first().filter(|b| b.score >= 0.45) {
                        (b.clone(), false)
                    } else {
                        // 同步太少（例如 VIS 后马上断了）：按 VIS 和标称周期硬解
                        let sp = v.spec;
                        let a = v.t_image + first_sync_offset(sp);
                        (Fit { spec: sp, a, b: sp.line_ms / 1e3, k_min: 0, k_max: 0, inliers: 0, coverage: 0.0,
                               purity: 0.0, structure: 0.0, score: 0.0, rms_ms: 0.0, in_span: 0 }, true)
                    }
                }
            }
        }
        None => match ranked.first() {
            Some(b) if b.acceptable() => (b.clone(), false),
            _ => return,
        },
    };
    let sp = fit.spec;
    let syncs = sp.syncs() as i64;
    let b = fit.b;
    let has_fit = fit.inliers > 0;
    let t_img = v.map(|v| v.t_image);
    // 同一张图里断档后的同步（换了相位的几段）：在一张图的时长范围内找
    let (lo, hi) = match (via_vis, t_img) {
        (true, Some(t0)) => (t0 - 0.05, s1.min(t0 + first_sync_offset(sp) + (syncs as f64 + 1.0) * b)),
        _ => (s0.max(fit.t(fit.k_max) - syncs as f64 * b), s1.min(fit.t(fit.k_min) + syncs as f64 * b)),
    };
    let pieces = if has_fit { find_pieces(dm, &fit, pulses, lo, hi, df, syncs) } else { vec![fit.clone()] };
    let start_of = |p: &Fit| p.t(p.k_min);
    let end_of = |p: &Fit| p.t(p.k_max);
    let kk = |t: f64| ((t - fit.a) / b).round() as i64;
    let k_first = pieces.iter().map(|p| kk(start_of(p))).min().unwrap();
    let k_last = pieces.iter().map(|p| kk(end_of(p))).max().unwrap();
    // 第 0 行对应的 k
    let mut partial = false;
    let k0 = match (via_vis, t_img) {
        (true, Some(t0)) => ((t0 + first_sync_offset(sp) - fit.a) / b).round() as i64,
        _ => {
            partial = true;
            let n = k_last - k_first + 1;
            // 下一个同步该出现的时刻还在音频范围内、却没有同步：发送已经结束，缺的是开头，按结尾对齐
            let last = pieces.iter().max_by(|x, y| end_of(x).partial_cmp(&end_of(y)).unwrap()).unwrap();
            let ended = last.t(last.k_max + 1) + 0.05 < s1.min(dm.dur());
            // 而且信号要从这一段的开头就在：开头前有一段空白，说明开头是收到了的（只是没有 VIS 或没认出来），
            // 中途停掉是信号丢了，按顶部对齐
            let first = pieces.iter().map(|p| start_of(p)).fold(f64::MAX, f64::min);
            let begins_at_start = first - s0 < 1.5 * b + first_sync_offset(sp);
            if std::env::var("SSTV_V2_DEBUG").is_ok() {
                eprintln!("  对齐：{} 行 / {}，首个同步 {:.2}s（段起点 {:.2}s），信号结束 {}，从段起点就有信号 {}",
                          n, syncs, first, s0, ended, begins_at_start);
            }
            // 信号从段起点就在：开头肯定缺了，按结尾对齐（文件正好在图像结束处截止时，时间上分不出来，按缺开头处理）；
            // 开头前有空白：开头收到了，按顶部对齐
            let _ = ended;
            if n < syncs && begins_at_start { k_last - syncs + 1 } else { k_first }
        }
    };
    // 每一行用离它最近的那一段定时；离所有段都超过 1.5 行的不画（没有信号）。
    // 有 VIS 时，VIS 之后到最后一段之间的行都画（开头几行同步弱也能出图）
    let last_end = pieces.iter().map(|p| end_of(p)).fold(f64::MIN, f64::max);
    let times: Vec<Option<f64>> = (0..syncs).map(|j| {
        let t = fit.t(k0 + j);
        if !has_fit { return Some(t); }
        let dist = |p: &Fit| {
            let (a, e) = (start_of(p) - b * 0.5, end_of(p) + b * 0.5);
            if t < a { a - t } else if t > e { t - e } else { 0.0 }
        };
        let p = pieces.iter().min_by(|x, y| dist(x).partial_cmp(&dist(y)).unwrap()).unwrap();
        let tp = p.a + p.b * ((t - p.a) / p.b).round();
        let vis_ok = via_vis && t <= last_end + 1.5 * b;
        if dist(p) <= 1.5 * b || vis_ok { Some(tp) } else { None }
    }).collect();
    let (t_lo, t_hi) = match (via_vis, t_img) { (true, Some(t0)) => (t0 - 0.05, s1), _ => (s0, s1) };
    // 出图用的频偏：用这张图每一行里已知频率的段重新测一次（比 VIS 或同步脉冲估的准，色度对频偏很敏感）
    let df = if has_fit { refine_df(dm, sp, &times, fit.scale(), df) } else { df };
    let img = render::render(dm, sp, &times, fit.scale(), df, t_lo, t_hi);
    let rows = img.row_has_data.iter().filter(|&&x| x).count() as u32;
    if rows == 0 { return; }
    if rows < sp.height { partial = true; }
    let t_start = fit.t(k0) - if sp.layout == Layout::Scottie { first_sync_offset(sp) } else { 0.0 };
    let t_end = fit.t(k0 + syncs);
    let score = fit.score;
    out.push(Decoded {
        spec: sp, image: img, via_vis, score, coverage: fit.coverage, structure: fit.structure,
        skew_ppm: fit.skew_ppm(), df, t_start: t_start.max(0.0), t_end: t_end.min(dm.dur()), rows, partial,
    });
    // 这张图前后还剩下大段音频：可能还有别的图（没有 VIS 的模式切换）。按实际有同步的范围算
    let first_start = pieces.iter().map(|p| start_of(p)).fold(f64::MAX, f64::min);
    let used_lo = match (via_vis, v) { (true, Some(v)) => v.t_leader, _ => first_start - b * 1.05 };
    let used_hi = if has_fit { last_end + b * 1.05 } else { t_end };
    if used_lo - s0 > 3.0 { decode_segment(dm, pulses, s0, used_lo, df, None, out, depth + 1); }
    if s1 - used_hi > 3.0 { decode_segment(dm, pulses, used_hi, s1, df, None, out, depth + 1); }
}

/// 同一张图里的几段同步。正常只有一段（一条直线 a + b·k）；
/// 录音中间有时间跳变（丢数据、mp3 断帧）时，跳变后的同步对不上原来那把梳子，
/// 就在剩下的同步里再拟合，周期相同、合起来不超过一张图、互相不重叠的算同一张图。
fn find_pieces(dm: &Demod, fit: &Fit, pulses: &[sync::Pulse], lo: f64, hi: f64, df: f64, syncs: i64) -> Vec<Fit> {
    let b = fit.b;
    let dbg = std::env::var("SSTV_V2_DEBUG").is_ok();
    let mut pieces: Vec<Fit> = vec![fit.clone()];
    // 已经用过或者拒掉的段：它们的脉冲不再参加下一轮
    let mut taken: Vec<Fit> = vec![fit.clone()];
    let mut rest: Vec<sync::Pulse> = pulses.iter().filter(|p| p.t >= lo && p.t < hi).copied().collect();
    if dbg {
        let w: Vec<&sync::Pulse> = rest.iter().filter(|p| (p.width_ms - fit.spec.sync_ms).abs() <= (0.35 * fit.spec.sync_ms).max(1.8)).collect();
        let after = w.iter().filter(|p| p.t > fit.t(fit.k_max) + fit.b).count();
        eprintln!("  范围内脉冲 {}，脉宽对得上 {}，其中在主段之后 {}", rest.len(), w.len(), after);
    }
    if dbg { eprintln!("  主段 {:.1}–{:.1}s 同步 {} k {}..{} 覆盖 {:.2}", fit.t(fit.k_min), fit.t(fit.k_max), fit.inliers, fit.k_min, fit.k_max, fit.coverage); }
    for _ in 0..12 {
        // 只排除落在已有段时间范围内的脉冲；范围外和主段同相位的（跳变后又跳回来的）要留着，能拼成新的一段
        rest.retain(|p| taken.iter().all(|f| !(p.t >= f.t(f.k_min) - f.b * 0.5 && p.t <= f.t(f.k_max) + f.b * 0.5)));
        let r = identify::fit_mode(dm, fit.spec, &rest, lo, hi, df);
        if dbg {
            match &r {
                Some(f) => eprintln!("  找分段 {:.1}–{:.1}s：{} 个脉冲 → {:.1}–{:.1}s 同步 {} 分 {:.2} 周期比 {:.5}",
                                     lo, hi, rest.len(), f.t(f.k_min), f.t(f.k_max), f.inliers, f.score, f.b / b),
                None => eprintln!("  找分段 {:.1}–{:.1}s：{} 个脉冲 → 没有", lo, hi, rest.len()),
            }
        }
        let f = match r {
            Some(f) if (f.b / b - 1.0).abs() < 0.002 && f.score >= 0.2 => f,
            Some(f) if (f.b / b - 1.0).abs() < 0.002 => { taken.push(f); continue; }
            _ => break,
        };
        taken.push(f.clone());
        let s = pieces.iter().map(|p| p.t(p.k_min)).fold(f.t(f.k_min), f64::min);
        let e = pieces.iter().map(|p| p.t(p.k_max)).fold(f.t(f.k_max), f64::max);
        if e - s > (syncs as f64 + 1.0) * b {
            if dbg { eprintln!("  分段 {:.1}–{:.1}s 拒：合起来超过一张图", f.t(f.k_min), f.t(f.k_max)); }
            continue;
        }
        // 和最近的一段之间隔得远，而且中间那段能认出别的模式：说明夹着另一张图，不算同一张
        let (mut gap, mut g_lo, mut g_hi) = (f64::MAX, 0.0, 0.0);
        for p in &pieces {
            let (ps, pe) = (p.t(p.k_min), p.t(p.k_max));
            let (fs, fe) = (f.t(f.k_min), f.t(f.k_max));
            let (g, a, z) = if fe < ps { (ps - fe, fe, ps) } else if fs > pe { (fs - pe, pe, fs) } else { (0.0, 0.0, 0.0) };
            if g < gap { gap = g; g_lo = a; g_hi = z; }
        }
        if gap > 3.0 * b {
            let other = identify::rank(dm, pulses, g_lo + b * 0.5, g_hi - b * 0.5, df);
            if let Some(x) = other.first().filter(|x| x.score >= 0.3 && x.spec.mode != fit.spec.mode) {
                if dbg { eprintln!("  分段 {:.1}–{:.1}s 拒：中间夹着 {}（分 {:.2}）", f.t(f.k_min), f.t(f.k_max), x.spec.name, x.score); }
                continue;
            }
        }
        if dbg { eprintln!("  分段 {:.1}–{:.1}s 并入（{} 个同步，分 {:.2}）", f.t(f.k_min), f.t(f.k_max), f.inliers, f.score); }
        pieces.push(f);
    }
    pieces
}

/// 用每一行里已知频率的段（同步 1200 Hz、门廊和分隔音）测频偏，取中位数。
/// 测不到足够的点就沿用原来的值。
fn refine_df(dm: &Demod, sp: &Spec, times: &[Option<f64>], sc: f64, df: f64) -> f64 {
    let segs = sp.segments();
    let mut v = Vec::new();
    let rows: Vec<f64> = times.iter().flatten().copied().collect();
    let stride = (rows.len() / 120).max(1);
    for &t in rows.iter().step_by(stride) {
        for s in &segs {
            let e = match s.kind { modes::SegKind::Sync => 1200.0, modes::SegKind::Tone(f) => f, _ => continue };
            if s.len_ms < 1.0 { continue; }
            let m = (s.len_ms * 0.2).min(1.0);
            if let Some(f) = dm.freq(t + sc * (s.start_ms + m) / 1e3, t + sc * (s.start_ms + s.len_ms - m) / 1e3) {
                let d = f - e;
                if (d - df).abs() < 200.0 { v.push(d); }
            }
        }
    }
    if v.len() < 20 { return df; }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let r = v[v.len() / 2];
    if std::env::var("SSTV_V2_DEBUG").is_ok() { eprintln!("  频偏细测：{:.0} → {:.0} Hz（{} 个点）", df, r, v.len()); }
    r
}
