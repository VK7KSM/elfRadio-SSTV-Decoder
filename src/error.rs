//! 错误类型定义
//! 
//! 本模块定义了SSTV库中使用的所有错误类型，提供了统一的错误处理机制。

use thiserror::Error;

/// SSTV库的主要错误类型
#[derive(Error, Debug, Clone)]
pub enum SstvError {
    /// 图像处理错误
    #[error("图像处理错误: {0}")]
    ImageError(String),

    /// 音频处理错误
    #[error("音频处理错误: {0}")]
    AudioError(String),

    /// IO错误
    #[error("IO错误: {0}")]
    IoError(String),

    /// 不支持的SSTV模式
    #[error("不支持的SSTV模式: {mode}")]
    UnsupportedMode { mode: String },

    /// 无效的图像尺寸
    #[error("无效的图像尺寸: 宽度={width}, 高度={height}, 期望={expected}")]
    InvalidImageSize {
        width: u32,
        height: u32,
        expected: String,
    },

    /// 无效的采样率
    #[error("无效的采样率: {sample_rate}Hz, 支持范围: {min_rate}-{max_rate}Hz")]
    InvalidSampleRate {
        sample_rate: u32,
        min_rate: u32,
        max_rate: u32,
    },

    /// 无效的音频参数
    #[error("无效的音频参数: {parameter} = {value}")]
    InvalidAudioParameter { parameter: String, value: String },

    /// 调制过程错误
    #[error("调制过程错误: {message}")]
    ModulationError { message: String },

    /// 内存分配错误
    #[error("内存分配错误: 需要 {required} 字节")]
    MemoryError { required: usize },

    /// 配置错误
    #[error("配置错误: {field} - {message}")]
    ConfigError { field: String, message: String },

    /// 并行处理错误
    #[error("并行处理错误: {0}")]
    ParallelError(String),

    /// 图像处理错误（通用）
    #[error("图像处理错误: {0}")]
    ImageProcessing(String),

    /// 解码错误
    #[error("解码错误: {0}")]
    DecodingError(String),

    /// 无效的音频格式
    #[error("无效的音频格式: {0}")]
    InvalidFormat(String),

    /// VIS码检测失败
    #[error("VIS码检测失败: {0}")]
    VisCodeError(String),

    /// WAV文件错误
    #[error("WAV文件错误: {0}")]
    WavError(String),

    /// 不支持的采样率
    #[error("不支持的采样率: {0}Hz，仅支持16kHz和44.1kHz")]
    UnsupportedSampleRate(u32),

    /// PNG编码错误
    #[error("PNG编码错误: {0}")]
    PngError(String),

    /// 无效数据错误
    #[error("无效数据: {0}")]
    InvalidData(String),

    /// 不支持的VIS码
    #[error("不支持的VIS码: {0}")]
    UnsupportedVisCode(u8),

    /// SSTV模式已识别但不支持解码
    #[error("SSTV mode identified but not supported for decoding: {mode:?} (VIS: {vis_code}, confidence: {confidence:.3})")]
    ModeIdentifiedButUnsupported {
        mode: crate::sstv::SstvMode,
        vis_code: u8,
        confidence: f64,
    },

    /// 锚点定位失败
    #[error("锚点定位失败: {strategy} - {reason}")]
    AnchorLocationFailed { strategy: String, reason: String },

    /// 信号质量不足
    #[error("信号质量不足: SNR={snr}dB, 最小要求={min_snr}dB")]
    InsufficientSignalQuality { snr: f32, min_snr: f32 },

    /// 同步脉冲质量问题
    #[error("同步脉冲质量异常: {issue}, 置信度={confidence:.3}, 阈值={threshold:.3}")]
    SyncPulseQualityIssue { issue: String, confidence: f32, threshold: f32 },

    /// 飞轮同步失败
    #[error("飞轮同步失败: 行{line_number}, 预测位置={predicted_pos}, 实际偏差={deviation}样本")]
    FlywheelSyncFailed { line_number: usize, predicted_pos: usize, deviation: i32 },

    /// VIS码校验失败
    #[error("VIS码校验失败: 计算校验位={calculated}, 接收校验位={received}, 数据位={data_bits:?}")]
    VisParityFailed { calculated: u8, received: u8, data_bits: Vec<u8> },

    /// 解码器状态异常
    #[error("解码器状态异常: 当前状态={current_state}, 期望操作={expected_operation}")]
    InvalidDecoderState { current_state: String, expected_operation: String },

    /// 并行处理资源冲突
    #[error("并行处理资源冲突: 检测器={detector}, 原因={reason}")]
    ParallelResourceConflict { detector: String, reason: String },

    /// 解码报告生成失败
    #[error("解码报告生成失败: 阶段={stage}, 错误={error}")]
    ReportGenerationFailed { stage: String, error: String },

    /// API相关错误
    #[error("API错误 - {field}: {message}")]
    ApiError {
        field: String,
        message: String,
    },

    /// 依赖库错误
    #[error("依赖库错误: {0}")]
    DependencyError(String),

    /// 音频数据已耗尽
    #[error("音频数据已耗尽")]
    EndOfFile,
}

/// 库的Result类型别名
pub type Result<T> = std::result::Result<T, SstvError>;

// 手动实现 `From` 特征以支持 `?` 操作符
impl From<image::ImageError> for SstvError {
    fn from(e: image::ImageError) -> Self {
        SstvError::ImageError(e.to_string())
    }
}

impl From<hound::Error> for SstvError {
    fn from(e: hound::Error) -> Self {
        SstvError::AudioError(e.to_string())
    }
}

impl From<std::io::Error> for SstvError {
    fn from(e: std::io::Error) -> Self {
        SstvError::IoError(e.to_string())
    }
}

impl From<png::EncodingError> for SstvError {
    fn from(e: png::EncodingError) -> Self {
        SstvError::PngError(e.to_string())
    }
}

impl From<symphonia::core::errors::Error> for SstvError {
    fn from(e: symphonia::core::errors::Error) -> Self {
        SstvError::InvalidFormat(format!("Symphonia解码错误: {}", e))
    }
}

impl From<rubato::ResamplerConstructionError> for SstvError {
    fn from(e: rubato::ResamplerConstructionError) -> Self {
        SstvError::AudioError(format!("重采样器创建失败: {}", e))
    }
}

impl From<rubato::ResampleError> for SstvError {
    fn from(e: rubato::ResampleError) -> Self {
        SstvError::AudioError(format!("重采样失败: {}", e))
    }
}

impl SstvError {
    /// 创建不支持的模式错误
    pub fn unsupported_mode<S: Into<String>>(mode: S) -> Self {
        Self::UnsupportedMode { mode: mode.into() }
    }

    /// 创建无效图像尺寸错误
    pub fn invalid_image_size<S: Into<String>>(width: u32, height: u32, expected: S) -> Self {
        Self::InvalidImageSize {
            width,
            height,
            expected: expected.into(),
        }
    }

    /// 创建无效采样率错误
    pub fn invalid_sample_rate(sample_rate: u32, min_rate: u32, max_rate: u32) -> Self {
        Self::InvalidSampleRate {
            sample_rate,
            min_rate,
            max_rate,
        }
    }

    /// 创建调制错误
    pub fn modulation_error<S: Into<String>>(message: S) -> Self {
        Self::ModulationError {
            message: message.into(),
        }
    }

    /// 创建配置错误
    pub fn config_error<S1: Into<String>, S2: Into<String>>(field: S1, message: S2) -> Self {
        Self::ConfigError {
            field: field.into(),
            message: message.into(),
        }
    }

    /// 创建锚点定位失败错误
    pub fn anchor_location_failed<S1: Into<String>, S2: Into<String>>(strategy: S1, reason: S2) -> Self {
        Self::AnchorLocationFailed {
            strategy: strategy.into(),
            reason: reason.into(),
        }
    }

    /// 创建信号质量不足错误
    pub fn insufficient_signal_quality(snr: f32, min_snr: f32) -> Self {
        Self::InsufficientSignalQuality { snr, min_snr }
    }

    /// 创建同步脉冲质量问题错误
    pub fn sync_pulse_quality_issue<S: Into<String>>(issue: S, confidence: f32, threshold: f32) -> Self {
        Self::SyncPulseQualityIssue {
            issue: issue.into(),
            confidence,
            threshold,
        }
    }

    /// 创建飞轮同步失败错误
    pub fn flywheel_sync_failed(line_number: usize, predicted_pos: usize, deviation: i32) -> Self {
        Self::FlywheelSyncFailed {
            line_number,
            predicted_pos,
            deviation,
        }
    }

    /// 创建VIS码校验失败错误
    pub fn vis_parity_failed(calculated: u8, received: u8, data_bits: Vec<u8>) -> Self {
        Self::VisParityFailed {
            calculated,
            received,
            data_bits,
        }
    }

    /// 创建解码器状态异常错误
    pub fn invalid_decoder_state<S1: Into<String>, S2: Into<String>>(current_state: S1, expected_operation: S2) -> Self {
        Self::InvalidDecoderState {
            current_state: current_state.into(),
            expected_operation: expected_operation.into(),
        }
    }

    /// 创建并行处理资源冲突错误
    pub fn parallel_resource_conflict<S1: Into<String>, S2: Into<String>>(detector: S1, reason: S2) -> Self {
        Self::ParallelResourceConflict {
            detector: detector.into(),
            reason: reason.into(),
        }
    }

    /// 创建解码报告生成失败错误
    pub fn report_generation_failed<S1: Into<String>, S2: Into<String>>(stage: S1, error: S2) -> Self {
        Self::ReportGenerationFailed {
            stage: stage.into(),
            error: error.into(),
        }
    }

    /// 判断错误是否为可恢复的
    pub fn is_recoverable(&self) -> bool {
        match self {
            Self::InsufficientSignalQuality { .. } => true,
            Self::SyncPulseQualityIssue { .. } => true,
            Self::FlywheelSyncFailed { .. } => true,
            Self::AnchorLocationFailed { .. } => false,
            Self::VisParityFailed { .. } => false,
            Self::InvalidDecoderState { .. } => false,
            _ => false,
        }
    }

    /// 获取错误的严重程度
    pub fn severity(&self) -> crate::logger::LogLevel {
        match self {
            Self::InvalidDecoderState { .. } | 
            Self::AnchorLocationFailed { .. } |
            Self::VisParityFailed { .. } => crate::logger::LogLevel::Error,
            
            Self::InsufficientSignalQuality { .. } |
            Self::SyncPulseQualityIssue { .. } |
            Self::FlywheelSyncFailed { .. } => crate::logger::LogLevel::Warn,
            
            Self::ParallelResourceConflict { .. } |
            Self::ReportGenerationFailed { .. } => crate::logger::LogLevel::Info,
            
            _ => crate::logger::LogLevel::Error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_creation() {
        let err = SstvError::unsupported_mode("TestMode");
        assert!(matches!(err, SstvError::UnsupportedMode { .. }));
    }

    #[test]
    fn test_error_display() {
        let err = SstvError::invalid_sample_rate(22050, 8000, 48000);
        let error_string = format!("{}", err);
        assert!(error_string.contains("22050"));
        assert!(error_string.contains("8000"));
        assert!(error_string.contains("48000"));
    }
}