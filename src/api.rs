//! 外部用户API接口
//! 
//! 本模块提供了用户友好的高级API，简化了SSTV解码器的使用。
//! 分为两个主要部分：
//! - SstvStreamApi: 实时音频流解码
//! - SstvFileApi: 本地文件解码（扩展现有功能）

use crate::error::{Result, SstvError};
use crate::sstv::SstvMode;
use crate::stream_decoder::StreamDecoder;
pub use crate::stream_decoder::StreamStatus; // 【新增】将StreamStatus作为公共API的一部分重新导出
use std::path::{Path, PathBuf};
use crate::unified_decoder::UnifiedSstvDecoder;
use crate::audio::load_wav_file;
use crate::audio_converter::{AudioConverter, RawAudioSpec};

/// 文件解码操作的结果枚举
///
/// 用于区分解码成功并生成文件，和仅识别模式但未解码的情况。
#[derive(Debug)]
pub enum FileDecodeOutcome {
    /// 成功解码并生成图像文件
    Decoded(FileDecodeResult),
    /// 成功识别模式，但因不被支持而未解码
    RecognizedButNotDecoded {
        /// 检测到的SSTV模式
        mode: SstvMode,
        /// 音频质量评估
        audio_quality: AudioQuality,
        /// 解码耗时（毫秒）
        decode_time_ms: u64,
        /// 警告信息列表
        warnings: Vec<String>,
    },
}

// === 用户回调类型定义 ===

/// 用户行解码回调函数类型
/// 
/// # 参数
/// * `line_num` - 行号 (0-based)
/// * `rgb_data` - RGB图像数据切片 (每3个字节表示一个像素的RGB值)
pub type UserLineCallback = Box<dyn FnMut(u32, &[u8]) + Send>;

/// 用户状态变化回调函数类型
/// 
/// # 参数
/// * `status` - 包含详细状态信息的结构体
pub type UserStatusCallback = Box<dyn FnMut(StreamStatus) + Send>;

/// 用户进度更新回调函数类型
/// 
/// # 参数
/// * `progress` - 进度百分比 (0.0-1.0)
pub type UserProgressCallback = Box<dyn FnMut(f32) + Send>;

// === 配置结构 ===

/// 流解码器配置结构
#[derive(Debug, Clone)]
pub struct StreamConfig {
    /// 音频采样率
    pub sample_rate: u32,
    /// 缓冲区大小（样本数量）
    pub buffer_size: usize,
    /// 是否启用录音功能
    pub enable_recording: bool,
    /// 录音文件输出路径
    pub recording_path: Option<PathBuf>,
    /// 是否启用进度回调
    pub enable_progress_callback: bool,
    /// 是否启用质量警告
    pub enable_quality_warnings: bool,
    /// 新增：强制SSTV模式
    pub force_mode: Option<SstvMode>,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            sample_rate: 16000,
            buffer_size: 480000,
            enable_recording: false,
            recording_path: None,
            enable_progress_callback: true,
            enable_quality_warnings: true,
            force_mode: None,
        }
    }
}

// === 实时流解码API ===

/// 实时音频流SSTV解码API
/// 
/// 这个API提供了用户友好的接口来处理实时音频流的SSTV解码。
/// 支持逐行解码回调、状态监控和录音功能。
/// 
/// # 示例
/// ```rust
/// use elfradio_sstv_decoder::api::SstvStreamApi;
/// 
/// let mut stream_api = SstvStreamApi::new()
///     .sample_rate(16000)
///     .enable_recording("recording.wav")
///     .on_line_decoded(|line_num, rgb_data| {
///         println!("解码完成第{}行，数据长度: {}", line_num, rgb_data.len());
///     })
///     .on_status_change(|status| {
///         println!("状态: {}", status);
///     })
///     .build()?;
/// 
/// stream_api.start()?;
/// 
/// // 处理音频数据块
/// let audio_chunk: Vec<f32> = get_audio_from_microphone();
/// stream_api.process_audio(&audio_chunk)?;
/// 
/// stream_api.stop()?;
/// ```
pub struct SstvStreamApi {
    decoder: StreamDecoder,
    config: StreamConfig,
    is_started: bool,
}

impl SstvStreamApi {
    /// 创建流解码器配置构建器
    /// 
    /// # 返回
    /// 返回配置构建器实例，可以链式调用配置方法
    pub fn new() -> StreamConfigBuilder {
        StreamConfigBuilder::new()
    }

    /// 启动流解码器
    /// 
    /// # 返回
    /// * `Ok(())` - 启动成功
    /// * `Err(SstvError)` - 启动失败
    pub fn start(&mut self) -> Result<()> {
        if self.is_started {
            return Err(SstvError::InvalidDecoderState { 
                current_state: "已启动".to_string(), 
                expected_operation: "启动".to_string() 
            });
        }

        // 检查解码器是否准备就绪
        if !self.decoder.is_ready() {
            return Err(SstvError::ConfigError { 
                field: "回调函数".to_string(), 
                message: "必须设置至少一个行解码回调函数".to_string() 
            });
        }

        self.is_started = true;
        println!("[STREAM-API] 流解码器已启动，采样率: {}Hz", self.config.sample_rate);
        Ok(())
    }

    /// 处理音频数据块
    /// 
    /// # 参数
    /// * `data` - f32格式的音频数据切片
    /// 
    /// # 返回
    /// * `Ok(bool)` - 处理成功, bool值为true表示解码流程已完成
    /// * `Err(SstvError)` - 处理失败
    pub fn process_audio(&mut self, data: &[f32]) -> Result<bool> {
        if !self.is_started {
            return Err(SstvError::InvalidDecoderState { 
                current_state: "未启动".to_string(), 
                expected_operation: "处理音频".to_string() 
            });
        }

        if data.is_empty() {
            return Ok(false); // 空数据块，流程未结束
        }

        // 处理音频块并获取结果
        let result = self.decoder.process_audio_chunk(data)?;
        
        if result.state_changed {
            println!("[STREAM-API] 状态变化: {:?}", self.decoder.get_current_state());
        }

        // 如果解码器进入了最终状态，则向上报告"完成"
        Ok(self.decoder.is_finished())
    }

    /// 【新增】触发全局校正流程
    pub fn run_global_correction(&mut self) -> Result<()> {
        if !self.is_started {
            return Err(SstvError::InvalidDecoderState { 
                current_state: "未启动".to_string(), 
                expected_operation: "执行全局校正".to_string() 
            });
        }
        self.decoder.run_global_correction()
    }

    /// 停止流式解码，进入等待校正状态（软停止）
    pub fn stop(&mut self) -> Result<()> {
        // 1. 执行最终的图像校正，这将触发 CorrectionComplete 状态
        self.decoder.finalize_decoding()?;
        // 2. 停止录音，但不关闭整个流
        self.decoder.stop_recording()?;
        Ok(())
    }

    /// 彻底关闭流式解码过程，执行所有清理（硬停止）
    pub fn shutdown(&mut self) -> Result<()> {
        // 1. 确保最终解码逻辑被调用
        self.decoder.finalize_decoding()?;

        // 2. 保存录音文件
        self.decoder.stop_recording()?;

        // 3. 发送一个最终的 "Finished" 信号，以便服务器可以安全关闭
        self.decoder.send_finished_status();

        Ok(())
    }

    /// 获取当前状态信息
    /// 
    /// # 返回
    /// 包含详细状态信息的字符串
    pub fn get_status(&self) -> String {
        format!(
            "API状态: {}, {}",
            if self.is_started { "运行中" } else { "已停止" },
            self.decoder.get_detailed_status()
        )
    }

    /// 获取当前检测到的SSTV模式
    pub fn get_current_mode(&self) -> Option<SstvMode> {
        self.decoder.get_current_mode()
    }

    /// 获取缓冲区使用率
    pub fn get_buffer_usage(&self) -> f32 {
        self.decoder.get_buffer_usage()
    }

    /// 检查是否正在录音
    pub fn is_recording(&self) -> bool {
        self.decoder.is_recording()
    }

    /// 重置流解码器API到初始状态
    /// 
    /// 这会清空内部缓冲区，重置所有状态机，并准备进行下一次解码。
    pub fn reset(&mut self) -> Result<()> {
        println!("[STREAM-API] 正在重置流解码器...");
        
        // 关键修复：处理 reset 方法返回的 Result
        // 这将确保如果解码器内部重置失败（虽然目前不会），错误会被正确传播
        self.decoder.reset()?;
        
        self.is_started = false;
        
        println!("[STREAM-API] 流解码器已重置");
        Ok(())
    }

    /// 【新增】设置强制解码模式
    ///
    /// # 参数
    /// * `mode` - `Some(SstvMode)`来强制使用特定模式，或`None`来恢复自动检测。
    pub fn set_forced_mode(&mut self, mode: Option<SstvMode>) {
        self.decoder.set_forced_mode(mode);
    }

    /// 检查解码器是否已完成其工作流
    pub fn is_finished(&self) -> bool {
        self.decoder.is_finished()
    }
}

// === 配置构建器 ===

/// 流解码器配置构建器
/// 
/// 使用Builder模式提供用户友好的配置接口
pub struct StreamConfigBuilder {
    config: StreamConfig,
    line_callback: Option<UserLineCallback>,
    status_callback: Option<UserStatusCallback>,
    progress_callback: Option<UserProgressCallback>,
}

impl StreamConfigBuilder {
    /// 创建新的配置构建器
    fn new() -> Self {
        Self {
            config: StreamConfig::default(),
            line_callback: None,
            status_callback: None,
            progress_callback: None,
        }
    }

    /// 设置音频采样率
    /// 
    /// # 参数
    /// * `rate` - 采样率（Hz）
    /// 
    /// # 示例
    /// ```rust
    /// let api = SstvStreamApi::new()
    ///     .sample_rate(44100)
    ///     .build()?;
    /// ```
    pub fn sample_rate(mut self, rate: u32) -> Self {
        self.config.sample_rate = rate;
        self
    }

    /// 设置缓冲区大小
    /// 
    /// # 参数
    /// * `size` - 缓冲区大小（样本数量）
    /// 
    /// # 说明
    /// 较大的缓冲区提供更好的稳定性，但增加延迟
    /// 较小的缓冲区减少延迟，但可能影响稳定性
    /// 推荐范围：sample_rate * 1 到 sample_rate * 3
    pub fn buffer_size(mut self, size: usize) -> Self {
        self.config.buffer_size = size;
        self
    }

    /// 启用录音功能并设置输出路径
    /// 
    /// # 参数
    /// * `path` - 录音文件的输出路径
    /// 
    /// # 示例
    /// ```rust
    /// let api = SstvStreamApi::new()
    ///     .enable_recording("recording.wav")
    ///     .build()?;
    /// ```
    pub fn enable_recording<P: AsRef<Path>>(mut self, path: P) -> Self {
        self.config.enable_recording = true;
        self.config.recording_path = Some(path.as_ref().to_path_buf());
        self
    }

    /// 禁用质量警告
    /// 
    /// # 说明
    /// 默认启用质量警告，如果不需要警告信息可以禁用
    pub fn disable_quality_warnings(mut self) -> Self {
        self.config.enable_quality_warnings = false;
        self
    }

    /// 禁用进度回调
    /// 
    /// # 说明
    /// 默认启用进度回调，如果不需要进度信息可以禁用
    pub fn disable_progress_callback(mut self) -> Self {
        self.config.enable_progress_callback = false;
        self
    }

    /// 设置行解码完成回调函数
    /// 
    /// # 参数
    /// * `callback` - 回调函数，当解码完成一行图像时调用
    /// 
    /// # 示例
    /// ```rust
    /// let api = SstvStreamApi::new()
    ///     .on_line_decoded(|line_num, rgb_data| {
    ///         println!("第{}行解码完成", line_num);
    ///         // 在这里更新UI显示新的图像行
    ///     })
    ///     .build()?;
    /// ```
    pub fn on_line_decoded<F>(mut self, callback: F) -> Self 
    where 
        F: FnMut(u32, &[u8]) + Send + 'static
    {
        self.line_callback = Some(Box::new(callback));
        self
    }

    /// 设置状态变化回调函数
    /// 
    /// # 参数
    /// * `callback` - 回调函数，当解码器状态发生变化时调用
    /// 
    /// # 示例
    /// ```rust
    /// let api = SstvStreamApi::new()
    ///     .on_status_change(|status| {
    ///         println!("状态更新: {:?}", status);
    ///     })
    ///     .build()?;
    /// ```
    pub fn on_status_change<F>(mut self, callback: F) -> Self 
    where 
        F: FnMut(StreamStatus) + Send + 'static
    {
        self.status_callback = Some(Box::new(callback));
        self
    }

    /// 设置进度更新回调函数
    /// 
    /// # 参数
    /// * `callback` - 回调函数，当解码进度更新时调用
    /// 
    /// # 示例
    /// ```rust
    /// let api = SstvStreamApi::new()
    ///     .on_progress_update(|progress| {
    ///         println!("解码进度: {:.1}%", progress * 100.0);
    ///     })
    ///     .build()?;
    /// ```
    pub fn on_progress_update<F>(mut self, callback: F) -> Self 
    where 
        F: FnMut(f32) + Send + 'static
    {
        self.progress_callback = Some(Box::new(callback));
        self
    }

    /// 新增：设置强制SSTV模式
    ///
    /// # 参数
    /// * `mode` - 要强制使用的SSTV模式
    ///
    /// # 说明
    /// 这会覆盖自动模式检测，直接使用指定模式进行解码。
    pub fn force_mode(mut self, mode: SstvMode) -> Self {
        self.config.force_mode = Some(mode);
        self
    }

    /// 构建流解码API实例
    /// 
    /// # 返回
    /// * `Ok(SstvStreamApi)` - 创建成功
    /// * `Err(SstvError)` - 创建失败
    /// 
    /// # 错误
    /// 如果配置无效或回调函数未设置，将返回错误
    pub fn build(self) -> Result<SstvStreamApi> {
        // 验证必需的回调函数
        if self.line_callback.is_none() {
            return Err(SstvError::ConfigError { 
                field: "line_callback".to_string(), 
                message: "必须设置行解码回调函数".to_string() 
            });
        }

        // 创建流解码器
        let mut decoder_builder = StreamDecoder::new(self.config.sample_rate)
            .with_buffer_size(self.config.buffer_size);

        // 【新增】设置强制模式
        if let Some(mode) = self.config.force_mode {
            decoder_builder = decoder_builder.with_forced_mode(Some(mode));
        }

        // 设置行解码回调
        if let Some(line_callback) = self.line_callback {
            decoder_builder = decoder_builder.with_line_callback(line_callback);
        }

        // 设置状态回调（直接传递结构化的StreamStatus）
        if let Some(status_callback) = self.status_callback {
            decoder_builder = decoder_builder.with_status_callback(status_callback);
        }

        // 设置进度回调
        if self.config.enable_progress_callback {
            if let Some(progress_callback) = self.progress_callback {
                decoder_builder = decoder_builder.with_progress_callback(progress_callback);
            }
        }

        // 设置录音功能
        if self.config.enable_recording {
            if let Some(recording_path) = &self.config.recording_path {
                decoder_builder = decoder_builder.with_recording(recording_path)?;
            }
        }

        let decoder = decoder_builder;

        Ok(SstvStreamApi {
            decoder,
            config: self.config,
            is_started: false,
        })
    }
}

// === 本地文件解码API（扩展现有功能） ===

/// 本地文件SSTV解码API
/// 
/// 这个API扩展了现有的文件解码功能，提供更丰富的配置选项和结果信息。
pub struct SstvFileApi;

impl SstvFileApi {
    /// 统一的文件解码方法，自动处理格式转换。
    ///
    /// # 参数
    /// * `input_path` - 输入音频文件路径 (WAV, MP3, FLAC, OGG等)
    /// * `output_path` - 输出图像文件路径
    /// * `force_conversion` - 是否强制使用转换流程，即使是标准WAV
    ///
    /// # 返回
    /// * `Ok(FileDecodeResult)` - 解码成功
    /// * `Err(SstvError)` - 解码失败
    fn decode_internal<P1, P2>(
        input_path: P1,
        output_path: P2,
        force_conversion: bool,
    ) -> Result<FileDecodeOutcome>
    where
        P1: AsRef<Path>,
        P2: AsRef<Path>,
    {
        let start_time = std::time::Instant::now();

        if !input_path.as_ref().exists() {
            return Err(SstvError::IoError(format!(
                "输入文件不存在: {:?}",
                input_path.as_ref()
            )));
        }

        let audio_quality = Self::check_audio_quality(input_path.as_ref())?;
        println!("[FILE-API] 音频质量评估: {}", audio_quality);

        let (samples, final_sample_rate) =
            if audio_quality == AudioQuality::Optimal && !force_conversion {
                println!("[FILE-API] ✅ 检测到标准WAV，使用快速加载路径。");
                load_wav_file(input_path.as_ref())?
            } else {
                println!("[FILE-API] ⚠️  非标准格式或强制转换，启动通用转换流程...");
                let (resampled_samples, _) =
                    AudioConverter::load_and_resample(input_path.as_ref(), 16000)?;
                println!(
                    "[FILE-API] ✅ 转换完成，获得 {} 个16kHz单声道样本。",
                    resampled_samples.len()
                );
                (resampled_samples, 16000)
            };

        let mut decoder = UnifiedSstvDecoder::new(&samples, final_sample_rate)?;
        let (mode, rgb_data) = decoder.decode_auto()?;

        if rgb_data.is_empty() {
            // Case: Mode was recognized but not decoded.
            let mut warnings = Self::generate_warnings(&audio_quality);
            warnings.push(format!("模式 {:?} 已被识别，但当前版本不支持解码。", mode));

            return Ok(FileDecodeOutcome::RecognizedButNotDecoded {
                mode,
                audio_quality,
                decode_time_ms: start_time.elapsed().as_millis() as u64,
                warnings,
            });
        }

        crate::save_image_to_png(&rgb_data, mode, output_path.as_ref())?;

        let decode_time = start_time.elapsed();
        let warnings = Self::generate_warnings(&audio_quality);

        Ok(FileDecodeOutcome::Decoded(FileDecodeResult {
            mode,
            image_path: output_path.as_ref().to_path_buf(),
            audio_quality,
            decode_time_ms: decode_time.as_millis() as u64,
            warnings,
        }))
    }

    /// 基础文件解码方法，自动处理格式。
    pub fn decode_file<P1, P2>(input_path: P1, output_path: P2) -> Result<FileDecodeOutcome>
    where
        P1: AsRef<Path>,
        P2: AsRef<Path>,
    {
        Self::decode_internal(input_path, output_path, false)
    }

    /// 带详细质量检查的解码方法。
    pub fn decode_with_quality_check<P1, P2>(
        input_path: P1,
        output_path: P2,
    ) -> Result<FileDecodeOutcome>
    where
        P1: AsRef<Path>,
        P2: AsRef<Path>,
    {
        // 行为与 decode_file 相同，因为内部已包含质量检查
        Self::decode_internal(input_path, output_path, false)
    }

    /// 带强制音频格式转换的解码方法。
    pub fn decode_with_conversion<P1, P2>(
        input_path: P1,
        output_path: P2,
    ) -> Result<FileDecodeOutcome>
    where
        P1: AsRef<Path>,
        P2: AsRef<Path>,
    {
        Self::decode_internal(input_path, output_path, true)
    }

    /// 批量解码多个文件。
    pub fn decode_batch<P: AsRef<Path>>(paths: Vec<P>) -> Result<BatchDecodeResult> {
        let total_start = std::time::Instant::now();
        let mut successful = Vec::new();
        let mut recognized = Vec::new();
        let mut failed = Vec::new();

        println!("[FILE-API] 开始批量解码 {} 个文件", paths.len());

        for (index, path) in paths.iter().enumerate() {
            let path_ref = path.as_ref();
            print!("[FILE-API] 处理文件 {}/{}: {:?} ... ", index + 1, paths.len(), path_ref);

            let output_path = Self::generate_output_filename(path_ref);

            match Self::decode_file(path_ref, &output_path) {
                Ok(outcome) => {
                    match outcome {
                        FileDecodeOutcome::Decoded(result) => {
                            println!("✅ 成功 ({:?}, {}ms)", result.mode, result.decode_time_ms);
                            successful.push((path_ref.to_path_buf(), result));
                        }
                        FileDecodeOutcome::RecognizedButNotDecoded { mode, .. } => {
                            println!("🔍 已识别 (模式: {:?}, 未解码)", mode);
                            recognized.push((path_ref.to_path_buf(), mode));
                        }
                    }
                }
                Err(e) => {
                    println!("❌ 失败: {}", e);
                    failed.push((path_ref.to_path_buf(), e.to_string()));
                }
            }
        }

        let total_time = total_start.elapsed();

        println!("[FILE-API] 批量解码完成：成功 {} 个，识别 {} 个，失败 {} 个，总耗时 {}ms",
                successful.len(), recognized.len(), failed.len(), total_time.as_millis());

        Ok(BatchDecodeResult {
            successful,
            recognized,
            failed,
            total_time_ms: total_time.as_millis() as u64,
        })
    }

    /// 使用 `symphonia` 检查音频文件格式和质量。
    pub fn check_audio_quality<P: AsRef<Path>>(file_path: P) -> Result<AudioQuality> {
        match AudioConverter::detect_format_raw(file_path.as_ref()) {
            Ok(spec) => Ok(AudioQuality::from_spec(&spec)),
            Err(e) => {
                // 如果格式探测失败，则质量为未知
                println!("[FILE-API] 格式探测失败: {}", e);
                Ok(AudioQuality::Unknown)
            }
        }
    }

    // === 私有辅助方法 ===
    
    /// 生成输出文件名
    fn generate_output_filename(input_path: &Path) -> PathBuf {
        let stem = input_path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("decoded");
        
        let dir = input_path.parent().unwrap_or(Path::new("."));
        
        dir.join(format!("decoded_{}.png", stem))
    }
    
    /// 生成音频质量警告信息
    fn generate_warnings(quality: &AudioQuality) -> Vec<String> {
        let mut warnings = match quality {
            AudioQuality::Optimal => vec![],
            AudioQuality::Acceptable => vec![
                "当前采样率可正常解码，但16kHz效果更佳".to_string(),
            ],
            AudioQuality::Poor => vec![
                "音频格式可能影响解码质量".to_string(),
                "建议使用16kHz、16bit、单声道WAV格式".to_string(),
            ],
            AudioQuality::Unknown => vec![
                "无法确定音频质量，解码结果可能不稳定".to_string(),
            ],
        };
        
        // 添加优化建议
        warnings.extend(Self::generate_optimization_suggestions(quality));
        warnings
    }
    
    /// 生成优化建议
    fn generate_optimization_suggestions(quality: &AudioQuality) -> Vec<String> {
        match quality {
            AudioQuality::Optimal => vec![],
            AudioQuality::Acceptable => vec![
                "可考虑重新采样到16kHz以优化解码性能".to_string(),
                "当前配置可以正常解码，但16kHz效果更佳".to_string(),
            ],
            AudioQuality::Poor => vec![
                "强烈建议使用音频编辑软件转换格式".to_string(),
                "推荐格式：16kHz, 单声道, 16bit PCM WAV".to_string(),
                "转换后可使用 decode_with_conversion() 方法".to_string(),
            ],
            AudioQuality::Unknown => vec![
                "建议检查文件完整性".to_string(),
                "可尝试使用其他音频播放器验证文件".to_string(),
            ],
        }
    }

    /// 检查SSTV模式识别和解码支持情况
    /// 
    /// # 参数  
    /// * `input_path` - 音频文件路径
    /// 
    /// # 返回
    /// 模式识别和解码支持分析结果
    pub fn analyze_mode_support<P: AsRef<Path>>(input_path: P) -> Result<ModeAnalysisResult> {
        // 加载音频文件
        let (samples, sample_rate) = load_wav_file(input_path.as_ref())?;
        let mut decoder = UnifiedSstvDecoder::new(&samples, sample_rate)?;
        
        // 检测VIS事件
        match decoder.detect_vis_events() {
            Ok(events) => {
                let mut results = Vec::new();
                
                for event in events {
                    match event {
                        crate::events::SignalEvent::CompleteVisCodeDetected { mode, confidence, .. } => {
                            results.push(DetectedMode {
                                mode,
                                detection_type: DetectionType::CompleteVis,
                                confidence,
                                is_decodable: mode.is_decodable(),
                            });
                        },
                        crate::events::SignalEvent::IncompleteVisCodeDetected { mode, confidence, .. } => {
                            results.push(DetectedMode {
                                mode,
                                detection_type: DetectionType::IncompleteVis,
                                confidence,
                                is_decodable: mode.is_decodable(),
                            });
                        },
                        crate::events::SignalEvent::VisCodeDetected { mode, confidence, .. } => {
                            results.push(DetectedMode {
                                mode,
                                detection_type: DetectionType::VisOnly,
                                confidence,
                                is_decodable: mode.is_decodable(),
                            });
                        },
                        _ => {}
                    }
                }
                
                Ok(ModeAnalysisResult {
                    detected_modes: results,
                    total_recognizable_modes: SstvMode::all_recognizable_modes().len(),
                    total_decodable_modes: SstvMode::all_modes().len(),
                })
            },
            Err(e) => Err(e)
        }
    }
}

// === 新增结果结构体的完整定义（移到前面已有定义的地方） ===

/// 批量解码结果
#[derive(Debug, Clone)]
pub struct BatchDecodeResult {
    /// 成功解码的文件列表
    pub successful: Vec<(PathBuf, FileDecodeResult)>,
    /// 仅识别但未解码的文件列表
    pub recognized: Vec<(PathBuf, SstvMode)>,
    /// 解码失败的文件列表
    pub failed: Vec<(PathBuf, String)>,
    /// 总耗时（毫秒）
    pub total_time_ms: u64,
}

impl BatchDecodeResult {
    /// 获取成功率
    pub fn success_rate(&self) -> f32 {
        let total = self.successful.len() + self.recognized.len() + self.failed.len();
        if total == 0 {
            0.0
        } else {
            self.successful.len() as f32 / total as f32
        }
    }
    
    /// 获取平均解码时间
    pub fn average_decode_time_ms(&self) -> u64 {
        if self.successful.is_empty() {
            0
        } else {
            self.successful.iter().map(|(_, r)| r.decode_time_ms).sum::<u64>() / self.successful.len() as u64
        }
    }
    
    /// 打印摘要报告
    pub fn print_summary(&self) {
        println!("\n===== 批量处理结果摘要 =====");
        println!("  - 处理文件总数: {}", self.successful.len() + self.recognized.len() + self.failed.len());
        println!("  - ✅ 成功解码: {} 个", self.successful.len());
        println!("  - 🔍 仅识别: {} 个", self.recognized.len());
        println!("  - ❌ 处理失败: {} 个", self.failed.len());
        println!("  - ⏱️  总耗时: {}ms", self.total_time_ms);
        println!("  - 📈 成功率: {:.1}%", self.success_rate());
        if !self.successful.is_empty() {
            println!("  - 📊 平均解码时间: {}ms", self.average_decode_time_ms());
        }
        println!("==============================");
    }
}

// === 结果类型定义 ===

/// 文件解码结果
#[derive(Debug, Clone)]
pub struct FileDecodeResult {
    /// 检测到的SSTV模式
    pub mode: SstvMode,
    /// 输出图像文件路径
    pub image_path: PathBuf,
    /// 音频质量评估
    pub audio_quality: AudioQuality,
    /// 解码耗时（毫秒）
    pub decode_time_ms: u64,
    /// 警告信息列表
    pub warnings: Vec<String>,
}

/// 音频质量枚举
#[derive(Debug, Clone, PartialEq)]
pub enum AudioQuality {
    /// 最佳质量（16kHz + 16bit）
    Optimal,
    /// 可接受质量（其他采样率 + 16bit）
    Acceptable,
    /// 较差质量（其他格式）
    Poor,
    /// 未知质量
    Unknown,
}

impl std::fmt::Display for AudioQuality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AudioQuality::Optimal => write!(f, "最佳"),
            AudioQuality::Acceptable => write!(f, "可接受"),
            AudioQuality::Poor => write!(f, "较差"),
            AudioQuality::Unknown => write!(f, "未知"),
        }
    }
}

impl AudioQuality {
    /// 根据原始音频规格评估质量。
    pub fn from_spec(spec: &RawAudioSpec) -> Self {
        match (spec.sample_rate, spec.channels, spec.bits_per_sample) {
            // 最佳质量：16kHz, 单声道, 16bit
            (16000, 1, Some(16)) => AudioQuality::Optimal,
            // 可接受质量：其他采样率但格式适合解码
            (sr, 1, Some(16)) if (8000..=48000).contains(&sr) => AudioQuality::Acceptable,
            // 较差质量：声道数不对或位深度不理想
            _ => AudioQuality::Poor,
        }
    }
}

/// 模式分析结果
#[derive(Debug, Clone)]
pub struct ModeAnalysisResult {
    /// 检测到的模式列表
    pub detected_modes: Vec<DetectedMode>,
    /// 总共可识别的模式数量
    pub total_recognizable_modes: usize,
    /// 总共可解码的模式数量  
    pub total_decodable_modes: usize,
}

/// 检测到的模式信息
#[derive(Debug, Clone)]
pub struct DetectedMode {
    /// SSTV模式
    pub mode: SstvMode,
    /// 检测类型
    pub detection_type: DetectionType,
    /// 检测置信度
    pub confidence: f32,
    /// 是否支持解码
    pub is_decodable: bool,
}

/// 检测类型
#[derive(Debug, Clone)]
pub enum DetectionType {
    /// 完整VIS码检测
    CompleteVis,
    /// 不完整VIS码检测
    IncompleteVis,
    /// 仅VIS码检测
    VisOnly,
    /// 同步脉冲推测
    SyncGuess,
}

impl ModeAnalysisResult {
    /// 打印模式分析报告
    pub fn print_analysis(&self) {
        println!("\n📊 SSTV模式识别分析报告:");
        
        if self.detected_modes.is_empty() {
            println!("   ❌ 未检测到任何SSTV信号");
            return;
        }
        
        println!("   ✅ 检测到 {} 个SSTV信号:", self.detected_modes.len());
        
        for (i, detected) in self.detected_modes.iter().enumerate() {
            let spec = detected.mode.get_spec();
            let support_icon = if detected.is_decodable { "✅" } else { "🔍" };
            let support_text = if detected.is_decodable { "支持解码" } else { "仅识别" };
            let detection_desc = match detected.detection_type {
                DetectionType::CompleteVis => "完整VIS",
                DetectionType::IncompleteVis => "不完整VIS", 
                DetectionType::VisOnly => "VIS码",
                DetectionType::SyncGuess => "同步推测",
            };
            
            println!("   {}. {} {:?} - {} (VIS码: {}, 置信度: {:.3})",
                    i + 1,
                    support_icon,
                    detected.mode,
                    support_text,
                    spec.vis_code,
                    detected.confidence);
            println!("      检测方式: {}, 图像尺寸: {}x{}", 
                    detection_desc,
                    spec.img_width, 
                    spec.img_height);
        }
        
        // 统计信息
        let decodable_count = self.detected_modes.iter().filter(|m| m.is_decodable).count();
        let recognition_only_count = self.detected_modes.len() - decodable_count;
        
        println!("\n   📈 识别统计:");
        println!("      - 可解码信号: {} 个", decodable_count);
        println!("      - 仅识别信号: {} 个", recognition_only_count);
        println!("      - 本解码器支持: {}/{} 种模式", 
                self.total_decodable_modes, 
                self.total_recognizable_modes);
        
        if recognition_only_count > 0 {
            println!("\n   💡 提示: 检测到不支持解码的SSTV模式，可以识别但无法输出图像");
        }
    }
}

impl std::fmt::Display for DetectionType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DetectionType::CompleteVis => write!(f, "完整VIS检测"),
            DetectionType::IncompleteVis => write!(f, "不完整VIS检测"),
            DetectionType::VisOnly => write!(f, "VIS码检测"),
            DetectionType::SyncGuess => write!(f, "同步脉冲推测"),
        }
    }
}

// === 默认实现 ===

impl Default for SstvStreamApi {
    fn default() -> Self {
        Self::new()
            .on_line_decoded(|line_num, _rgb_data| {
                println!("解码完成第{}行", line_num);
            })
            .build()
            .expect("默认配置应该总是有效的")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_stream_config_builder() {
        let config = StreamConfigBuilder::new()
            .sample_rate(44100)
            .buffer_size(16384)
            .enable_recording("test.wav")
            .on_line_decoded(|_line, _data| {})
            .build();
        
        assert!(config.is_ok());
        let api = config.unwrap();
        assert_eq!(api.config.sample_rate, 44100);
        assert_eq!(api.config.buffer_size, 16384);
        assert!(api.config.enable_recording);
    }

    #[test]
    fn test_stream_config_validation() {
        // 测试缺少必需回调函数的情况
        let config = StreamConfigBuilder::new()
            .sample_rate(16000)
            .build();
        
        assert!(config.is_err());
    }

    #[test]
    fn test_audio_quality_display() {
        assert_eq!(format!("{}", AudioQuality::Optimal), "最佳");
        assert_eq!(format!("{}", AudioQuality::Poor), "较差");
    }

    #[test]
    fn test_file_decode_result() {
        let result = FileDecodeResult {
            mode: SstvMode::MartinM1,
            image_path: PathBuf::from("test.png"),
            audio_quality: AudioQuality::Optimal,
            decode_time_ms: 1500,
            warnings: vec!["测试警告".to_string()],
        };
        
        assert_eq!(result.mode, SstvMode::MartinM1);
        assert_eq!(result.decode_time_ms, 1500);
        assert_eq!(result.warnings.len(), 1);
    }

    #[test]
    fn test_batch_decode_result_calculations() {
        let successful = vec![
            (PathBuf::from("file1.wav"), FileDecodeResult {
                mode: SstvMode::MartinM1,
                image_path: PathBuf::from("file1.png"),
                audio_quality: AudioQuality::Optimal,
                decode_time_ms: 1000,
                warnings: Vec::new(),
            }),
            (PathBuf::from("file2.wav"), FileDecodeResult {
                mode: SstvMode::Robot36,
                image_path: PathBuf::from("file2.png"),
                audio_quality: AudioQuality::Acceptable,
                decode_time_ms: 1500,
                warnings: Vec::new(),
            }),
        ];
        
        let failed = vec![
            (PathBuf::from("file3.wav"), "解码失败".to_string()),
        ];
        
        let result = BatchDecodeResult {
            successful,
            recognized: Vec::new(),
            failed,
            total_time_ms: 3000,
        };
        
        assert_eq!(result.success_rate(), 2.0 / 3.0);
        assert_eq!(result.average_decode_time_ms(), 1250);
    }

    #[test]
    fn test_warning_generation() {
        let warnings_optimal = SstvFileApi::generate_warnings(&AudioQuality::Optimal);
        assert!(warnings_optimal.is_empty());
        
        let warnings_poor = SstvFileApi::generate_warnings(&AudioQuality::Poor);
        assert!(!warnings_poor.is_empty());
        assert!(warnings_poor.len() >= 2);
    }

    #[test]
    fn test_output_filename_generation() {
        let input_path = Path::new("/test/input.wav");
        let output_path = SstvFileApi::generate_output_filename(input_path);
        
        assert_eq!(output_path.file_name().unwrap().to_str().unwrap(), "decoded_input.png");
        assert_eq!(output_path.parent().unwrap(), Path::new("/test"));
    }
}
