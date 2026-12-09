//! 流式解码：一块块喂 12 kHz 音频，一边收一边出预览行，一张图收完再用整段解码定稿。
//!
//! 两层：
//! - **实时层**（预览，当进度条用，不讲究质量）：
//!   - 有 VIS 就从第 0 行开始画；没有 VIS 时，最近 12 秒里某个模式的梳子对上 8 个同步就锁定，并补画缓冲里已有的行。
//!   - 每一行在预测位置附近找同步，找到就微调定时（相当于锁相环），找不到就按原周期接着画（信号衰落时和 MMSSTV 一样照样往下走）。
//!   - 行数画满、长时间没有同步、出现新的 VIS 时结束。
//!   - 结束后，在这张图的标称时长内又在同一把梳子上锁上，就接着画同一张图（卫星衰落时不会拆成两张）。
//! - **定稿层**：
//!   - 一张图结束后，把它前后这段原始音频交给后台线程跑整段解码（v2::decode），出最终图，替换预览。
//!   - 后台每 60 秒对最近 5 分钟整段解一次，把实时层没锁上的弱信号找回来（没有预览过程，直接定稿）。
//!
//! 时间一律是「流时间」：从第一个样本算起的秒数。中间断档时，调用方补 0 进来，保持样本数和时间一致。
//! 输入是 [-1, 1] 的浮点音频；原始音频按 16 位存 6 分钟，给定稿和补漏用。

use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;

use super::dsp::Demod;
use super::identify::{self, width_ok};
use super::modes::{Chan, Layout, SegKind, Spec};
use super::render::{lum, yuv};
use super::{first_sync_offset, sync, vis, Decoded, FS};

pub type ImgId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// 行数画满
    Complete,
    /// 长时间没有同步
    Lost,
    /// 新的一张图开始了（新的 VIS）
    NewImage,
    /// 输入结束（flush）
    StreamEnd,
}

pub enum Event {
    /// 开始接收一张图（预览）
    Started { img: ImgId, spec: &'static Spec, via_vis: bool, t: f64 },
    /// 新画好的行：从第 row0 行开始的 nrows 行，RGB 每像素 3 字节
    Rows { img: ImgId, row0: u32, nrows: u32, width: u32, rgb: Vec<u8> },
    /// 结束后在同一把梳子上又锁上了，接着画同一张图
    Resumed { img: ImgId },
    /// 实时层结束（之后还会有 Finished 或 Abandoned）
    Ended { img: ImgId, t: f64, reason: EndReason, rows: u32 },
    /// 定稿。live = false 表示是补漏找到的，之前没有预览。
    /// audio 是这张图的录音（含 VIS），audio_t0 是它第一个样本的流时间
    Finished { img: ImgId, live: bool, decoded: Decoded, audio: Vec<f32>, audio_t0: f64 },
    /// 整段解码没解出这张图（dup_of：其实和那张是同一张图）
    Abandoned { img: ImgId, dup_of: Option<ImgId> },
}

const RAW_KEEP: f64 = 360.0;
const DM_KEEP: f64 = 30.0;
/// 解调结果多出这么多秒才裁一次（见 step 第 6 步）
const TRIM_SLACK: f64 = 5.0;
const LOCK_WIN: f64 = 12.0;
const LOCK_MIN_SYNCS: usize = 8;
const SCAN_EVERY: f64 = 60.0;
const SCAN_WIN: f64 = 300.0;
const LOST_LINES: u32 = 12;
const LOST_SECS: f64 = 10.0;

#[derive(Clone)]
struct Rx {
    img: ImgId,
    spec: &'static Spec,
    /// 第 j 个同步在 a + b·j
    a: f64,
    b: f64,
    j_next: i64,
    matched: VecDeque<(i64, f64)>,
    missed: u32,
    /// 对不上时在更宽的范围里看到的同步：(行, 偏移)。相邻两行偏移一致就认为时间跳了，直接对过去
    jump: Option<(i64, f64)>,
    t0: f64,
    /// 最后一个对上的同步
    t_last_sync: f64,
    rows: u32,
    df: f64,
    /// Robot 36 的色度沿用上一行的
    last_v: Option<Vec<f64>>,
    last_u: Option<Vec<f64>>,
}

impl Rx {
    fn t(&self, j: i64) -> f64 { self.a + self.b * j as f64 }
    fn nominal_end(&self) -> f64 { self.a + self.b * self.spec.syncs() as f64 }
}

struct Job {
    img: ImgId,
    /// 实时层看到的范围（选整段解码结果时按重叠挑）
    live_span: (f64, f64),
    /// 交给整段解码的音频范围
    span: (f64, f64),
    due: f64,
    started: bool,
}

enum JobKind { Final(ImgId, (f64, f64)), Scan(f64) }

struct JobResult { kind: JobKind, t0: f64, out: Vec<Decoded>, secs: f64 }

pub struct StreamDecoder {
    dm: Demod,
    raw: VecDeque<i16>,
    raw_base: usize,
    pulses: Vec<sync::Pulse>,
    scanned: f64,
    vis_scanned: f64,
    seen_vis: Vec<f64>,
    df: f64,
    last_df_check: f64,
    last_lock_try: f64,
    last_scan: f64,
    rx: Option<Rx>,
    /// 刚结束、标称时长还没过完的图，可以接着画
    paused: Option<Rx>,
    next_id: ImgId,
    jobs: Vec<Job>,
    tx: Sender<JobResult>,
    rx_res: Receiver<JobResult>,
    threads: Vec<JoinHandle<()>>,
    /// 已经报过的图的时间范围（去重用）
    claimed: Vec<(ImgId, f64, f64)>,
    /// 每张图开始时的模式和有没有 VIS（去重：下一张有自己的 VIS、模式又不同，就不是同一张）
    modes: std::collections::HashMap<ImgId, (&'static str, bool)>,
    /// 被新图截短过认领的图（cut_before）：它们认领的结尾不再限制后面的图往前取整段解码的范围
    cut: std::collections::HashSet<ImgId>,
    /// 上一张图实时层结束的时刻：锁定只用这之后的同步，免得拿刚画完那张图的同步又锁一次
    last_end: f64,
    /// 实时层最近一次看到「像图」的迹象：锁定时有可用的拟合、VIS、正在画的图。补漏只在最近 5 分钟有迹象时才跑
    /// （2026-12-06：纯噪声每秒约 35 个假同步，原来「5 分钟 20 个同步」的门槛形同虚设，每分钟都把 5 分钟音频整段重解一遍）
    last_hint: f64,
    /// 频偏跟踪：每个候选频偏（−250…+250 Hz，步长 50）各自的同步脉冲，增量检测，只留最近 LOCK_WIN 秒
    df_cand: Vec<(f64, Vec<sync::Pulse>)>,
    df_scanned: f64,
    /// 各部分累计用时（秒）：见 PROF_NAMES
    pub prof: [f64; 8],
}

/// prof 各项的名字
pub const PROF_NAMES: [&str; 8] = ["解调", "同步", "VIS", "频偏", "锁定", "画行", "定稿", "补漏"];

impl Default for StreamDecoder {
    fn default() -> Self { Self::new() }
}

impl StreamDecoder {
    pub fn new() -> StreamDecoder {
        let (tx, rx_res) = channel();
        StreamDecoder {
            dm: Demod::stream(FS as f64),
            raw: VecDeque::new(),
            raw_base: 0,
            pulses: Vec::new(),
            scanned: 0.0,
            vis_scanned: 0.0,
            seen_vis: Vec::new(),
            df: 0.0,
            last_df_check: 0.0,
            last_lock_try: 0.0,
            last_scan: 0.0,
            rx: None,
            paused: None,
            next_id: 1,
            jobs: Vec::new(),
            tx,
            rx_res,
            threads: Vec::new(),
            claimed: Vec::new(),
            modes: std::collections::HashMap::new(),
            cut: std::collections::HashSet::new(),
            last_end: f64::MIN,
            last_hint: f64::MIN,
            df_cand: (0..=10).map(|i| (-250.0 + 50.0 * i as f64, Vec::new())).collect(),
            df_scanned: 0.0,
            prof: [0.0; 8],
        }
    }

    /// 已经收到的音频时长（秒）
    pub fn now(&self) -> f64 { (self.raw_base + self.raw.len()) as f64 / FS as f64 }

    /// 正在接收的图：(编号, 模式, 已画行数)
    pub fn receiving(&self) -> Option<(ImgId, &'static Spec, u32)> {
        self.rx.as_ref().map(|r| (r.img, r.spec, r.rows))
    }

    /// 喂一块 12 kHz 音频
    pub fn push(&mut self, x: &[f32]) -> Vec<Event> {
        for &v in x { self.raw.push_back((v.clamp(-1.0, 1.0) * 32767.0) as i16); }
        let keep = (RAW_KEEP * FS as f64) as usize;
        if self.raw.len() > keep {
            let d = self.raw.len() - keep;
            self.raw.drain(..d);
            self.raw_base += d;
        }
        let t = std::time::Instant::now();
        self.dm.append(x);
        self.prof[0] += t.elapsed().as_secs_f64();
        let mut ev = Vec::new();
        self.step(&mut ev, false);
        self.poll(&mut ev, false);
        ev
    }

    /// 输入结束：结束正在画的图，跑完所有定稿和最后一次补漏，等后台线程做完
    pub fn flush(&mut self) -> Vec<Event> {
        let mut ev = Vec::new();
        self.dm.finish();
        self.step(&mut ev, true);
        let now = self.now();
        if let Some(r) = self.rx.take() { self.end_rx(r, now, EndReason::StreamEnd, &mut ev); }
        self.paused = None;
        for j in self.jobs.iter_mut() { j.due = j.due.min(now); }
        self.run_due_jobs(now);
        self.scan(now, true);
        for h in self.threads.drain(..) { let _ = h.join(); }
        self.poll(&mut ev, true);
        ev
    }

    // ———————————————— 实时层 ————————————————

    fn step(&mut self, ev: &mut Vec<Event>, last: bool) {
        let now = self.dm.dur();
        if now - self.dm.start() < 0.1 { return; }
        // 1. 新来的这段里找同步脉冲（往前多看 75 ms，接上被切断的脉冲）
        let from = (self.scanned - 0.075).max(self.dm.start());
        let lim = if last { now } else { now - 0.003 };
        let lt = self.pulses.last().map_or(f64::MIN, |p| p.t);
        let t = std::time::Instant::now();
        for p in sync::detect_range(&self.dm, self.df, from, now) {
            if p.t > lt + 0.002 && p.t + p.width_ms / 1e3 < lim { self.pulses.push(p); }
        }
        self.prof[1] += t.elapsed().as_secs_f64();
        self.scanned = now;
        // 2. VIS（每 0.2 秒看一次最近 1.5 秒）
        if now - self.vis_scanned >= 0.2 || last {
            let w0 = (self.vis_scanned - 1.5).max(self.dm.start());
            self.vis_scanned = now;
            let t = std::time::Instant::now();
            let found = vis::detect_range(&self.dm, w0, now);
            self.prof[2] += t.elapsed().as_secs_f64();
            for v in found {
                if self.seen_vis.iter().any(|&t| (t - v.t_start_bit).abs() < 0.2) { continue; }
                self.seen_vis.push(v.t_start_bit);
                self.on_vis(v, ev);
            }
            self.seen_vis.retain(|&t| t > now - 10.0);
        }
        // 3. 空闲时跟踪频偏
        if self.rx.is_none() && now - self.last_df_check >= 3.0 {
            self.last_df_check = now;
            let t = std::time::Instant::now();
            if let Some(df) = self.track_df(now) {
                if (df - self.df).abs() > 25.0 { self.set_df(df, now); }
            }
            self.prof[3] += t.elapsed().as_secs_f64();
        }
        // 4. 空闲时试着锁定（没有 VIS 的图）
        if self.rx.is_none() && (now - self.last_lock_try >= 0.5 || last) {
            self.last_lock_try = now;
            let t = std::time::Instant::now();
            self.try_lock(now, ev);
            self.prof[4] += t.elapsed().as_secs_f64();
        }
        // 5. 画行
        if self.rx.is_some() { self.last_hint = now; }
        let t = std::time::Instant::now();
        self.draw(now, ev);
        self.prof[5] += t.elapsed().as_secs_f64();
        // 6. 控制内存
        let keep_from = match &self.rx {
            Some(r) => (r.a - 2.0 * r.b - 1.0).min(now - DM_KEEP),
            None => now - DM_KEEP,
        };
        // 攒够 TRIM_SLACK 秒再裁：裁一次要把留着的 30 秒前缀和（36 万个点）整体挪一遍、逐个减一次，
        // 原来每块都裁，块越小越费——K5 上 elfradio-ft8 的帧短，一个频道线程占一个核的约 7%，解码本身只占 1%（2026-12-09）
        if keep_from - self.dm.start() >= TRIM_SLACK { self.dm.trim_before(keep_from); }
        let pk = now - SCAN_WIN - 30.0;
        if self.pulses.first().is_some_and(|p| p.t < pk) { self.pulses.retain(|p| p.t >= pk); }
        if let Some(p) = &self.paused { if now > p.nominal_end() + 2.0 { self.paused = None; } }
        // 7. 定稿和补漏
        if !last {
            self.run_due_jobs(now);
            if now - self.last_scan >= SCAN_EVERY {
                self.last_scan = now;
                if self.rx.is_none() { self.scan(now, false); }
            }
        }
    }

    fn set_df(&mut self, df: f64, now: f64) {
        self.df = df;
        let from = (now - LOCK_WIN).max(self.dm.start());
        self.pulses.retain(|p| p.t < from);
        self.pulses.extend(sync::detect_range(&self.dm, df, from, now).into_iter().filter(|p| p.t >= from && p.t + p.width_ms / 1e3 < now - 0.003));
    }

    fn on_vis(&mut self, v: vis::Vis, ev: &mut Vec<Event>) {
        self.last_hint = self.dm.dur();
        if let Some(r) = self.rx.take() { self.end_rx(r, v.t_leader, EndReason::NewImage, ev); }
        self.paused = None;
        let now = self.dm.dur();
        if (v.df - self.df).abs() > 25.0 { self.set_df(v.df, now); }
        let sp = v.spec;
        let rx = Rx {
            img: self.alloc(), spec: sp, a: v.t_image + first_sync_offset(sp), b: sp.line_ms / 1e3,
            j_next: 0, matched: VecDeque::new(), missed: 0, jump: None, t0: v.t_leader, t_last_sync: v.t_image, rows: 0, df: v.df,
            last_v: None, last_u: None,
        };
        ev.push(Event::Started { img: rx.img, spec: sp, via_vis: true, t: v.t_leader });
        self.cut_before(rx.img, v.t_leader);
        self.claimed.push((rx.img, v.t_leader, rx.nominal_end()));
        self.modes.insert(rx.img, (sp.name, true));
        self.rx = Some(rx);
    }

    fn alloc(&mut self) -> ImgId { let i = self.next_id; self.next_id += 1; i }

    /// 新图从 t 开始：前面没收完的图（Lost 以后还在等定稿）认领的时间和定稿的范围都截到 t。
    /// 2026-12-07 用户报的 bug：上一张 Lost 以后按标称图长把后面 5 分钟都划给自己，下一张完整的好图查重时和它重叠，
    /// 被当成「同一张图」丢了，上一张反倒拿下一张的声音按自己的模式解出一张乱码（VK3AOB 的 Scottie DX、VK2AGS 的 Scottie S1）
    fn cut_before(&mut self, new: ImgId, t: f64) {
        for c in self.claimed.iter_mut() { if c.0 != new && c.1 < t && c.2 > t { c.2 = t; self.cut.insert(c.0); } }
        for j in self.jobs.iter_mut() {
            if j.img != new && !j.started && j.live_span.0 < t && j.span.1 > t + 0.2 { j.span.1 = t + 0.2; j.due = j.span.1; }
        }
        // 上一张不能再接着画了
        if self.paused.as_ref().is_some_and(|p| p.t0 < t) { self.paused = None; }
    }

    fn try_lock(&mut self, now: f64, ev: &mut Vec<Event>) {
        let w0 = (now - LOCK_WIN).max(self.last_end + 0.05);
        if now - w0 < 1.0 { return; }
        if self.pulses.iter().filter(|p| p.t >= w0).count() < LOCK_MIN_SYNCS { return; }
        let ranked = identify::rank(&self.dm, &self.pulses, w0, now, self.df);
        if ranked.iter().any(|f| f.acceptable()) { self.last_hint = now; }
        let Some(f) = ranked.into_iter().find(|f| f.acceptable() && f.inliers >= LOCK_MIN_SYNCS
                                                     && f.t(f.k_max) > now - 2.5 * f.b) else { return };
        // 刚结束的那张图（信号衰落时停下的），在它的标称时长内又锁上了同一个模式：算同一张图，按时间换算行号接着画
        if let Some(p) = &self.paused {
            let tl = f.t(f.k_max);
            let j = ((tl - p.a) / p.b).round() as i64;
            if std::env::var("SSTV_V2_DEBUG").is_ok() {
                eprintln!("  [流] {:.1}s 又锁上 {}，暂停的图 {} {} j={} j_next={} 共 {}", now, f.spec.name, p.img, p.spec.name, j, p.j_next, p.spec.syncs());
            }
            let j_last = p.j_next - p.missed as i64;
            if p.spec.mode == f.spec.mode && j >= j_last && j < p.spec.syncs() as i64 {
                let mut r = self.paused.take().unwrap();
                r.missed = 0;
                r.b = f.b;
                // 从锁定用到的第一个同步那一行开始补画
                let j0 = (((f.t(f.k_min) - r.a) / r.b).round() as i64).max(j_last);
                r.a = tl - r.b * j as f64;
                r.j_next = j0;
                r.matched.clear();
                ev.push(Event::Resumed { img: r.img });
                self.rx = Some(r);
                return;
            }
        }
        let sp = f.spec;
        let rx = Rx {
            img: self.alloc(), spec: sp, a: f.t(f.k_min), b: f.b, j_next: 0,
            matched: VecDeque::new(), missed: 0, jump: None, t0: f.t(f.k_min) - first_sync_offset(sp), t_last_sync: f.t(f.k_max),
            rows: 0, df: self.df, last_v: None, last_u: None,
        };
        if std::env::var("SSTV_V2_DEBUG").is_ok() {
            eprintln!("  [流] {:.1}s 锁定 {} a={:.3} b={:.4} k {}..{} 同步 {} 窗 {:.1}-{:.1}", now, sp.name, rx.a, rx.b, f.k_min, f.k_max, f.inliers, w0, now);
        }
        ev.push(Event::Started { img: rx.img, spec: sp, via_vis: false, t: rx.t0 });
        self.cut_before(rx.img, rx.t0);
        self.claimed.push((rx.img, rx.t0, rx.nominal_end()));
        self.modes.insert(rx.img, (sp.name, false));
        self.rx = Some(rx);
    }

    fn draw(&mut self, now: f64, ev: &mut Vec<Event>) {
        let Some(mut r) = self.rx.take() else { return };
        let sp = r.spec;
        let segs = sp.segments();
        let seg_end = segs.iter().map(|s| s.start_ms + s.len_ms).fold(0.0, f64::max) / 1e3;
        let syncs = sp.syncs() as i64;
        let lost_lines = LOST_LINES.max((LOST_SECS / r.b).ceil() as u32);
        let mut batch: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut ended: Option<(f64, EndReason)> = None;
        while r.j_next < syncs {
            let j = r.j_next;
            let sc = r.b * 1e3 / sp.line_ms;
            if r.t(j) + sc * seg_end > now - 0.002 { break; }
            // 跟踪同步
            let tol = (0.006 * r.b).max(0.004);
            let tj = r.t(j);
            let hit = self.pulses.iter().filter(|p| (p.t - tj).abs() < tol && width_ok(sp, p.width_ms))
                .min_by(|x, y| (x.t - tj).abs().partial_cmp(&(y.t - tj).abs()).unwrap()).map(|p| p.t);
            match hit {
                Some(tp) => {
                    r.missed = 0;
                    r.t_last_sync = tp;
                    r.matched.push_back((j, tp));
                    if r.matched.len() > 40 { r.matched.pop_front(); }
                    retime(&mut r);
                }
                None => {
                    r.missed += 1;
                    // 录音或数据流中间丢了一小段，同步整体错开：在 ±15% 行长里找，相邻两行偏移一致就跳过去
                    let wide = 0.15 * r.b;
                    let near = self.pulses.iter().filter(|p| (p.t - tj).abs() < wide && width_ok(sp, p.width_ms))
                        .min_by(|x, y| (x.t - tj).abs().partial_cmp(&(y.t - tj).abs()).unwrap()).map(|p| p.t - tj);
                    match (near, r.jump) {
                        (Some(o), Some((jp, op))) if jp == j - 1 && (o - op).abs() < 0.0015 => {
                            r.a += o;
                            r.matched.clear();
                            r.matched.push_back((j, r.t(j)));
                            r.missed = 0;
                            r.jump = None;
                            r.t_last_sync = r.t(j);
                        }
                        (Some(o), _) => r.jump = Some((j, o)),
                        (None, _) => r.jump = None,
                    }
                }
            }
            for (row, rgb) in render_sync(&self.dm, &mut r, j) { batch.push((row, rgb)); }
            r.j_next += 1;
            if std::env::var("SSTV_V2_DEBUG").is_ok() && std::env::var("SSTV_V2_ROWS").is_ok() {
                eprintln!("  [行] j={} t={:.3} {}", j, r.t(j), if r.missed == 0 { "同步" } else { "-" });
            }
            if r.missed >= lost_lines {
                ended = Some((r.t_last_sync + r.b, EndReason::Lost));
                break;
            }
        }
        // 连续的行合成一个事件
        let w = sp.width;
        let mut i = 0;
        while i < batch.len() {
            let row0 = batch[i].0;
            let mut rgb = Vec::new();
            let mut n = 0;
            while i < batch.len() && batch[i].0 == row0 + n {
                rgb.extend_from_slice(&batch[i].1);
                n += 1;
                i += 1;
            }
            r.rows = r.rows.max(row0 + n);
            ev.push(Event::Rows { img: r.img, row0, nrows: n, width: w, rgb });
        }
        if ended.is_none() && r.j_next >= syncs { ended = Some((r.t(syncs), EndReason::Complete)); }
        match ended {
            Some((t, why)) => self.end_rx(r, t, why, ev),
            None => self.rx = Some(r),
        }
    }

    fn end_rx(&mut self, r: Rx, t_end: f64, why: EndReason, ev: &mut Vec<Event>) {
        ev.push(Event::Ended { img: r.img, t: t_end, reason: why, rows: r.rows });
        self.last_end = t_end;
        let nominal = r.nominal_end();
        let live_span = (r.t0, t_end.max(r.t0 + 0.1));
        // 整段解码的范围：往前多 20 秒（VIS、开头弱的几行），往后到标称结束再加 5 秒
        let s1 = match why {
            EndReason::Lost => nominal.max(t_end) + 5.0,
            // 下一张图的 VIS 已经开始了，不往后多取
            EndReason::NewImage => t_end + 0.2,
            _ => t_end + 5.0,
        };
        // 往前不越过上一张图的结尾，免得整段解码把上一张的尾巴当成主角
        // 被新图截短过的那张不算（自动锁定时算出的开始常比真正的开始晚，新图的整段解码要往前多取；
        // 2026-12-07 回归：hf20m_m2_s2_takeover_kiwi 的 Scottie S2 原来定稿 131 行，截了以后只剩 25 行）
        let prev_end = self.claimed.iter().filter(|c| c.0 != r.img && c.2 <= r.t0 + 1.0 && !self.cut.contains(&c.0)).map(|c| c.2).fold(f64::MIN, f64::max);
        let span = ((r.t0 - 20.0).max(prev_end), s1);
        match self.jobs.iter_mut().find(|j| j.img == r.img && !j.started) {
            Some(j) => { j.live_span.1 = live_span.1; j.span.1 = j.span.1.max(span.1); j.due = j.span.1; }
            None => self.jobs.push(Job { img: r.img, live_span, span, due: span.1, started: false }),
        }
        if why == EndReason::Lost { self.paused = Some(r); }
    }

    // ———————————————— 定稿层 ————————————————

    fn slice(&self, t0: f64, t1: f64) -> (f64, Vec<f32>) {
        let fs = FS as f64;
        let a = ((t0 * fs).max(0.0) as usize).max(self.raw_base);
        let b = ((t1 * fs).max(0.0) as usize).min(self.raw_base + self.raw.len());
        if b <= a { return (a as f64 / fs, Vec::new()); }
        let x = self.raw.range(a - self.raw_base..b - self.raw_base).map(|&v| v as f32 / 32767.0).collect();
        (a as f64 / fs, x)
    }

    fn spawn(&mut self, kind: JobKind, t0: f64, t1: f64) {
        let (s0, x) = self.slice(t0, t1);
        let tx = self.tx.clone();
        // 回归比对用：定稿和补漏当场做完。后台线程的结果什么时候回来取决于回放快慢，
        // 回放速度一变（比如 2026-12-09 省掉每块的裁剪，回放快了 8 倍），补漏落在流的不同位置，出图会不一样，比不出改动本身的影响
        if std::env::var("SSTV_V2_SYNC_JOBS").is_ok() {
            let t = std::time::Instant::now();
            let out = if x.len() > FS as usize { super::decode(&x, FS as f64) } else { Vec::new() };
            let _ = tx.send(JobResult { kind, t0: s0, out, secs: t.elapsed().as_secs_f64() });
            return;
        }
        self.threads.retain(|h| !h.is_finished());
        self.threads.push(std::thread::spawn(move || {
            let t = std::time::Instant::now();
            let out = if x.len() > FS as usize { super::decode(&x, FS as f64) } else { Vec::new() };
            let _ = tx.send(JobResult { kind, t0: s0, out, secs: t.elapsed().as_secs_f64() });
        }));
    }

    fn run_due_jobs(&mut self, now: f64) {
        // 正在接着画的那张图先不定稿
        let live = self.rx.as_ref().map(|r| r.img);
        let due: Vec<(ImgId, (f64, f64), (f64, f64))> = self.jobs.iter_mut()
            .filter(|j| !j.started && j.due <= now && Some(j.img) != live)
            .map(|j| { j.started = true; (j.img, j.live_span, j.span) }).collect();
        for (img, live, span) in due {
            if self.paused.as_ref().is_some_and(|p| p.img == img) { self.paused = None; }
            self.spawn(JobKind::Final(img, live), span.0, span.1.min(now));
        }
    }

    /// 补漏：最近 5 分钟里同步脉冲够多才跑
    fn scan(&mut self, now: f64, force: bool) {
        let w0 = (now - SCAN_WIN).max(self.raw_base as f64 / FS as f64);
        let df = self.df;
        let n = self.pulses.iter().filter(|p| p.t >= w0 && (4.0..22.0).contains(&p.width_ms) && (p.freq - 1200.0 - df).abs() < 80.0).count();
        if n < 20 && !force { return; }
        if !force && self.last_hint < w0 && std::env::var("SSTV_V2_SCAN_ALL").is_err() { return; }
        if n < 6 { return; }
        self.spawn(JobKind::Scan(now), w0, now);
    }

    fn poll(&mut self, ev: &mut Vec<Event>, wait: bool) {
        loop {
            let r = if wait { match self.rx_res.recv_timeout(std::time::Duration::from_millis(1)) { Ok(r) => r, Err(_) => break } }
                    else { match self.rx_res.try_recv() { Ok(r) => r, Err(_) => break } };
            self.on_result(r, ev);
        }
    }

    fn overlap(a: (f64, f64), b: (f64, f64)) -> f64 { (a.1.min(b.1) - a.0.max(b.0)).max(0.0) }

    fn on_result(&mut self, res: JobResult, ev: &mut Vec<Event>) {
        self.prof[if matches!(res.kind, JobKind::Final(..)) { 6 } else { 7 }] += res.secs;
        let shift = |d: &mut Decoded| { d.t_start += res.t0; d.t_end += res.t0; };
        match res.kind {
            JobKind::Final(img, live) => {
                self.jobs.retain(|j| j.img != img);
                let mut out = res.out;
                for d in out.iter_mut() { shift(d); }
                // 先在和实时预览同一模式的结果里挑（整段解码的范围往前多取了 20 秒，可能把上一张的 VIS 也包进来，
                // 按上一张的模式把后面整段解成一张横跨全段的乱码，按重叠挑会挑中它；2026-12-07 VK3AOB 那张）
                let live_mode = self.modes.get(&img).map(|m| m.0);
                let same: Vec<bool> = out.iter().map(|d| Some(d.spec.name) == live_mode && Self::overlap((d.t_start, d.t_end), live) > 0.0).collect();
                let any_same = same.iter().any(|&v| v);
                let best = out.into_iter().zip(same).filter(|(_, s)| !any_same || *s).map(|(d, _)| d)
                    .max_by(|x, y| Self::overlap((x.t_start, x.t_end), live).partial_cmp(&Self::overlap((y.t_start, y.t_end), live)).unwrap());
                let Some(d) = best.filter(|d| Self::overlap((d.t_start, d.t_end), live) > 0.0) else {
                    // 解不出：撤掉它的认领，不再拿它去挡后面的图（2026-12-07）
                    self.claimed.retain(|c| c.0 != img);
                    ev.push(Event::Abandoned { img, dup_of: None });
                    return;
                };
                let span = (d.t_start, d.t_end);
                // 和别的已经定稿的图是同一张（结束后又锁上成了新图）。这张有自己的 VIS、模式又和那张不同，就不是同一张
                let mine = self.modes.get(&img).copied();
                if let Some(&(other, ..)) = self.claimed.iter().find(|c| c.0 != img && c.0 < img
                        && Self::overlap((c.1, c.2), span) > 0.5 * (span.1 - span.0).min(c.2 - c.1)
                        && !(mine.is_some_and(|m| m.1) && self.modes.get(&c.0).is_some_and(|o| Some(o.0) != mine.map(|m| m.0)))) {
                    self.claimed.retain(|c| c.0 != img);
                    ev.push(Event::Abandoned { img, dup_of: Some(other) });
                    return;
                }
                for c in self.claimed.iter_mut() { if c.0 == img { c.1 = span.0; c.2 = span.1; } }
                let (a0, audio) = self.audio_for(&d);
                ev.push(Event::Finished { img, live: true, decoded: d, audio, audio_t0: a0 });
            }
            JobKind::Scan(t_now) => {
                let window_end = t_now;
                for mut d in res.out {
                    shift(&mut d);
                    // 可能还没收完的，留给下一次补漏
                    if d.t_end > window_end - 3.0 && window_end < self.now() - 0.5 { continue; }
                    if d.t_end > window_end - 3.0 && self.rx.is_some() { continue; }
                    let span = (d.t_start, d.t_end);
                    let len = span.1 - span.0;
                    let live_now = self.rx.as_ref().map(|r| (r.t0, r.nominal_end()));
                    let dup = self.claimed.iter().any(|c| Self::overlap((c.1, c.2), span) > 0.2 * len)
                        || live_now.is_some_and(|l| Self::overlap(l, span) > 0.2 * len)
                        || self.jobs.iter().any(|j| Self::overlap(j.live_span, span) > 0.2 * len);
                    if dup { continue; }
                    let img = self.alloc();
                    self.claimed.push((img, span.0, span.1));
                    let (a0, audio) = self.audio_for(&d);
                    ev.push(Event::Finished { img, live: false, decoded: d, audio, audio_t0: a0 });
                }
            }
        }
        let old = self.now() - RAW_KEEP - 60.0;
        self.claimed.retain(|c| c.2 > old);
        let live: Vec<ImgId> = self.claimed.iter().map(|c| c.0).collect();
        self.modes.retain(|k, _| live.contains(k) || self.jobs.iter().any(|j| j.img == *k) || self.rx.as_ref().is_some_and(|r| r.img == *k));
        self.cut.retain(|k| live.contains(k));
    }

    /// 这张图的录音：有 VIS 的从引导音前 2 秒开始
    fn audio_for(&self, d: &Decoded) -> (f64, Vec<f32>) {
        let pre = if d.via_vis { 2.0 } else { 0.5 };
        self.slice(d.t_start - pre, d.t_end + 0.5)
    }
}

/// 用最近对上的同步重新拟合 a、b（周期限制在标称 ±1%）
fn retime(r: &mut Rx) {
    let m = &r.matched;
    let nominal = r.spec.line_ms / 1e3;
    if m.len() >= 3 && m.back().unwrap().0 - m.front().unwrap().0 >= 2 {
        let n = m.len() as f64;
        let (sk, st) = m.iter().fold((0.0, 0.0), |s, p| (s.0 + p.0 as f64, s.1 + p.1));
        let (mk, mt) = (sk / n, st / n);
        let (mut sxx, mut sxy) = (0.0, 0.0);
        for p in m { sxx += (p.0 as f64 - mk).powi(2); sxy += (p.0 as f64 - mk) * (p.1 - mt); }
        if sxx > 0.0 {
            let b = (sxy / sxx).clamp(nominal * 0.99, nominal * 1.01);
            r.b = b;
            r.a = mt - b * mk;
        }
    } else if let Some(&(j, t)) = m.back() {
        r.a += (t - r.t(j)) * 0.5;
    }
}

/// 画第 j 个同步周期的行（预览：每像素取一个像素长的平均频率）
fn render_sync(dm: &Demod, r: &mut Rx, j: i64) -> Vec<(u32, Vec<u8>)> {
    let sp = r.spec;
    let w = sp.width as usize;
    let sc = r.b * 1e3 / sp.line_ms;
    let t = r.t(j);
    let df = r.df;
    let segs = sp.segments();
    let chan = |ch: Chan| -> Option<Vec<f64>> {
        let s = segs.iter().find(|s| matches!(s.kind, SegKind::Img(c) if c == ch))?;
        let t_a = t + sc * s.start_ms / 1e3;
        let px = sc * s.len_ms / 1e3 / w as f64;
        Some((0..w).map(|x| lum(dm.freq(t_a + px * x as f64, t_a + px * (x + 1) as f64), df)).collect())
    };
    let mid = vec![128.0; w];
    let pack = |f: &dyn Fn(usize) -> [u8; 3]| -> Vec<u8> { (0..w).flat_map(f).collect() };
    let j = j as u32;
    match sp.layout {
        Layout::Martin | Layout::Scottie | Layout::Wraase | Layout::Pasokon => {
            let z = vec![0.0; w];
            let (rr, g, b) = (chan(Chan::R).unwrap_or(z.clone()), chan(Chan::G).unwrap_or(z.clone()), chan(Chan::B).unwrap_or(z));
            vec![(j, pack(&|x| [rr[x] as u8, g[x] as u8, b[x] as u8]))]
        }
        Layout::Robot72 => {
            let y = chan(Chan::Y).unwrap_or(mid.clone());
            let v = chan(Chan::V).unwrap_or(mid.clone());
            let u = chan(Chan::U).unwrap_or(mid.clone());
            vec![(j, pack(&|x| yuv(y[x], u[x], v[x])))]
        }
        Layout::Pd => {
            let v = chan(Chan::V).unwrap_or(mid.clone());
            let u = chan(Chan::U).unwrap_or(mid.clone());
            let y0 = chan(Chan::Y0).unwrap_or(mid.clone());
            let y1 = chan(Chan::Y1).unwrap_or(mid.clone());
            vec![(2 * j, pack(&|x| yuv(y0[x], u[x], v[x]))), (2 * j + 1, pack(&|x| yuv(y1[x], u[x], v[x])))]
        }
        Layout::Robot36 => {
            let y = chan(Chan::Y).unwrap_or(mid.clone());
            let c = chan(Chan::C).unwrap_or(mid.clone());
            let sep = segs.iter().find(|s| matches!(s.kind, SegKind::Sep36)).unwrap();
            let f = dm.freq(t + sc * (sep.start_ms + 0.5) / 1e3, t + sc * (sep.start_ms + sep.len_ms - 0.5) / 1e3);
            let is_v = match f { Some(f) => f - df < 1800.0, None => j % 2 == 0 };
            if is_v { r.last_v = Some(c); } else { r.last_u = Some(c); }
            let v = r.last_v.clone().unwrap_or(mid.clone());
            let u = r.last_u.clone().unwrap_or(mid.clone());
            vec![(j, pack(&|x| yuv(y[x], u[x], v[x])))]
        }
    }
}

/// 一段时间里的频偏：和整段解码的 choose_df 同样的办法，只看 [t0, t1)。紧凑的同步不到 6 个返回 None
/// choose_df_range 的增量版：每个候选频偏只检测新来的那段（往前多看 75 ms 接上被切断的脉冲），
/// 结果和每次把整个 12 秒窗口重新检测一遍一样，计算量约为原来的 1/4（2026-12-06）
impl StreamDecoder {
    fn track_df(&mut self, now: f64) -> Option<f64> {
        let w0 = (now - LOCK_WIN).max(self.dm.start());
        let from = (self.df_scanned - 0.075).max(w0);
        let lim = now - 0.003;
        for (c, ps) in self.df_cand.iter_mut() {
            let lt = ps.last().map_or(f64::MIN, |p| p.t);
            for p in sync::detect_range(&self.dm, *c, from, now) {
                if p.t > lt + 0.002 && p.t + p.width_ms / 1e3 < lim { ps.push(p); }
            }
            ps.retain(|p| p.t >= w0);
        }
        self.df_scanned = lim;
        let tight = |p: &[sync::Pulse], e: f64| p.iter()
            .filter(|x| (4.0..22.0).contains(&x.width_ms) && (x.freq - 1200.0 - e).abs() < 35.0).count();
        let mut best: (f64, usize) = (0.0, 0);
        for (c, ps) in &self.df_cand {
            if let Some(e) = sync::estimate_offset(ps) {
                if (e - c).abs() <= 40.0 {
                    let n = tight(ps, e);
                    if n > best.1 { best = (e, n); }
                }
            }
        }
        if best.1 >= 6 { Some(best.0) } else { None }
    }
}

#[allow(dead_code)]
fn choose_df_range(dm: &Demod, t0: f64, t1: f64) -> Option<f64> {
    let t0 = t0.max(dm.start());
    let tight = |p: &[sync::Pulse], e: f64| p.iter()
        .filter(|x| (4.0..22.0).contains(&x.width_ms) && (x.freq - 1200.0 - e).abs() < 35.0).count();
    let mut best: (f64, usize) = (0.0, 0);
    let mut c = -250.0;
    while c <= 250.0 {
        let p = sync::detect_range(dm, c, t0, t1);
        if let Some(e) = sync::estimate_offset(&p) {
            if (e - c).abs() <= 40.0 {
                let n = tight(&p, e);
                if n > best.1 { best = (e, n); }
            }
        }
        c += 50.0;
    }
    if best.1 >= 6 { Some(best.0) } else { None }
}
