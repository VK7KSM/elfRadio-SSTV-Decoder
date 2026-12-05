//! # elfRadio-SSTV-Decoder
//!
//! 《电台精灵》SSTV解码器（Rust库）
//!
//! 本库提供了完整的SSTV音频信号到图像的解码功能，
//! 使用自适应锁相环PLL架构和Goertzel算法，支持解调多种标准SSTV模式。
//!
//! ## 特性
//!
//! - 支持标准SSTV模式（Martin M1/M2, Scottie S1/S2/DX, Robot36/72, PD120）
//! - 基于Goertzel算法的高效VIS码检测
//! - 完整的错误处理和类型安全
//! - 基于流式飞轮同步模型的鲁棒解码
//!
//! ## 使用示例
//!
//! ```rust
//! use elfRadio_SSTV_Decoder::decode_sstv_from_file;
//!
//! // 从WAV文件解码SSTV图像
//! match decode_sstv_from_file("input.wav", "output.png") {
//!     Ok(mode) => println!("成功解码SSTV模式: {:?}，图像已保存。", mode),
//!     Err(e) => eprintln!("解码失败: {}", e),
//! }
//! ```

#[cfg(feature = "v1")]
pub mod events;
#[cfg(feature = "v1")]
pub mod sync_detector;
#[cfg(feature = "v1")]
pub mod sstv;
#[cfg(feature = "v1")]
pub mod audio;
#[cfg(feature = "v1")]
pub mod error;
#[cfg(feature = "v1")]
pub mod dsp_tools;
#[cfg(feature = "v1")]
pub mod vis_detector;
#[cfg(feature = "v1")]
pub mod mode_decoders;
#[cfg(feature = "v1")]
pub mod unified_decoder;
#[cfg(feature = "v1")]
pub mod logger;
#[cfg(feature = "v1")]
pub mod stream_decoder;
#[cfg(feature = "v1")]
pub mod api;
#[cfg(feature = "v1")]
pub mod audio_converter;
pub mod v2;

// 重新导出主要类型
#[cfg(feature = "v1")]
pub use error::{SstvError, Result};
#[cfg(feature = "v1")]
pub use sstv::{SstvMode, ModeSpec, get_vis_mode_name};
#[cfg(feature = "v1")]
pub use audio::{WavWriter, effects, load_wav_file};
#[cfg(feature = "v1")]
pub use dsp_tools::{Goertzel, Pll};
#[cfg(feature = "v1")]
pub use vis_detector::{VisDetector, VisDetectionResult};
#[cfg(feature = "v1")]
pub use mode_decoders::ModeDecoder;
#[cfg(feature = "v1")]
pub use unified_decoder::{UnifiedSstvDecoder, decode_sstv_wav_to_png, DecodingReport, SignalIntegrity, VisDetectionReport, SyncAnalysisReport, PerformanceReport, SignalQualityReport};
#[cfg(feature = "v1")]
pub use stream_decoder::{StreamDecoder, StreamState, StreamStatus, ProcessResult, StreamDecoderConfig};
#[cfg(feature = "v1")]
pub use api::{SstvStreamApi, SstvFileApi, StreamConfig, FileDecodeResult, AudioQuality, BatchDecodeResult, ModeAnalysisResult, DetectedMode, DetectionType, UserLineCallback, UserStatusCallback, UserProgressCallback};
#[cfg(feature = "v1")]
pub use audio_converter::AudioConverter;

/// 库版本信息
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 从WAV文件解码SSTV图像并保存为PNG
///
/// # 参数
/// * `wav_path` - 输入WAV文件的路径
/// * `output_path` - 输出PNG图像的保存路径
///
/// # 示例
/// ```rust
/// use elfRadio_SSTV_Decoder::decode_sstv_from_file;
///
/// if let Err(e) = decode_sstv_from_file("input.wav", "output.png") {
///     eprintln!("处理SSTV文件时出错: {}", e);
/// }
/// ```
#[cfg(feature = "v1")]
pub fn decode_sstv_from_file<P1, P2>(
    wav_path: P1,
    output_path: P2,
) -> Result<SstvMode>
where
    P1: AsRef<std::path::Path>,
    P2: AsRef<std::path::Path>,
{
    // 使用新的统一解码器
    decode_sstv_wav_to_png(wav_path, output_path)
}

/// 从内存中的音频样本解码SSTV图像
///
/// # 参数
/// * `samples` - f32格式的音频样本数据
/// * `sample_rate` - 采样率
/// * `output_path` - 输出PNG图像的保存路径
///
/// # 示例
/// ```rust
/// use elfRadio_SSTV_Decoder::decode_sstv_from_samples;
///
/// // 假设 `get_audio_samples()` 返回 (Vec<f32>, u32)
/// // let (f32_samples, sample_rate) = get_audio_samples();
/// // decode_sstv_from_samples(&f32_samples, sample_rate, "output.png").unwrap();
/// ```
#[cfg(feature = "v1")]
pub fn decode_sstv_from_samples<P>(
    samples: &[i16],
    sample_rate: u32,
    _output_path: P,
) -> Result<SstvMode>
where
    P: AsRef<std::path::Path>,
{
    // 转换i16样本为f32
    let f32_samples: Vec<f32> = samples
        .iter()
        .map(|&s| s as f32 / i16::MAX as f32)
        .collect();
    
    // 创建统一解码器
    let mut decoder = UnifiedSstvDecoder::from_samples(&f32_samples, sample_rate)?;
    
    // 自动检测和解码
    let (mode, _rgb_data) = decoder.decode_auto()?;
    
    // 保存图像
    // decoder.save_image(&rgb_data, mode, output_path)?;
    
    Ok(mode)
}

/// 获取所有可识别的SSTV模式信息（24种）
/// 
/// # 返回
/// 返回所有可识别的SSTV模式及其详细信息：(模式, 名称, 尺寸, VIS码, 是否支持解码)
#[cfg(feature = "v1")]
pub fn get_all_recognizable_modes() -> Vec<(SstvMode, &'static str, (u32, u32), u8, bool)> {
    SstvMode::all_recognizable_modes()
        .into_iter()
        .map(|mode| {
            let spec = mode.get_spec();
            (mode, spec.name, (spec.img_width, spec.img_height), spec.vis_code, mode.is_decodable())
        })
        .collect()
}

/// 获取支持解码的SSTV模式信息（8种）
/// 
/// # 返回
/// 返回所有支持解码的SSTV模式及其详细信息：(模式, 名称, 尺寸, 传输时间)
#[cfg(feature = "v1")]
pub fn get_supported_modes() -> Vec<(SstvMode, &'static str, (u32, u32), f64)> {
    vec![
        (SstvMode::ScottieDx, "Scottie-DX", (320, 256), 269.6),
        (SstvMode::Robot36, "Robot-36", (320, 240), 36.0),
        (SstvMode::Pd120, "PD-120", (640, 496), 120.0),
        (SstvMode::MartinM1, "Martin-M1", (320, 256), 114.7),
        (SstvMode::MartinM2, "Martin-M2", (320, 256), 58.0),
        (SstvMode::ScottieS1, "Scottie-S1", (320, 256), 110.0),
        (SstvMode::ScottieS2, "Scottie-S2", (320, 256), 71.0),
        (SstvMode::Robot72, "Robot-72", (320, 240), 72.0),
    ]
}

#[cfg(all(test, feature = "v1"))]
mod tests {
    use super::*;

    #[test]
    fn test_version() {
        assert!(!VERSION.is_empty());
    }

    #[test]
    fn test_supported_modes() {
        let modes = get_supported_modes();
        assert_eq!(modes.len(), 8);
        
        // 验证每个模式的基本信息
        for (_mode, name, size, time) in modes {
            assert!(!name.is_empty());
            assert!(size.0 > 0 && size.1 > 0);
            assert!(time > 0.0);
        }
    }
}

#[cfg(feature = "v1")]
use std::path::Path;

/// 将解码后的RGB数据保存为PNG文件
#[cfg(feature = "v1")]
pub fn save_image_to_png<P: AsRef<Path>>(rgb_data: &[u8], mode: SstvMode, path: P) -> Result<()> {
    let spec = mode.get_spec();
    let width = spec.img_width;
    let height = spec.img_height;

    let expected_len = (width * height * 3) as usize;
    if rgb_data.len() != expected_len {
        return Err(SstvError::InvalidData(format!(
            "RGB数据长度不匹配: 期望 {}, 实际 {}", expected_len, rgb_data.len()
        )));
    }

    use std::fs::File;
    use std::io::BufWriter;

    let file = File::create(path)?;
    let ref mut w = BufWriter::new(file);

    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);

    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgb_data)?;

    println!("图像已保存: {}x{} 像素", width, height);
    Ok(())
}