//! v2 解码核心。设计见 docs/v2-设计.md。
//!
//! 流程：瞬时频率（dsp）→ 同步脉冲（sync）→ VIS（vis）→ 逐个模式拟合打分（identify）
//! → 定行号 → 取像素出图（render）。一段音频里可以有多张图，前后不同模式也行。

pub mod dsp;
pub mod identify;
pub mod modes;
pub mod render;
pub mod soft;
pub mod stream;
pub mod sync;
pub mod vis;

use dsp::{Demod, Nc};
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
    let bands = Bands::new(x, fs);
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
                decode_segment(&dm, &bands, &pulses, s0, s1, df, Some(v), &mut out, 0);
            }
            None => {
                // 没有 VIS：频偏可能被噪声带偏，同时按估出的频偏和 0 Hz 各解一遍，取总分高的
                let mut a = Vec::new();
                decode_segment(&dm, &bands, &pulses_global, s0, s1, df_global, None, &mut a, 0);
                if df_global.abs() > 40.0 {
                    let p0 = sync::detect(&dm, 0.0);
                    let mut b = Vec::new();
                    decode_segment(&dm, &bands, &p0, s0, s1, 0.0, None, &mut b, 0);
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

fn decode_segment(dm: &Demod, bands: &Bands, pulses: &[sync::Pulse], s0: f64, s1: f64, df: f64,
                  v: Option<vis::Vis>, out: &mut Vec<Decoded>, depth: u32) {
    if depth > 4 || s1 - s0 < 1.0 { return; }
    let ranked = identify::rank(dm, pulses, s0, s1, df);
    // 软同步（见 soft.rs）：弱信号时补上逐个脉冲判决漏掉的同步，用于找图和逐行定时
    let soft = soft::Soft::new(dm, df, s0, s1);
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
            // 逐个脉冲拟合不出可用的结果：用前几个候选模式做种子，全图叠加软同步再找一次。
            // 只在最外层的整段上做：递归进来的是解出一张图后剩下的边角，多半是同一张图没对上的部分，
            // 单独成图会把一张图切成两张（iss_pd120_satnogs_585886）
            _ if depth == 0 => match soft_fit(bands, &soft, &ranked, s0, s1) {
                Some(f) => (f, false),
                None => return,
            },
            _ => return,
        },
    };
    // 逐个脉冲拟合出的周期和相位只靠认出来的那些脉冲，弱信号时不准，一百多行累积下来会错开；
    // 在拟合附近（前后各一张图的范围）叠加软同步重找一次，显著而且和原拟合一致就用叠加的结果
    let fit = refine_soft(&soft, fit, s0, s1);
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
    // 每一行先按离它最近的那一段定时（录音中间有时间跳变时各段相位不同），
    // 再用前后 8 行的软同步一起微调 ±2 ms（吸收缓慢漂移），最后看这一行有没有图像音调决定画不画。
    // 原来是「离所有段超过 1.5 行就不画」：弱信号时大部分同步认不出来，有图的行也被跳过，定稿满是黑条（2026-12-06）
    let last_end = pieces.iter().map(|p| end_of(p)).fold(f64::MIN, f64::max);
    let base_t: Vec<f64> = (0..syncs).map(|j| {
        let t = fit.t(k0 + j);
        if !has_fit { return t; }
        let dist = |p: &Fit| {
            let (a, e) = (start_of(p) - b * 0.5, end_of(p) + b * 0.5);
            if t < a { a - t } else if t > e { t - e } else { 0.0 }
        };
        let p = pieces.iter().min_by(|x, y| dist(x).partial_cmp(&dist(y)).unwrap()).unwrap();
        p.a + p.b * ((t - p.a) / p.b).round()
    }).collect();
    let tof = |i: i64| -> f64 {
        if i < 0 { base_t[0] + i as f64 * b } else if i >= syncs { base_t[(syncs - 1) as usize] + (i - syncs + 1) as f64 * b } else { base_t[i as usize] }
    };
    let sw = sp.sync_ms / 1e3;
    let raw: Vec<Option<f64>> = (0..syncs).map(|j| {
        if std::env::var("SSTV_V2_NOLOCAL").is_ok() { return None; }
        let (o, c) = soft::local(&soft, sw, &tof, j, 8, 2e-3);
        if c >= LOCAL_MIN { Some(o) } else { None }
    }).collect();
    let offs = smooth_offsets(&raw);
    let dbg_rows = std::env::var("SSTV_V2_ROWS").is_ok();
    let tj: Vec<f64> = (0..syncs).map(|j| tof(j) + offs[j as usize]).collect();
    let mut ok: Vec<bool> = tj.iter().enumerate().map(|(j, &t)| {
        let snr = bands.snr_db(t, t + b);
        if dbg_rows { eprintln!("  行 {:3} t {:.5} 偏移 {:+.2}ms 图像带 {:+.1}dB{}", j, t, offs[j] * 1e3, snr, if raw[j].is_some() { "" } else { "（未微调）" }); }
        snr >= ROW_SNR_MIN
    }).collect();
    // 夹在有图的行中间、不到 SHORT_FADE 行的短暂衰落照画（噪点多一点，但图是连续的）；
    // 只有连续 SHORT_FADE 行以上都没信号（断档、信号消失）才留黑
    let mut j = 0;
    while j < ok.len() {
        if ok[j] { j += 1; continue; }
        let s = j;
        while j < ok.len() && !ok[j] { j += 1; }
        if s > 0 && j < ok.len() && j - s < SHORT_FADE { for k in s..j { ok[k] = true; } }
    }
    let times: Vec<Option<f64>> = tj.iter().zip(&ok).map(|(&t, &o)| if o { Some(t) } else { None }).collect();
    let (t_lo, t_hi) = match (via_vis, t_img) { (true, Some(t0)) => (t0 - 0.05, s1), _ => (s0, s1) };
    // 出图用的频偏：用这张图每一行里已知频率的段重新测一次（比 VIS 或同步脉冲估的准，色度对频偏很敏感）
    // 噪声对测频的拉偏（2026-12-09：14.230 的弱 PD 290 定稿整张偏绿，按同步测出 +115 Hz 频偏，实际像素要按 −90 Hz 才对）：
    // 从每行的同步段估噪声功率，测频偏和画像素时都先扣掉
    let nc = if has_fit && std::env::var("SSTV_V2_NO_NC").is_err() { noise_level(dm, sp, &times, fit.scale()) } else { Nc::default() };
    let df_img = if has_fit { refine_df(dm, sp, &times, fit.scale(), df, nc) } else { df };
    // 前后剩下的段拿细测出的频偏接着找图；细测跳得太远（> 150 Hz）就还用进来时的（12-09：6905 kHz 那段一张 Robot 36
    // 细测到 +578 Hz，传给后面的段，后面一张 Robot 36 和一张 Robot 72 就找不到了）
    let df_next = if (df_img - df).abs() <= 150.0 { df_img } else { df };
    let img = render::render(dm, sp, &times, fit.scale(), df_img, nc, t_lo, t_hi);
    let rows = img.row_has_data.iter().filter(|&&x| x).count() as u32;
    if rows == 0 { return; }
    if rows < sp.height { partial = true; }
    let t_start = fit.t(k0) - if sp.layout == Layout::Scottie { first_sync_offset(sp) } else { 0.0 };
    let t_end = fit.t(k0 + syncs);
    let score = fit.score;
    out.push(Decoded {
        spec: sp, image: img, via_vis, score, coverage: fit.coverage, structure: fit.structure,
        skew_ppm: fit.skew_ppm(), df: df_img, t_start: t_start.max(0.0), t_end: t_end.min(dm.dur()), rows, partial,
    });
    // 这张图前后还剩下大段音频：可能还有别的图（没有 VIS 的模式切换）。按实际有同步的范围算
    let first_start = pieces.iter().map(|p| start_of(p)).fold(f64::MAX, f64::min);
    let used_lo = match (via_vis, v) { (true, Some(v)) => v.t_leader, _ => first_start - b * 1.05 };
    let used_hi = if has_fit { last_end + b * 1.05 } else { t_end };
    if used_lo - s0 > 3.0 { decode_segment(dm, bands, pulses, s0, used_lo, df_next, None, out, depth + 1); }
    if s1 - used_hi > 3.0 { decode_segment(dm, bands, pulses, used_hi, s1, df_next, None, out, depth + 1); }
}

/// 局部微调的对比度门槛：最好偏移上的平均同步分数比半行外高这么多才采用
const LOCAL_MIN: f64 = 0.08;
/// 一行的图像带比参考带高这么多 dB 才算有图（见 Bands）
const ROW_SNR_MIN: f64 = 3.0;
/// 有图的行中间，连续不到这么多行没信号算短暂衰落，照画（画出来是噪点，但看得出图是连续的，可能还认得出一点内容）；
/// 更长的才是断档、信号消失，留黑。2026-12-06 用户定 12 行（原来 4 行：13:54 那张 4 秒的衰落被留成了黑条）
const SHORT_FADE: usize = 12;
/// 软同步叠加：峰至少高出背景这么多个标准差才算找到图
const SOFT_MIN: f64 = 6.5;

/// 局部偏移：采用了的做 9 点中值平滑，没采用的取最近一个采用了的（一个都没有就是 0）
fn smooth_offsets(raw: &[Option<f64>]) -> Vec<f64> {
    let n = raw.len();
    let mut out = vec![0.0; n];
    let have: Vec<usize> = (0..n).filter(|&i| raw[i].is_some()).collect();
    if have.is_empty() { return out; }
    for i in 0..n {
        let mut v: Vec<f64> = (i.saturating_sub(4)..(i + 5).min(n)).filter_map(|j| raw[j]).collect();
        if v.is_empty() {
            let j = *have.iter().min_by_key(|&&j| (j as i64 - i as i64).abs()).unwrap();
            out[i] = raw[j].unwrap();
            continue;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        out[i] = v[v.len() / 2];
    }
    out
}

/// 三个带通滤波器的功率前缀和：图像带 1500–2300 Hz，两边的参考带 500–1050、2500–2950 Hz。
/// 「这一行有没有图」看图像带的功率密度比两个参考带里大的那个高多少 dB：
/// 纯噪声 ≈ 0 dB（两段真实录音实测 −0.7…+0.9），有图 +4…+15 dB。
/// （2 ms 小段的相干度、频率落在哪里都分不开：窄带噪声在 2 ms 里也像一个音）
pub(crate) struct Bands { fs: f64, img: Vec<f64>, lo: Vec<f64>, hi: Vec<f64> }

/// RBJ 带通（0 dB 峰值）两级级联，输出功率的前缀和
fn band_cum(x: &[f32], fs: f64, f0: f64, bw: f64) -> Vec<f64> {
    let w0 = 2.0 * std::f64::consts::PI * f0 / fs;
    let q = f0 / bw;
    let alpha = w0.sin() / (2.0 * q);
    let a0 = 1.0 + alpha;
    let (b0, b2) = (alpha / a0, -alpha / a0);
    let (a1, a2) = (-2.0 * w0.cos() / a0, (1.0 - alpha) / a0);
    let mut st = [[0.0f64; 4]; 2]; // 每级：x1 x2 y1 y2
    let mut cum = Vec::with_capacity(x.len() + 1);
    cum.push(0.0);
    let mut acc = 0.0;
    for &v in x {
        let mut u = v as f64;
        for s in st.iter_mut() {
            let y = b0 * u + b2 * s[1] - a1 * s[2] - a2 * s[3];
            s[1] = s[0]; s[0] = u; s[3] = s[2]; s[2] = y;
            u = y;
        }
        acc += u * u;
        cum.push(acc);
    }
    cum
}

impl Bands {
    pub(crate) fn new(x: &[f32], fs: f64) -> Bands {
        Bands { fs, img: band_cum(x, fs, 1900.0, 800.0), lo: band_cum(x, fs, 775.0, 550.0), hi: band_cum(x, fs, 2725.0, 450.0) }
    }
    fn pw(c: &[f64], a: usize, b: usize) -> f64 { if b > a { (c[b] - c[a]) / (b - a) as f64 } else { 0.0 } }
    /// [t1, t2) 里图像带比参考带高多少 dB（按带宽归一成功率密度）
    pub(crate) fn snr_db(&self, t1: f64, t2: f64) -> f64 {
        let n = self.img.len() - 1;
        let a = ((t1 * self.fs).max(0.0) as usize).min(n);
        let b = ((t2 * self.fs).max(0.0) as usize).min(n);
        if b <= a + 10 { return f64::MIN; }
        let pi = Self::pw(&self.img, a, b) / 800.0;
        let r = (Self::pw(&self.lo, a, b) / 550.0).max(Self::pw(&self.hi, a, b) / 450.0);
        if pi <= 0.0 || r <= 0.0 { return f64::MIN; }
        10.0 * (pi / r).log10()
    }
}

/// 用软同步叠加校正拟合的周期和相位（行号 k 保持不变）。叠加不显著、或者和原拟合对不上（周期差 > 300 ppm、
/// 相位差 > 3 ms）就不改
fn refine_soft(soft: &soft::Soft, fit: Fit, s0: f64, s1: f64) -> Fit {
    if fit.inliers == 0 { return fit; }
    let sp = fit.spec;
    let span = sp.syncs() as f64 * fit.b;
    let lo = s0.max(fit.t(fit.k_min) - span);
    let hi = s1.min(fit.t(fit.k_max) + span);
    let Some(r) = soft::search(soft, sp.sync_ms / 1e3, lo, hi, fit.b, 300e-6) else { return fit };
    let dbg = std::env::var("SSTV_V2_DEBUG").is_ok();
    let k_mid = (fit.k_min + fit.k_max) / 2;
    let t_mid = fit.t(k_mid);
    let j = ((t_mid - r.a) / r.b).round();
    let dph = r.a + j * r.b - t_mid;
    if dbg { eprintln!("  软同步校正 {}：峰 {:.1}σ 周期 {:.4} → {:.4}ms，中点相位差 {:+.2}ms", sp.name, r.sigma, fit.b * 1e3, r.b * 1e3, dph * 1e3); }
    if r.sigma < SOFT_MIN || (r.b / fit.b - 1.0).abs() > 300e-6 || dph.abs() > 3e-3 { return fit; }
    // 新的 a：使第 k_mid 行落在叠加找到的那条同步上
    let a = r.a + j * r.b - k_mid as f64 * r.b;
    Fit { a, b: r.b, ..fit }
}

/// [s0, s1) 里有没有连续 min_s 秒以上、每秒图像带都比参考带高 ROW_SNR_MIN 的一段
fn tone_run(bands: &Bands, s0: f64, s1: f64, min_s: f64) -> bool {
    let (mut run, mut t) = (0.0, s0);
    while t + 1.0 <= s1 {
        if bands.snr_db(t, t + 1.0) >= ROW_SNR_MIN { run += 1.0; if run >= min_s { return true; } } else { run = 0.0; }
        t += 1.0;
    }
    false
}

/// 逐个脉冲拟合不出来时：用排名前几的模式做种子，在整段里叠加软同步找周期和相位；
/// 峰够显著，再按「这一行有没有图像音调」定出有图的行的范围
fn soft_fit(bands: &Bands, soft: &soft::Soft, ranked: &[Fit], s0: f64, s1: f64) -> Option<Fit> {
    let dbg = std::env::var("SSTV_V2_DEBUG").is_ok();
    let mut seen: Vec<Mode> = Vec::new();
    let mut best: Option<(soft::Fold, &'static Spec, f64)> = None;
    // 种子：逐个脉冲排名前 3 的模式（带它们估出的周期）。离线分析（环境变量 SSTV_V2_SOFT_ALL）再加上常见模式的标称周期：
    // 信号弱到逐个脉冲连候选都排不出来时也能试（每段多花几秒，实时接收不开）
    let mut seeds: Vec<(&'static Spec, f64)> = Vec::new();
    for f in ranked.iter().take(6) {
        if seeds.iter().any(|(s, _)| s.mode == f.spec.mode) { continue; }
        if seeds.len() >= 3 { break; }
        seeds.push((f.spec, f.b));
    }
    // 只在有像 SSTV 的信号时才加：连续 20 秒以上图像带都比参考带高 3 dB（纯噪声的段跳过，省得十几个模式白叠加）
    if std::env::var("SSTV_V2_SOFT_ALL").is_ok() && tone_run(bands, s0, s1, 20.0) {
        for name in ["Scottie S1", "Scottie S2", "Scottie DX", "Martin M1", "Martin M2", "PD 120", "PD 180", "PD 90", "Robot 36", "Robot 72"] {
            if let Some(sp) = modes::SPECS.iter().find(|s| s.name == name) {
                if !seeds.iter().any(|(s, _)| s.mode == sp.mode) { seeds.push((sp, sp.line_ms / 1e3)); }
            }
        }
    }
    for (spec, b0) in seeds {
        let f = Fit { spec, a: 0.0, b: b0, k_min: 0, k_max: 0, inliers: 0, coverage: 0.0, purity: 0.0, structure: 0.0, score: 0.0, rms_ms: 0.0, in_span: 0 };
        if seen.contains(&f.spec.mode) { continue; }
        seen.push(f.spec.mode);
        // 叠加搜索的计算量和段长的平方成正比：段比两张图还长时，改成按 1.5 张图长的窗口、每次挪半张图滑着找
        //（一小时的录音整段叠加要好几分钟，2026-12-06）
        let img = f.spec.syncs() as f64 * f.b;
        let wins: Vec<(f64, f64)> = if s1 - s0 <= 2.0 * img { vec![(s0, s1)] } else {
            let mut v = Vec::new();
            let mut lo = s0;
            while lo < s1 - img * 0.5 { v.push((lo, (lo + 1.5 * img).min(s1))); lo += 0.5 * img; }
            v
        };
        for (lo, hi) in wins {
            if let Some(r) = soft::search(soft, f.spec.sync_ms / 1e3, lo, hi, f.b, 600e-6) {
                if best.as_ref().map_or(true, |(x, _, _)| r.sigma > x.sigma) { best = Some((r, f.spec, hi)); }
            }
        }
        if dbg { if let Some((r, sp, _)) = &best { eprintln!("  软同步 {}：峰 {:.1}σ 周期 {:.4}ms", sp.name, r.sigma, r.b * 1e3); } }
    }
    let (r, sp, hi) = best?;
    if r.sigma < SOFT_MIN { return None; }
    // 有图的行只在找到它的那个窗口里数（离窗口远了，周期的小误差会累积）
    let n = ((hi - r.a) / r.b).floor() as i64;
    let tone: Vec<bool> = (0..n).map(|k| { let t = r.a + k as f64 * r.b; bands.snr_db(t, t + r.b) >= ROW_SNR_MIN }).collect();
    // 一张图最多 syncs 行：在这个长度的窗口里找有图的行最多的一段。有图的行太少、或者稀稀拉拉散着（不到六成），
    // 是噪声碰巧凑出来的节奏，不算图（2026-12-06：一段 611 秒的弱 UmKA-1 录音，113 行「有图」散在 1143 行里）
    let len = (sp.syncs() as usize).min(tone.len());
    let mut acc: usize = tone[..len].iter().filter(|&&x| x).count();
    let (mut best_n, mut best_i) = (acc, 0usize);
    for i in 1..=(tone.len() - len) {
        if tone[i - 1] { acc -= 1; }
        if tone[i + len - 1] { acc += 1; }
        if acc > best_n { best_n = acc; best_i = i; }
    }
    let win = &tone[best_i..best_i + len];
    let k_min = (best_i + win.iter().position(|&x| x)?) as i64;
    let k_max = (best_i + win.iter().rposition(|&x| x)?) as i64;
    let cnt = best_n;
    let span = (k_max - k_min + 1) as f64;
    if cnt < 16 || (cnt as f64) < 0.6 * span {
        if dbg { eprintln!("  软同步 {}：有图 {} 行散在 {} 行里，不算图", sp.name, cnt, span); }
        return None;
    }
    let score = ((r.sigma - 4.0) / 10.0).clamp(0.15, 0.6) * (cnt as f64 / span);
    if dbg { eprintln!("  软同步定下 {}：k {}..{}，有图 {} 行，分 {:.2}", sp.name, k_min, k_max, cnt, score); }
    Some(Fit { spec: sp, a: r.a, b: r.b, k_min, k_max, inliers: cnt, coverage: cnt as f64 / span, purity: 0.0,
               structure: 0.5, score, rms_ms: 0.0, in_span: cnt })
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

/// 这张图每个样本的噪声功率：每行同步段用 Demod::noise_from_tone 估，取中位数。
/// 同步段两头各让开解调低通的半长（3 ms）再加 0.5 ms，免得把旁边的门廊、像素漏进来当成噪声；剩下不到 10 ms 就不估：
/// 只有 PD 系列（20 ms 同步）估得准。Robot、Scottie 的同步 9 ms，剩 2 ms 估出来的噪声靠不住，SatNOGS 的 Robot 36 扣了反而偏紫（12-09 回归）。
/// 噪声当作平的（短波 SSB 实测平；按参考带估形状试过，参考带漏进同步、黑电平的信号，估不准，撤了）。
/// 估得出的行不到 20 行，或者噪声不到一行平均功率的 NC_MIN，当没有噪声（0，不扣）：强信号的图和原来一模一样
fn noise_level(dm: &Demod, sp: &Spec, times: &[Option<f64>], sc: f64) -> Nc {
    let off = Nc::default();
    let Some(s) = sp.segments().into_iter().find(|s| matches!(s.kind, modes::SegKind::Sync)) else { return off };
    let m = 3.5;
    if s.len_ms - 2.0 * m < 10.0 { return off; }
    let rows: Vec<f64> = times.iter().flatten().copied().collect();
    let rho = (dm.rho, 0.0);
    let mut v: Vec<f64> = rows.iter()
        .filter_map(|&t| dm.noise_from_tone(t + sc * (s.start_ms + m) / 1e3, t + sc * (s.start_ms + s.len_ms - m) / 1e3, rho))
        .collect();
    if v.len() < 20 { return off; }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n0 = v[v.len() / 2];
    let p = rows.iter().map(|&t| dm.power(t, t + sc * sp.line_ms / 1e3)).sum::<f64>() / rows.len().max(1) as f64;
    let frac = n0 / p.max(1e-30);
    if std::env::var("SSTV_V2_DEBUG").is_ok() {
        eprintln!("  噪声：每样本 {:.3e}，占一行平均功率 {:.0}%（{} 行同步估的）{}", n0, 100.0 * frac, v.len(),
                  if frac < NC_MIN { "，太小不扣" } else { "" });
    }
    if frac < NC_MIN { off } else { Nc { n0, re: rho.0, im: rho.1 } }
}

/// 噪声占一行平均功率不到这么多就不扣（强信号上扣不扣差不到 1–2 个灰度级，和原来保持一样）
const NC_MIN: f64 = 0.05;

/// 用每一行里已知频率的段（同步 1200 Hz、门廊和分隔音）测频偏，取中位数。
/// 测不到足够的点就沿用原来的值。
/// 频偏细测找锚点的范围：起点 ±这么多 Hz（6905 kHz 那段真失谐 300 多 Hz，范围要够宽）
const REFINE_SPAN: f64 = 400.0;

fn refine_df(dm: &Demod, sp: &Spec, times: &[Option<f64>], sc: f64, df: f64, nc: Nc) -> f64 {
    let segs = sp.segments();
    // (实测 − 应有, 是不是同步)
    let mut v: Vec<(f64, bool)> = Vec::new();
    let rows: Vec<f64> = times.iter().flatten().copied().collect();
    let stride = (rows.len() / 300).max(1);
    for &t in rows.iter().step_by(stride) {
        for s in &segs {
            let (e, is_sync) = match s.kind { modes::SegKind::Sync => (1200.0, true), modes::SegKind::Tone(f) => (f, false), _ => continue };
            if s.len_ms < 1.0 { continue; }
            let m = (s.len_ms * 0.2).min(1.0);
            if let Some(f) = dm.freq_nc(t + sc * (s.start_ms + m) / 1e3, t + sc * (s.start_ms + s.len_ms - m) / 1e3, nc) {
                v.push((f - e, is_sync));
            }
        }
    }
    // 锚点：同步段（最长、最可靠）测出的值在起点 ±400 Hz 里最集中的地方。2026-12-09：14.230 那张弱 PD 290 起点估成 +221 Hz
    // （暗像素的 1500 Hz 被当成同步），原来只在起点 ±200 Hz 里取中位数，细测出 +115 Hz 自我确认；频谱上同步音其实在 1195 Hz。
    // 10 Hz 一格的直方图，左右各两格三角加权平滑。同步段测出的不到 20 个就用起点
    let sync: Vec<f64> = v.iter().filter(|x| x.1 && (x.0 - df).abs() <= REFINE_SPAN).map(|x| x.0).collect();
    let anchor = if sync.len() >= 20 {
        let nb = (2.0 * REFINE_SPAN / 10.0) as usize + 1;
        let mut hist = vec![0.0f64; nb];
        for &d in &sync { hist[((d - df + REFINE_SPAN) / 10.0).round() as usize] += 1.0; }
        let sm: Vec<f64> = (0..nb).map(|i| (-2i64..=2).map(|k| {
            let j = i as i64 + k;
            if j < 0 || j >= nb as i64 { 0.0 } else { hist[j as usize] * (3 - k.abs()) as f64 }
        }).sum()).collect();
        let peak = df + (0..nb).max_by(|&a, &b| sm[a].partial_cmp(&sm[b]).unwrap()).unwrap() as f64 * 10.0 - REFINE_SPAN;
        // 只有峰那里比起点附近明显集中（1.5 倍以上），而且是往 0 Hz 那边挪，才换锚点：
        // 起点附近本来就有一堆同步的，说明起点没错；要修的是暗像素（1500 Hz）把起点往高处带偏，往外跳的不改
        // （12-09 回归：6905 kHz 那张 Robot 36 从 +203 跳到 +567，更暗）
        let near = |c: f64| sync.iter().filter(|d| (*d - c).abs() <= 40.0).count();
        let (np, ns) = (near(peak), near(df));
        if std::env::var("SSTV_V2_DEBUG").is_ok() { eprintln!("  频偏锚点：峰 {peak:.0} Hz 附近 {np} 个同步，起点 {df:.0} Hz 附近 {ns} 个"); }
        if np as f64 >= 1.5 * ns as f64 && peak.abs() < df.abs() { peak } else { df }
    } else { df };
    // 然后和原来一样：所有已知频率的段，锚点 ±200 Hz 里的取中位数
    let mut w: Vec<f64> = v.iter().map(|x| x.0).filter(|d| (d - anchor).abs() < 200.0).collect();
    if w.len() < 20 { return df; }
    w.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let r = w[w.len() / 2];
    if std::env::var("SSTV_V2_DEBUG").is_ok() { eprintln!("  频偏细测：{:.0} → 锚点 {:.0} → {:.0} Hz（{} 个点）", df, anchor, r, w.len()); }
    r
}
