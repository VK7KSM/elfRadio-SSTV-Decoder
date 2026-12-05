//! SSTV模式定义和模式规格系统
//!
//! 定义了所有支持的SSTV模式及其详细的技术规格。

use serde::{Deserialize, Serialize};

/// 颜色编码格式
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ColorFormat {
    RGB,
    GBR,
    YUV,
    BW,
}

/// SSTV模式定义
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SstvMode {
    MartinM1,   // VIS: 44, 320×256, GBR, 114.7秒
    MartinM2,   // VIS: 40, 320×256, GBR, 58.0秒
    MartinM3,   // VIS: 36, 320x256, GBR, 57.3s
    MartinM4,   // VIS: 32, 320x256, GBR, 28.7s
    ScottieS1,  // VIS: 60, 320×256, GBR, 110.0秒
    ScottieS2,  // VIS: 56, 320×256, GBR, 71.0秒
    ScottieS3,  // VIS: 52, 320x256, GBR, 55.0s
    ScottieS4,  // VIS: 48, 320x256, GBR, 36.7s
    ScottieDx,  // VIS: 76, 320×256, GBR, 269.6秒
    Robot8Bw,   // VIS: 2, 160x120, BW, 8.0s
    Robot12Bw,  // VIS: 4, 160x120, BW, 12.0s
    Robot24Bw,  // VIS: 6, 320x120, BW, 24.0s
    Robot36,    // VIS: 8,  320×240, YUV, 36.0秒
    Robot72,    // VIS: 12, 320×240, YUV, 72.0秒
    Pd50,       // VIS: 93, 320x256, YUV, 50.0s
    Pd90,       // VIS: 99, 320x256, YUV, 90.0s
    Pd120,      // VIS: 95, 640×496, YUV, 120.0秒
    Pd160,      // VIS: 98, 512x400, YUV, 160.0s
    Pd180,      // VIS: 96, 640x496, YUV, 180.0s
    Pd240,      // VIS: 97, 640x496, YUV, 240.0s
    Pd290,      // VIS: 94, 800x616, YUV, 290.0s
}

/// SSTV模式的技术规格
#[derive(Debug, Clone)]
pub struct ModeSpec {
    pub mode: SstvMode,
    pub vis_code: u8,
    pub name: &'static str,
    pub img_width: u32,
    pub img_height: u32,
    pub num_lines: u32,
    pub color_format: ColorFormat,
    pub num_channels: usize,
    
    // 时序参数（毫秒）
    pub sync_time: f64,      // 同步脉冲时间
    pub porch_time: f64,     // 同步后沿时间
    pub septr_time: f64,     // 颜色分隔符时间
    pub pixel_time: f64,     // 单像素时间 (ms)
    pub chroma_porch_time: Option<f64>, // 可选的色度前导时间 (ms)，主要用于Robot模式
    pub line_time: f64,      // 总行时间
    
    // 特殊属性
    pub has_start_sync: bool,    // 是否有起始同步脉冲
    pub chan_sync: Option<usize>, // 同步脉冲位于哪个通道（Scottie模式）
    pub is_4chan_mode: bool,     // 是否为4通道模式（PD）

    // --- 新增：模式特定的PLL带宽因子 ---
    pub pll_bandwidth_factor: f64,

    // --- 新增：模式特定的PLL控制标志 ---
    /// 是否对PLL的PI控制器进行单位和增益修正（仅用于高速模式）
    pub pll_gain_correction: bool,
    /// 积分器限幅值（Hz），None表示不限幅
    pub pll_integrator_limit_hz: Option<f64>,
    // --- 新增：模式特定的起始时间微调（毫秒）---
    pub start_offset_ms: f64,
}

impl SstvMode {
    /// 获取所有支持解码的SSTV模式（8种）
    pub fn all_modes() -> Vec<SstvMode> {
        vec![
            SstvMode::MartinM1,
            SstvMode::MartinM2,
            SstvMode::ScottieS1,
            SstvMode::ScottieS2,
            SstvMode::ScottieDx,
            SstvMode::Robot36,
            SstvMode::Robot72,
            SstvMode::Pd120,
        ]
    }
    
    /// 获取所有可识别的SSTV模式（21种, 移除了AVT）
    pub fn all_recognizable_modes() -> Vec<SstvMode> {
        vec![
            // Martin 系列 (4种)
            SstvMode::MartinM1,
            SstvMode::MartinM2,
            SstvMode::MartinM3,
            SstvMode::MartinM4,
            // Scottie 系列 (5种)
            SstvMode::ScottieS1,
            SstvMode::ScottieS2,
            SstvMode::ScottieS3,
            SstvMode::ScottieS4,
            SstvMode::ScottieDx,
            // Robot 系列 (5种)
            SstvMode::Robot8Bw,
            SstvMode::Robot12Bw,
            SstvMode::Robot24Bw,
            SstvMode::Robot36,
            SstvMode::Robot72,
            // PD 系列 (7种)
            SstvMode::Pd50,
            SstvMode::Pd90,
            SstvMode::Pd120,
            SstvMode::Pd160,
            SstvMode::Pd180,
            SstvMode::Pd240,
            SstvMode::Pd290,
        ]
    }
    
    /// 获取按优先级排序的所有可识别SSTV模式列表。
    ///
    /// 核心思想是优先尝试最常用且支持解码的模式，然后回退到
    /// 其他可识别但不支持解码的模式。
    /// 这是"假设-验证"中途解码策略的第一步。
    pub fn get_prioritized_decodable_modes() -> Vec<SstvMode> {
        // 步骤1：定义支持解码的模式，并按您指定的流行度/优先级排序。
        // Robot模式的区分将由增强的同步算法处理。
        let mut modes = vec![
            SstvMode::Pd120,
            SstvMode::Robot72, // 恢复：Robot36应在Robot72之前检查
            SstvMode::Robot36, 
            SstvMode::MartinM1, 
            SstvMode::ScottieDx,
            SstvMode::MartinM2,
            SstvMode::ScottieS1,
            SstvMode::ScottieS2,
        ];

        // 步骤2：获取所有可识别的模式。
        let all_recognizable = SstvMode::all_recognizable_modes();

        // 步骤3：将所有其他尚未在优先级列表中的可识别模式追加到末尾。
        // 这确保了列表的完整性，覆盖了所有21种模式。
        for mode in all_recognizable {
            if !modes.contains(&mode) {
                modes.push(mode);
            }
        }
        
        // 确保最终列表没有重复（尽管逻辑上不应有）
        modes.dedup();

        modes
    }
    
    /// 新增：获取按优先级排序的PD模式列表
    pub fn get_prioritized_pd_modes() -> Vec<SstvMode> {
        vec![
            // 常见、高分辨率的优先
            SstvMode::Pd120, 
            SstvMode::Pd90,
            SstvMode::Pd180,
            SstvMode::Pd240,
            SstvMode::Pd160,
            SstvMode::Pd50,
            SstvMode::Pd290,
        ]
    }

    /// 新增：获取按优先级排序的其他模式列表
    pub fn get_prioritized_other_modes() -> Vec<SstvMode> {
        vec![
            // 流行模式优先
            SstvMode::MartinM1,
            SstvMode::ScottieS1,
            SstvMode::MartinM2,
            SstvMode::ScottieS2,
            SstvMode::ScottieDx,
            // 其余模式
            SstvMode::MartinM3,
            SstvMode::MartinM4,
            SstvMode::ScottieS3,
            SstvMode::ScottieS4,
            SstvMode::Robot8Bw,
            SstvMode::Robot12Bw,
            SstvMode::Robot24Bw,
        ]
    }
    
    /// 检查模式是否支持解码
    pub fn is_decodable(self) -> bool {
        Self::all_modes().contains(&self)
    }
    
    /// 从VIS码获取SSTV模式
    pub fn from_vis_code(vis_code: u8) -> Option<SstvMode> {
        match vis_code {
            44 => Some(SstvMode::MartinM1),
            40 => Some(SstvMode::MartinM2),
            36 => Some(SstvMode::MartinM3),
            32 => Some(SstvMode::MartinM4),
            60 => Some(SstvMode::ScottieS1),
            56 => Some(SstvMode::ScottieS2),
            52 => Some(SstvMode::ScottieS3),
            48 => Some(SstvMode::ScottieS4),
            76 => Some(SstvMode::ScottieDx),
            2  => Some(SstvMode::Robot8Bw),
            4  => Some(SstvMode::Robot12Bw),
            6  => Some(SstvMode::Robot24Bw),
            8  => Some(SstvMode::Robot36),
            12 => Some(SstvMode::Robot72),
            93 => Some(SstvMode::Pd50),
            99 => Some(SstvMode::Pd90),
            95 => Some(SstvMode::Pd120),
            98 => Some(SstvMode::Pd160),
            96 => Some(SstvMode::Pd180),
            97 => Some(SstvMode::Pd240),
            94 => Some(SstvMode::Pd290),
            _  => None,
        }
    }
    
    /// 获取模式规格
    pub fn get_spec(self) -> ModeSpec {
        match self {
            SstvMode::MartinM1 => ModeSpec {
                mode: self,
                vis_code: 44,
                name: "Martin M1",
                img_width: 320,
                img_height: 256,
                num_lines: 256,
                color_format: ColorFormat::GBR,
                num_channels: 3,
                sync_time: 4.862,      // ms
                porch_time: 0.572,     // ms
                septr_time: 0.572,     // ms
                pixel_time: 0.4576,    // ms
                line_time: 446.446,    // ms
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.017, // 这是您为Martin M1优化的值
                // --- Martin M1保持原有逻辑，不进行任何修正 ---
                pll_gain_correction: false,
                pll_integrator_limit_hz: None,
                start_offset_ms: 0.2, // Martin M1可能需要一个微小的正偏移
            },
            SstvMode::MartinM2 => ModeSpec {
                mode: self,
                vis_code: 40,
                name: "Martin M2",
                img_width: 320,
                img_height: 256,
                num_lines: 256,
                color_format: ColorFormat::GBR,
                num_channels: 3,
                sync_time: 4.862,
                porch_time: 0.572,
                septr_time: 0.572,
                pixel_time: 0.2288,    // M1的一半
                line_time: 226.7986,   // ms
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.02, // Martin M2像素时间减半，带宽需要更宽
                pll_gain_correction: false,
                pll_integrator_limit_hz: None,
                start_offset_ms: 0.2,
            },
            SstvMode::MartinM3 => ModeSpec {
                mode: self,
                vis_code: 36,
                name: "Martin M3",
                img_width: 320,
                img_height: 256,
                num_lines: 256,
                color_format: ColorFormat::GBR,
                num_channels: 3,
                sync_time: 4.862,
                porch_time: 0.572,
                septr_time: 0.572,
                pixel_time: 0.2288,
                line_time: 223.418, // 57.3s / 256
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.02,
                pll_gain_correction: false,
                pll_integrator_limit_hz: None,
                start_offset_ms: 0.2,
            },
            SstvMode::MartinM4 => ModeSpec {
                mode: self,
                vis_code: 32,
                name: "Martin M4",
                img_width: 320,
                img_height: 256,
                num_lines: 256,
                color_format: ColorFormat::GBR,
                num_channels: 3,
                sync_time: 4.862,
                porch_time: 0.572,
                septr_time: 0.572,
                pixel_time: 0.1144, // M2的一半
                line_time: 115.286, // 28.7s / 256
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.04,
                pll_gain_correction: false,
                pll_integrator_limit_hz: None,
                start_offset_ms: 0.2,
            },
            SstvMode::ScottieS1 => ModeSpec {
                mode: self,
                vis_code: 60,
                name: "Scottie S1",
                img_width: 320,
                img_height: 256,
                num_lines: 256,
                color_format: ColorFormat::GBR,
                num_channels: 3,
                sync_time: 9.0,
                porch_time: 1.5,
                septr_time: 1.5,
                pixel_time: 0.4320, // 138.240ms / 320 pixels
                line_time: 432.22, // (138.24 * 3) + (1.5 * 2) + 9.0 + 1.5 = 432.22
                has_start_sync: true,
                chan_sync: Some(2),    // 同步在红色通道前
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.015, // Scottie模式像素时间较长，带宽可以窄一些
                pll_gain_correction: false,
                pll_integrator_limit_hz: None,
                start_offset_ms: 0.0,
            },
            SstvMode::ScottieS2 => ModeSpec {
                mode: self,
                vis_code: 56,
                name: "Scottie S2",
                img_width: 320,
                img_height: 256,
                num_lines: 256,
                color_format: ColorFormat::GBR,
                num_channels: 3,
                sync_time: 9.0,
                porch_time: 1.5,
                septr_time: 1.5,
                pixel_time: 0.2752,     // 88.064ms / 320 pixels
                line_time: 277.692,    // (88.064 * 3) + (1.5 * 2) + 9.0 + 1.5 = 277.692
                has_start_sync: true,
                chan_sync: Some(2),
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.022, // Scottie S2像素时间是S1的一半
                pll_gain_correction: false,
                pll_integrator_limit_hz: None,
                start_offset_ms: 0.0,
            },
            SstvMode::ScottieS3 => ModeSpec {
                mode: self,
                vis_code: 52,
                name: "Scottie S3",
                img_width: 320,
                img_height: 256,
                num_lines: 256,
                color_format: ColorFormat::GBR,
                num_channels: 3,
                sync_time: 9.0,
                porch_time: 1.5,
                septr_time: 1.5,
                pixel_time: 0.2184,
                line_time: 214.844, // 55s / 256
                has_start_sync: true,
                chan_sync: Some(0),
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.08,
                pll_gain_correction: false,
                pll_integrator_limit_hz: None,
                start_offset_ms: 0.0,
            },
            SstvMode::ScottieS4 => ModeSpec {
                mode: self,
                vis_code: 48,
                name: "Scottie S4",
                img_width: 320,
                img_height: 256,
                num_lines: 256,
                color_format: ColorFormat::GBR,
                num_channels: 3,
                sync_time: 9.0,
                porch_time: 1.5,
                septr_time: 1.5,
                pixel_time: 0.13824,
                line_time: 143.35, // 36.7s / 256
                has_start_sync: true,
                chan_sync: Some(0),
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.1,
                pll_gain_correction: false,
                pll_integrator_limit_hz: None,
                start_offset_ms: 0.0,
            },
            SstvMode::ScottieDx => ModeSpec {
                mode: self,
                vis_code: 76,
                name: "Scottie DX",
                img_width: 320,
                img_height: 256,
                num_lines: 256,
                color_format: ColorFormat::GBR,
                num_channels: 3,
                sync_time: 9.0,
                porch_time: 1.5,
                septr_time: 1.5,
                pixel_time: 1.08053,    
                line_time: 1050.3,       // 保持正确
                has_start_sync: true,
                chan_sync: Some(2),
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.032, // Scottie Dx 像素时间长，使用窄带宽
                pll_gain_correction: false,
                pll_integrator_limit_hz: None,
                start_offset_ms: 0.0,
            },
            SstvMode::Robot8Bw => ModeSpec {
                mode: self,
                vis_code: 2,
                name: "Robot 8 BW",
                img_width: 160,
                img_height: 120,
                num_lines: 120,
                color_format: ColorFormat::BW,
                num_channels: 1,
                sync_time: 7.0,
                porch_time: 0.0,
                septr_time: 0.0,
                pixel_time: 0.375, // 60ms / 160
                line_time: 67.0,   // 8s / 120
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.2,
                pll_gain_correction: true,
                pll_integrator_limit_hz: Some(800.0),
                start_offset_ms: 0.0,
            },
            SstvMode::Robot12Bw => ModeSpec {
                mode: self,
                vis_code: 4,
                name: "Robot 12 BW",
                img_width: 160,
                img_height: 120,
                num_lines: 120,
                color_format: ColorFormat::BW,
                num_channels: 1,
                sync_time: 7.0,
                porch_time: 0.0,
                septr_time: 0.0,
                pixel_time: 0.5625, // 90ms / 160
                line_time: 97.0,   // 12s / 120
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.15,
                pll_gain_correction: true,
                pll_integrator_limit_hz: Some(800.0),
                start_offset_ms: 0.0,
            },
            SstvMode::Robot24Bw => ModeSpec {
                mode: self,
                vis_code: 6,
                name: "Robot 24 BW",
                img_width: 320,
                img_height: 120,
                num_lines: 120,
                color_format: ColorFormat::BW,
                num_channels: 1,
                sync_time: 9.0,
                porch_time: 0.0,
                septr_time: 0.0,
                pixel_time: 0.5875, // 188ms / 320
                line_time: 197.0,  // 24s / 120
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: false,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.1,
                pll_gain_correction: true,
                pll_integrator_limit_hz: Some(800.0),
                start_offset_ms: 0.0,
            },
            SstvMode::Robot36 => ModeSpec {
                mode: self,
                vis_code: 8,
                name: "Robot 36",
                img_width: 320,
                img_height: 240,
                num_lines: 240,
                color_format: ColorFormat::YUV,
                num_channels: 2,
                sync_time: 9.0,
                porch_time: 3.0,
                septr_time: 4.5,       // 仅指Y和Chroma之间的分隔符
                // Y通道的有效像素时间，用于PLL初始化，避免除零
                // 88ms / 320 pixels = 0.275 ms/pixel
                pixel_time: 0.275,
                line_time: 150.0,
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: false,
                chroma_porch_time: Some(1.5), // 色度通道独有的1.5ms前导
                pll_bandwidth_factor: 0.008,
                // --- 对Robot 36启用所有修正 ---
                pll_gain_correction: false,
                pll_integrator_limit_hz: None, // 限制在±400Hz
                start_offset_ms: -0.4, // 图像偏左，意味着采样太晚，需要一个负偏移来提前采样
            },
            SstvMode::Robot72 => ModeSpec {
                mode: self,
                vis_code: 12,
                name: "Robot 72",
                img_width: 320,
                img_height: 240,
                num_lines: 240,
                color_format: ColorFormat::YUV,
                num_channels: 3,
                sync_time: 9.0,
                porch_time: 3.0,
                septr_time: 4.5,
                // Y通道的有效像素时间，用于PLL初始化
                // 138ms / 320 pixels = 0.43125 ms/pixel
                pixel_time: 0.43125,
                line_time: 300.0,
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: false,
                chroma_porch_time: Some(1.5),
                pll_bandwidth_factor: 0.012, // 增加带宽以适应更快的色度通道 (原为0.015)
                // --- 对Robot 72也启用修正 ---
                pll_gain_correction: false,
                pll_integrator_limit_hz: None,
                start_offset_ms: 0.0,
            },
            SstvMode::Pd50 => ModeSpec {
                mode: self,
                vis_code: 93,
                name: "PD50",
                img_width: 320,
                img_height: 256,
                num_lines: 256,
                color_format: ColorFormat::YUV,
                num_channels: 4, // Y0, U, Y1, V
                sync_time: 20.0,
                porch_time: 2.08,
                septr_time: 0.0, // PD模式无分隔符
                pixel_time: 0.208,
                line_time: 191.04,
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: true,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.5,
                pll_gain_correction: true,
                pll_integrator_limit_hz: Some(800.0),
                start_offset_ms: 0.0,
            },
            SstvMode::Pd90 => ModeSpec {
                mode: self,
                vis_code: 99,
                name: "PD90",
                img_width: 320,
                img_height: 256,
                num_lines: 256,
                color_format: ColorFormat::YUV,
                num_channels: 4, // Y0, U, Y1, V
                sync_time: 20.0,
                porch_time: 2.08,
                septr_time: 0.0, // PD模式无分隔符
                pixel_time: 0.36,
                line_time: 349.44,
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: true,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.45,
                pll_gain_correction: true,
                pll_integrator_limit_hz: Some(800.0),
                start_offset_ms: -0.8,
            },
            SstvMode::Pd120 => ModeSpec {
                mode: self,
                vis_code: 95,
                name: "PD 120",
                img_width: 640,
                img_height: 496,
                num_lines: 496,
                color_format: ColorFormat::YUV,
                num_channels: 4,       // PD模式使用4通道: Y0, R-Y, B-Y, Y1
                sync_time: 20.0,       // 20ms同步脉冲
                porch_time: 2.08,      // 2.08ms间隔
                septr_time: 0.0,       // PD模式无分隔符
                pixel_time: 0.19,      // 0.19ms每像素
                line_time: 508.48,     // 正确的总行时间: 20 + 2.08 + 4*(0.19*640) = 508.48ms
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: true,   // 标记为4通道PD模式
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.011,
                pll_gain_correction: false,
                pll_integrator_limit_hz: None,
                start_offset_ms: 0.8,
            },
            SstvMode::Pd160 => ModeSpec {
                mode: self,
                vis_code: 98,
                name: "PD160",
                img_width: 512,
                img_height: 400,
                num_lines: 400,
                color_format: ColorFormat::YUV,
                num_channels: 4, // Y0, U, Y1, V
                sync_time: 20.0,
                porch_time: 2.08,
                septr_time: 0.0,
                pixel_time: 0.390,
                line_time: 399.36,
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: true,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.4,
                pll_gain_correction: true,
                pll_integrator_limit_hz: Some(800.0),
                start_offset_ms: 0.0,
            },
            SstvMode::Pd180 => ModeSpec {
                mode: self,
                vis_code: 96,
                name: "PD180",
                img_width: 640,
                img_height: 496,
                num_lines: 496,
                color_format: ColorFormat::YUV,
                num_channels: 4, // Y0, U, Y1, V
                sync_time: 20.0,
                porch_time: 2.08,
                septr_time: 0.0,
                pixel_time: 0.2816,
                line_time: 362.5376,
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: true,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.45,
                pll_gain_correction: true,
                pll_integrator_limit_hz: Some(800.0),
                start_offset_ms: 0.0,
            },
            SstvMode::Pd240 => ModeSpec {
                mode: self,
                vis_code: 97,
                name: "PD240",
                img_width: 640,
                img_height: 496,
                num_lines: 496,
                color_format: ColorFormat::YUV,
                num_channels: 4, // Y0, U, Y1, V
                sync_time: 20.0,
                porch_time: 2.08,
                septr_time: 0.0,
                pixel_time: 0.3744,
                line_time: 481.5344,
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: true,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.4,
                pll_gain_correction: true,
                pll_integrator_limit_hz: Some(800.0),
                start_offset_ms: 0.0,
            },
            SstvMode::Pd290 => ModeSpec {
                mode: self,
                vis_code: 94,
                name: "PD290",
                img_width: 800,
                img_height: 616,
                num_lines: 616,
                color_format: ColorFormat::YUV,
                num_channels: 4, // Y0, U, Y1, V
                sync_time: 20.0,
                porch_time: 2.08,
                septr_time: 0.0,
                pixel_time: 0.3744,
                line_time: 601.7144,
                has_start_sync: false,
                chan_sync: None,
                is_4chan_mode: true,
                chroma_porch_time: None,
                pll_bandwidth_factor: 0.4,
                pll_gain_correction: true,
                pll_integrator_limit_hz: Some(800.0),
                start_offset_ms: 0.0,
            },
        }
    }

    /// 获取VIS码的二进制表示
    pub fn get_vis_binary(self) -> String {
        let vis = self.get_spec().vis_code;
        format!("{:07b}", vis)  // 7位二进制
    }

    /// 获取图像尺寸
    pub fn get_dimensions(self) -> (u32, u32) {
        let spec = self.get_spec();
        (spec.img_width, spec.img_height)
    }

    /// 获取VIS码
    pub fn get_vis_code(self) -> u8 {
        let spec = self.get_spec();
        spec.vis_code
    }

    /// 根据VIS码值查找对应的SSTV模式
    pub fn from_vis(vis_code: u8) -> Option<Self> {
        Self::from_vis_code(vis_code)
    }
}

/// 获取VIS码对应的模式名称
pub fn get_vis_mode_name(vis_code: u8) -> &'static str {
    match SstvMode::from_vis_code(vis_code) {
        Some(mode) => mode.get_spec().name,
        None => "Unknown Mode",
    }
}

/// 从行周期猜测SSTV模式
///
/// # Arguments
/// * `period_ms` - 测量的行周期（毫秒）
///
/// # Returns
/// 返回最匹配的SstvMode，如果找不到则返回None
pub fn match_duration_to_mode(period_ms: usize) -> Option<SstvMode> {
    let tolerance_ms = 5; // 5ms的容差

    // 通过遍历所有可能的VIS码来动态获取所有已定义的SSTV模式。
    // 这种方法无需硬编码列表，也无需创建新的公共辅助函数。
    let all_known_modes: Vec<SstvMode> = (0..=255)
        .filter_map(SstvMode::from_vis_code)
        .collect::<std::collections::HashSet<_>>() // 使用HashSet去重，以防万一
        .into_iter()
        .collect();

    all_known_modes
        .iter()
        .map(|&mode| (mode, mode.get_spec()))
        // 过滤掉未实现或行时间为0的模式 (即get_spec()中落入_匹配的模式)
        .filter(|(_, spec)| spec.line_time > 0.0)
        .min_by_key(|(_, spec)| {
            (spec.line_time.round() as isize - period_ms as isize).abs()
        })
        .and_then(|(closest_mode, spec)| {
            let diff = (spec.line_time.round() as isize - period_ms as isize).abs() as usize;
            if diff <= tolerance_ms {
                Some(closest_mode)
            } else {
                None
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_vis_codes() {
        let expected_vis_codes = vec![44, 40, 60, 56, 76, 8, 12, 95];
        
        for &vis_code in &expected_vis_codes {
            let mode = SstvMode::from_vis_code(vis_code);
            assert!(mode.is_some(), "VIS码 {} 应该被支持", vis_code);
            
            let mode = mode.unwrap();
            let spec = mode.get_spec();
            assert_eq!(spec.vis_code, vis_code);
        }
    }

    #[test]
    fn test_mode_specs() {
        for mode in SstvMode::all_modes() {
            let spec = mode.get_spec();
            
            // 验证基本参数
            assert!(spec.img_width > 0);
            assert!(spec.img_height > 0);
            assert!(spec.num_channels > 0);
            assert!(spec.sync_time > 0.0);
            assert!(spec.pixel_time > 0.0);
            assert!(spec.line_time > 0.0);
            
            // 验证VIS码一致性
            assert_eq!(spec.mode, mode);
        }
    }

    #[test]
    fn test_vis_binary_conversion() {
        // Martin M1 (VIS: 44 = 0101100)
        assert_eq!(SstvMode::MartinM1.get_vis_binary(), "0101100");
        
        // Robot 36 (VIS: 8 = 0001000)
        assert_eq!(SstvMode::Robot36.get_vis_binary(), "0001000");
        
        // PD 120 (VIS: 95 = 1011111)
        assert_eq!(SstvMode::Pd120.get_vis_binary(), "1011111");
    }
}

    

impl ModeSpec {
    /// 从SstvMode创建ModeSpec（兼容旧API）
    pub fn from_mode(mode: SstvMode) -> Self {
        mode.get_spec()
    }
}