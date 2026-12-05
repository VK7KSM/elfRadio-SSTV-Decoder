//! 模式表：每个模式的行内各段时序，全部相对于该行同步脉冲的起点（毫秒）。
//!
//! 时序依据 JL Barber N7CXI《Proposal for SSTV Mode Specifications》（2000）、
//! KB4YZ 的 line timing 表，以及 slowrx 的 modespec.c 核对；
//! Robot 72 按 Barber 的 Y 138 ms / 色度各 69 ms（slowrx 那里是另一种分法）。

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    M1, M2, S1, S2, SDX, R36, R72,
    PD50, PD90, PD120, PD160, PD180, PD240, PD290,
    W2180, P3, P5, P7,
}

/// 一行里的通道
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chan { R, G, B, Y, Y0, Y1, V, U, C }

/// 行内一段
#[derive(Clone, Copy, Debug)]
pub enum SegKind {
    /// 同步脉冲（1200 Hz）
    Sync,
    /// 固定频率的门廊或分隔音
    Tone(f64),
    /// Robot 36 的分隔音：偶数行 1500 Hz（后面是 R−Y），奇数行 2300 Hz（后面是 B−Y）
    Sep36,
    /// 图像通道
    Img(Chan),
}

#[derive(Clone, Copy, Debug)]
pub struct Seg {
    pub kind: SegKind,
    pub start_ms: f64,
    pub len_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout { Martin, Scottie, Robot36, Robot72, Pd, Wraase, Pasokon }

#[derive(Clone, Copy, Debug)]
pub struct Spec {
    pub mode: Mode,
    pub name: &'static str,
    pub vis: u8,
    pub sync_ms: f64,
    pub porch_ms: f64,
    pub sep_ms: f64,
    /// 主通道（Robot 是 Y）每个像素的时长
    pub px_ms: f64,
    /// 同步到同步的周期
    pub line_ms: f64,
    pub width: u32,
    /// 图像总行数（PD 每个周期出 2 行）
    pub height: u32,
    pub layout: Layout,
}

impl Spec {
    /// 每个同步周期出几行图像
    pub fn rows_per_sync(&self) -> u32 { if self.layout == Layout::Pd { 2 } else { 1 } }
    /// 一张图有几个同步周期
    pub fn syncs(&self) -> u32 { self.height / self.rows_per_sync() }
    /// 主通道长度
    pub fn chan_ms(&self) -> f64 { self.px_ms * self.width as f64 }

    /// 行内各段，相对同步起点。Scottie 的 G、B 在本行同步之前（负的起点）。
    pub fn segments(&self) -> Vec<Seg> {
        let s = |kind, start_ms, len_ms| Seg { kind, start_ms, len_ms };
        let (sy, po, se, l) = (self.sync_ms, self.porch_ms, self.sep_ms, self.chan_ms());
        use SegKind::*;
        match self.layout {
            Layout::Martin => vec![
                s(Sync, 0.0, sy),
                s(Tone(1500.0), sy, po),
                s(Img(Chan::G), sy + po, l),
                s(Tone(1500.0), sy + po + l, se),
                s(Img(Chan::B), sy + po + l + se, l),
                s(Tone(1500.0), sy + po + 2.0 * l + se, se),
                s(Img(Chan::R), sy + po + 2.0 * (l + se), l),
            ],
            Layout::Scottie => vec![
                s(Tone(1500.0), -(2.0 * l + 2.0 * se), se),
                s(Img(Chan::G), -(2.0 * l + se), l),
                s(Tone(1500.0), -(l + se), se),
                s(Img(Chan::B), -l, l),
                s(Sync, 0.0, sy),
                s(Tone(1500.0), sy, po),
                s(Img(Chan::R), sy + po, l),
            ],
            Layout::Robot36 => vec![
                s(Sync, 0.0, 9.0),
                s(Tone(1500.0), 9.0, 3.0),
                s(Img(Chan::Y), 12.0, 88.0),
                s(Sep36, 100.0, 4.5),
                s(Tone(1900.0), 104.5, 1.5),
                s(Img(Chan::C), 106.0, 44.0),
            ],
            Layout::Robot72 => vec![
                s(Sync, 0.0, 9.0),
                s(Tone(1500.0), 9.0, 3.0),
                s(Img(Chan::Y), 12.0, 138.0),
                s(Tone(1500.0), 150.0, 4.5),
                s(Tone(1900.0), 154.5, 1.5),
                s(Img(Chan::V), 156.0, 69.0),
                s(Tone(2300.0), 225.0, 4.5),
                s(Tone(1900.0), 229.5, 1.5),
                s(Img(Chan::U), 231.0, 69.0),
            ],
            Layout::Pd => vec![
                s(Sync, 0.0, sy),
                s(Tone(1500.0), sy, po),
                s(Img(Chan::Y0), sy + po, l),
                s(Img(Chan::V), sy + po + l, l),
                s(Img(Chan::U), sy + po + 2.0 * l, l),
                s(Img(Chan::Y1), sy + po + 3.0 * l, l),
            ],
            Layout::Wraase => vec![
                s(Sync, 0.0, sy),
                s(Tone(1500.0), sy, po),
                s(Img(Chan::R), sy + po, l),
                s(Img(Chan::G), sy + po + l, l),
                s(Img(Chan::B), sy + po + 2.0 * l, l),
            ],
            Layout::Pasokon => vec![
                s(Sync, 0.0, sy),
                s(Tone(1500.0), sy, po),
                s(Img(Chan::R), sy + po, l),
                s(Tone(1500.0), sy + po + l, se),
                s(Img(Chan::G), sy + po + l + se, l),
                s(Tone(1500.0), sy + po + 2.0 * l + se, se),
                s(Img(Chan::B), sy + po + 2.0 * (l + se), l),
            ],
        }
    }
}

macro_rules! spec {
    ($m:ident, $name:expr, $vis:expr, $sy:expr, $po:expr, $se:expr, $px:expr, $line:expr, $w:expr, $h:expr, $lay:ident) => {
        Spec { mode: Mode::$m, name: $name, vis: $vis, sync_ms: $sy, porch_ms: $po, sep_ms: $se,
               px_ms: $px, line_ms: $line, width: $w, height: $h, layout: Layout::$lay }
    };
}

pub const SPECS: &[Spec] = &[
    spec!(M1, "Martin M1", 44, 4.862, 0.572, 0.572, 0.4576, 446.446, 320, 256, Martin),
    spec!(M2, "Martin M2", 40, 4.862, 0.572, 0.572, 0.2288, 226.7986, 320, 256, Martin),
    spec!(S1, "Scottie S1", 60, 9.0, 1.5, 1.5, 0.4320, 428.22, 320, 256, Scottie),
    spec!(S2, "Scottie S2", 56, 9.0, 1.5, 1.5, 0.2752, 277.692, 320, 256, Scottie),
    spec!(SDX, "Scottie DX", 76, 9.0, 1.5, 1.5, 1.0800, 1050.3, 320, 256, Scottie),
    spec!(R36, "Robot 36", 8, 9.0, 3.0, 4.5, 0.275, 150.0, 320, 240, Robot36),
    spec!(R72, "Robot 72", 12, 9.0, 3.0, 4.5, 0.43125, 300.0, 320, 240, Robot72),
    spec!(PD50, "PD 50", 93, 20.0, 2.08, 0.0, 0.286, 388.16, 320, 256, Pd),
    spec!(PD90, "PD 90", 99, 20.0, 2.08, 0.0, 0.532, 703.04, 320, 256, Pd),
    spec!(PD120, "PD 120", 95, 20.0, 2.08, 0.0, 0.19, 508.48, 640, 496, Pd),
    spec!(PD160, "PD 160", 98, 20.0, 2.08, 0.0, 0.382, 804.416, 512, 400, Pd),
    spec!(PD180, "PD 180", 96, 20.0, 2.08, 0.0, 0.286, 754.24, 640, 496, Pd),
    spec!(PD240, "PD 240", 97, 20.0, 2.08, 0.0, 0.382, 1000.0, 640, 496, Pd),
    spec!(PD290, "PD 290", 94, 20.0, 2.08, 0.0, 0.286, 937.28, 800, 616, Pd),
    spec!(W2180, "Wraase SC2-180", 55, 5.5225, 0.5, 0.0, 0.734532, 711.0225, 320, 256, Wraase),
    spec!(P3, "Pasokon P3", 113, 5.208, 1.042, 1.042, 0.2083, 409.375, 640, 496, Pasokon),
    spec!(P5, "Pasokon P5", 114, 7.813, 1.563, 1.563, 0.3125, 614.065, 640, 496, Pasokon),
    spec!(P7, "Pasokon P7", 115, 10.417, 2.083, 2.083, 0.4167, 818.747, 640, 496, Pasokon),
];

pub fn spec(m: Mode) -> &'static Spec {
    SPECS.iter().find(|s| s.mode == m).expect("模式表缺项")
}

pub fn by_vis(code: u8) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.vis == code)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 各段加起来不能超过一个周期，相邻段不能重叠
    #[test]
    fn 段落在周期之内() {
        for sp in SPECS {
            let mut segs = sp.segments();
            segs.sort_by(|a, b| a.start_ms.partial_cmp(&b.start_ms).unwrap());
            let first = segs.first().unwrap().start_ms;
            let last = segs.last().unwrap();
            let span = last.start_ms + last.len_ms - first;
            assert!(span <= sp.line_ms + 0.6, "{} 段总长 {:.3} 超过周期 {:.3}", sp.name, span, sp.line_ms);
            for w in segs.windows(2) {
                assert!(w[0].start_ms + w[0].len_ms <= w[1].start_ms + 1e-6, "{} 段重叠", sp.name);
            }
        }
    }
}
