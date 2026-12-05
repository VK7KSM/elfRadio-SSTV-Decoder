//! 实时流式SSTV解码器
//!
//! 本模块提供实时音频流的SSTV解码功能，支持逐行解码和回调机制。
//! 设计用于处理连续的音频数据块，并在解码出每一行图像时触发回调。

use crate::audio::WavWriter;
use crate::error::{Result, SstvError};
use crate::sstv::SstvMode;
use std::path::{Path, PathBuf};
use crate::vis_detector::VisDetector;
use crate::sync_detector::SyncDetector;
use crate::mode_decoders::ModeDecoder;
use crate::events::SignalEvent;
use crate::unified_decoder::UnifiedSstvDecoder;
use std::time::Instant;
use image::RgbImage;
use crate::dsp_tools::Goertzel;
use std::collections::VecDeque;
use crate::mode_decoders::LineProcessingResult;

// 导入日志宏
use crate::{log_info, log_debug, log_error, log_warn};

/// 流解码器状态枚举
#[derive(Debug, Clone, PartialEq)]
pub enum StreamState {
    /// 等待音频输入
    Idle,
    /// 【状态重命名】等待SSTV信号活动
    ListeningForActivity,
    /// 【新增状态】已检测到活动，正在缓冲以进行模式识别
    BufferingForRecognition,
    /// 已检测到模式，正在定位第一个同步脉冲
    Synchronizing,
    /// 实时逐行解码
    DecodingRealtime,
    /// 解码完成，等待最终校正指令
    AwaitingCorrection,
    /// 最终校正完成，进入最终状态
    Finished,
    /// 错误状态
    Error(String),
}

/// 流解码状态信息
#[derive(Debug, Clone, PartialEq)]
pub enum StreamStatus {
    /// 准备就绪
    Ready,
    /// 【新增状态】检测到SSTV信号活动
    SignalActivityDetected,
    /// 正在检测信号
    DetectingSignal {
        buffer_samples: usize,
        buffer_duration_secs: f32,
    },
    /// 检测到SSTV模式
    ModeDetected(SstvMode),
    /// 解码进度
    DecodingProgress {
        current_line: u32,
        total_lines: u32,
        buffer_samples: usize,
        buffer_duration_secs: f32,
    },
    /// 解码完成, 附带最终（未校正）的图像
    DecodingComplete(RgbImage),
    /// 【新增】后端执行追溯性校正后，发送此事件通知前端替换指定行的内容
    LinesCorrected { corrected_lines: Vec<(u32, Vec<u8>)> },
    /// 最终校正完成
    CorrectionComplete(RgbImage),
    /// 【新增】识别完成（针对仅识别但不支持解码的模式）
    RecognitionComplete(SstvMode),
    /// 所有任务完成，可以安全关闭
    Finished,
    /// 错误状态
    Error(String),
}

/// 实时流式SSTV解码器
///
/// 这个解码器设计用于处理连续的音频数据流，支持：
/// - 实时逐行解码
/// - 回调机制通知解码进度
/// - 同步录音功能
/// - 自动SSTV模式检测
/// - 【新增】追溯性校正功能
pub struct StreamDecoder {
    // === 音频缓冲管理 ===
    /// 音频数据缓冲区
    audio_buffer: Vec<f32>,
    /// 缓冲区容量限制
    buffer_capacity: usize,
    
    /// 【新增】状态历史缓冲区，用于"追溯性校正"
    state_history: VecDeque<LineStateSnapshot>,

    // === 解码器状态 ===
    /// 当前解码器状态
    decoder_state: StreamState,
    /// 当前检测到的SSTV模式
    current_mode: Option<SstvMode>,
    /// 【新增】手动强制指定的SSTV模式
    forced_mode: Option<SstvMode>,
    /// 监听状态下的扫描偏移量
    listening_scan_offset: usize,
    /// 【新增】监听状态下的尝试次数
    listening_attempts: u32,
    /// 【新增】上次尝试监听的时间点
    last_attempt_time: Option<Instant>,
    /// 【新增】同步搜索的起始位置
    sync_search_start_position: usize,
    /// 【新增】VIS码搜索时向前回溯的毫秒数
    vis_search_preroll_ms: u32,

    // === 实时解码状态 ===
    mode_decoder: Option<ModeDecoder>,
    current_line: u32,
    last_sync_position: usize,
    /// 新增：用于标记是否需要使用锚点进行第一次解码
    is_anchoring: bool,

    // === 新增：信号活动检测器（哨兵） ===
    sentry_goertzel_1200: Goertzel,
    sentry_goertzel_1500: Goertzel,
    sentry_goertzel_1900: Goertzel,
    sentry_goertzel_2300: Goertzel,
    /// 【新增】哨兵检测到信号活动时的样本索引
    signal_activity_detected_at: Option<usize>,
    /// 【新增】在缓冲识别状态下，已尝试过的识别时长（秒）
    recognition_attempted_durations: Vec<u32>,
    /// 【新增】非破坏性指针：当中途识别或VIS码检测成功后，
    /// 此字段将记录SSTV信号在完整 `audio_buffer` 中的绝对起始样本索引。
    /// 这将替代破坏性的 `drain` 操作。
    decoding_start_offset: usize,
    
    // === 核心检测器 ===
    #[allow(dead_code)] // VIS检测功能预留，将在后续版本中实现
    vis_detector: VisDetector,
    #[allow(dead_code)] // 同步检测功能预留，将在后续版本中实现  
    sync_detector: SyncDetector,
    
    // === 回调机制 ===
    /// 行解码完成回调函数
    line_callback: Option<Box<dyn FnMut(u32, &[u8])>>,
    /// 状态变化回调函数
    status_callback: Option<Box<dyn FnMut(StreamStatus)>>,
    /// 进度更新回调函数
    progress_callback: Option<Box<dyn FnMut(f32)>>,
    
    // === 录音功能 ===
    /// WAV录音器 (在识别成功后创建)
    recorder: Option<WavWriter>,
    /// 录音文件路径
    recording_path: Option<PathBuf>,
    /// 录音功能是否启用
    recording_enabled: bool,
    
    // === 配置参数 ===
    /// 音频采样率
    sample_rate: u32,
    /// 音频块处理大小
    chunk_size: usize,
}

/// 音频处理结果
#[derive(Debug)]
pub struct ProcessResult {
    /// 本次处理的样本数量
    pub samples_processed: usize,
    /// 状态是否发生变化
    pub state_changed: bool,
    /// 本次解码完成的行号列表
    pub lines_decoded: Vec<u32>,
    /// 是否发生缓冲区溢出
    pub buffer_overflow: bool,
}

/// 状态转换枚举（内部使用）
#[derive(Debug)]
enum StateTransition {
    /// 保持当前状态
    Stay,
    /// 转换到新状态
    MoveTo(StreamState),
}

/// 【新增】用于"追溯性校正"的状态快照
#[derive(Clone)]
struct LineStateSnapshot {
    line_number: u32,
    /// 解码该行【之前】的飞轮状态快照
    flywheel_state: crate::mode_decoders::Flywheel,
}

impl StreamDecoder {
    /// 创建新的流解码器实例
    ///
    /// # 参数
    /// * `sample_rate` - 输入音频数据的采样率（由音频采集系统确定）
    ///
    /// # 说明
    /// 这个采样率参数告诉解码器输入音频数据的采样率，
    /// 不是用于验证，而是用于解码器内部的时序计算。
    pub fn new(sample_rate: u32) -> Self {
        // 计算合理的缓冲区大小（约30秒的音频数据）
        let buffer_capacity = (sample_rate as usize * 30).max(480000);
        // 【新增】哨兵检测窗口为1秒
        let sentry_window_samples = sample_rate as usize;
        
        Self {
            // 音频缓冲管理
            audio_buffer: Vec::with_capacity(buffer_capacity),
            buffer_capacity,
            
            // 【新增】初始化状态历史缓冲区
            state_history: VecDeque::with_capacity(10),

            // 解码器状态
            decoder_state: StreamState::Idle,
            current_mode: None,
            forced_mode: None,
            listening_scan_offset: 0,
            listening_attempts: 0,
            last_attempt_time: None,
            sync_search_start_position: 0,
            vis_search_preroll_ms: 0, // 默认500ms提前量

            // 实时解码状态
            mode_decoder: None,
            current_line: 0,
            last_sync_position: 0,
            is_anchoring: false,

            // === 新增：信号活动检测器（哨兵）初始化 ===
            sentry_goertzel_1200: Goertzel::new(sample_rate as f64, 1200.0, sentry_window_samples),
            sentry_goertzel_1500: Goertzel::new(sample_rate as f64, 1500.0, sentry_window_samples),
            sentry_goertzel_1900: Goertzel::new(sample_rate as f64, 1900.0, sentry_window_samples),
            sentry_goertzel_2300: Goertzel::new(sample_rate as f64, 2300.0, sentry_window_samples),
            signal_activity_detected_at: None,
            recognition_attempted_durations: Vec::new(),
            decoding_start_offset: 0, // 【新增】初始化指针

            // 核心检测器
            #[allow(dead_code)] // VIS检测功能预留，将在后续版本中实现
            vis_detector: VisDetector::new(sample_rate),
            #[allow(dead_code)] // 同步检测功能预留，将在后续版本中实现  
            sync_detector: SyncDetector::new(sample_rate),
            
            // 回调机制
            line_callback: None,
            status_callback: None,
            progress_callback: None,
            
            // 录音功能
            recorder: None,
            recording_path: None,
            recording_enabled: false,
            
            // 配置参数
            sample_rate,
            chunk_size: 4096, // 默认4K样本块大小
        }
    }
    
    /// 获取当前解码器状态
    pub fn get_current_state(&self) -> &StreamState {
        &self.decoder_state
    }
    
    /// 获取当前检测到的SSTV模式
    pub fn get_current_mode(&self) -> Option<SstvMode> {
        self.current_mode
    }
    
    /// 获取缓冲区使用率 (0.0-1.0)
    pub fn get_buffer_usage(&self) -> f32 {
        self.audio_buffer.len() as f32 / self.buffer_capacity as f32
    }
    
    /// 检查是否正在录音
    pub fn is_recording(&self) -> bool {
        self.recording_enabled && self.recorder.is_some()
    }
    
    /// 获取已处理的样本数量
    pub fn get_processed_samples(&self) -> usize {
        // 不再使用此字段，但保留API兼容性
        0
    }
    
    /// 获取解码器配置信息
    pub fn get_config(&self) -> StreamDecoderConfig {
        StreamDecoderConfig {
            sample_rate: self.sample_rate,
            buffer_capacity: self.buffer_capacity,
            chunk_size: self.chunk_size,
            recording_enabled: self.recording_enabled,
        }
    }
    
    /// 重置解码器到初始状态
    pub fn reset(&mut self) -> Result<()> {
        // 如果有正在进行的录音，先停止并保存它，避免文件损坏
        if self.recorder.is_some() {
            log_info!("[STREAM]", "重置前，停止并保存当前录音...");
            self.stop_recording()?;
        }

        self.audio_buffer.clear();
        self.decoder_state = StreamState::Idle;
        self.current_mode = None;
        self.forced_mode = None;
        self.listening_scan_offset = 0;
        self.listening_attempts = 0;
        self.last_attempt_time = None;
        self.sync_search_start_position = 0;
        // 【新增】重置新字段
        self.signal_activity_detected_at = None;
        self.recognition_attempted_durations.clear();
        
        self.trigger_status_callback(StreamStatus::Ready);
        println!("[STREAM] 解码器已完全重置");
        Ok(())
    }
    
    // === Builder模式配置方法 ===
    
    /// 设置行解码完成回调函数
    ///
    /// # 参数
    /// * `callback` - 当解码完成一行图像时调用的回调函数
    ///   - 参数1: 行号 (0-based)
    ///   - 参数2: RGB图像数据切片 (每3个字节表示一个像素的RGB值)
    ///
    /// # 示例
    /// ```rust
    /// let decoder = StreamDecoder::new(16000)
    ///     .with_line_callback(|line_num, rgb_data| {
    ///         println!("解码完成第{}行，数据长度: {}", line_num, rgb_data.len());
    ///         // 更新UI显示
    ///     });
    /// ```
    pub fn with_line_callback<F>(mut self, callback: F) -> Self 
    where 
        F: FnMut(u32, &[u8]) + 'static
    {
        self.line_callback = Some(Box::new(callback));
        self
    }
    
    /// 设置状态变化回调函数
    ///
    /// # 参数
    /// * `callback` - 当解码器状态发生变化时调用的回调函数
    ///
    /// # 示例
    /// ```rust
    /// let decoder = StreamDecoder::new(16000)
    ///     .with_status_callback(|status| {
    ///         println!("状态变化: {}", status);
    ///     });
    /// ```
    pub fn with_status_callback<F>(mut self, callback: F) -> Self 
    where 
        F: FnMut(StreamStatus) + 'static
    {
        self.status_callback = Some(Box::new(callback));
        self
    }
    
    /// 设置解码进度回调函数
    ///
    /// # 参数
    /// * `callback` - 当解码进度更新时调用的回调函数
    ///   - 参数: 进度百分比 (0.0-1.0)
    ///
    /// # 示例
    /// ```rust
    /// let decoder = StreamDecoder::new(16000)
    ///     .with_progress_callback(|progress| {
    ///         println!("解码进度: {:.1}%", progress * 100.0);
    ///     });
    /// ```
    pub fn with_progress_callback<F>(mut self, callback: F) -> Self 
    where 
        F: FnMut(f32) + 'static
    {
        self.progress_callback = Some(Box::new(callback));
        self
    }
    
    /// 【新增】设置初始的强制SSTV模式（构建器部分）
    #[allow(dead_code)]
    pub fn with_forced_mode(mut self, mode: Option<SstvMode>) -> Self {
        self.forced_mode = mode;
        self
    }
    
    /// 启用录音功能并设置输出文件路径
    ///
    /// # 参数
    /// * `output_path` - WAV录音文件的输出路径
    ///
    /// # 返回
    /// * `Ok(Self)` - 录音功能启用成功
    /// * `Err(SstvError)` - 文件创建失败或路径无效
    ///
    /// # 示例
    /// ```rust
    /// let decoder = StreamDecoder::new(16000)
    ///     .with_recording(Path::new("recorded_audio.wav"))?;
    /// ```
    pub fn with_recording<P: AsRef<Path>>(mut self, output_path: P) -> Result<Self> {
        self.recording_path = Some(output_path.as_ref().to_path_buf());
        self.recording_enabled = true;
        
        println!("[STREAM] 录音功能已配置，将在识别成功后启动。输出文件: {:?}", output_path.as_ref());
        Ok(self)
    }
    
    /// 设置自定义缓冲区大小
    ///
    /// # 参数
    /// * `size` - 缓冲区大小（样本数量）
    ///
    /// # 注意
    /// 缓冲区大小会影响内存使用和解码延迟：
    /// - 较大的缓冲区：更稳定，但延迟较高
    /// - 较小的缓冲区：延迟较低，但可能不稳定
    /// 建议大小：sample_rate * 1 到 sample_rate * 3
    ///
    /// # 示例
    /// ```rust
    /// let decoder = StreamDecoder::new(16000)
    ///     .with_buffer_size(32768); // 2秒的16kHz音频
    /// ```
    pub fn with_buffer_size(mut self, size: usize) -> Self {
        // 设置最小缓冲区大小，确保至少能容纳1秒的音频数据
        let min_size = self.sample_rate as usize;
        let actual_size = size.max(min_size);
        
        if actual_size != size {
            println!("[STREAM] 缓冲区大小已调整: {} -> {} (最小值限制)", size, actual_size);
        }
        
        self.buffer_capacity = actual_size;
        
        // 重新分配缓冲区以匹配新的容量
        self.audio_buffer.clear();
        self.audio_buffer.reserve(actual_size);
        
        self
    }
    
    /// 设置音频块处理大小
    ///
    /// # 参数
    /// * `size` - 每次处理的音频块大小（样本数量）
    ///
    /// # 说明
    /// 这个参数影响处理的粒度，较小的值提供更快的响应，
    /// 但可能增加处理开销。推荐值：1024-8192
    pub fn with_chunk_size(mut self, size: usize) -> Self {
        // 设置合理的块大小范围
        let chunk_size = size.clamp(512, 16384);
        
        if chunk_size != size {
            println!("[STREAM] 块大小已调整: {} -> {} (范围限制)", size, chunk_size);
        }
        
        self.chunk_size = chunk_size;
        self
    }
    
    /// 【新增】在运行时设置或清除强制解码模式
    pub fn set_forced_mode(&mut self, mode: Option<SstvMode>) {
        // 仅当模式实际发生变化时才执行操作
        if self.forced_mode == mode {
            return;
        }

        log_info!("[STREAM-API]", "手动模式从 {:?} 切换到 {:?}", self.forced_mode, mode);
        self.forced_mode = mode;

        // 【关键修复】如果解码器正在同步或解码中，切换模式需要重置状态以重新同步
        let should_reset_state = matches!(self.decoder_state, StreamState::Synchronizing | StreamState::DecodingRealtime);

        if should_reset_state {
            log_info!("[STREAM-API]", "检测到在活动状态下切换模式，将重置解码流程以应用新模式: {:?}", self.forced_mode);
            
            // 重置解码器相关的状态
            self.mode_decoder = None;
            self.current_mode = None; // 清除旧的活动模式
            self.current_line = 0;
            self.last_sync_position = 0;
            self.is_anchoring = false;
            self.sync_search_start_position = 0; // 手动模式应从头开始搜索
            
            // 切换回Listening状态，让状态机在下一个周期重新开始识别/同步流程
            self.decoder_state = StreamState::ListeningForActivity;
            
            // 确保立即触发一次评估，而不是等待定时器
            self.last_attempt_time = None; 
            
            // 通过回调通知UI状态变化
            self.notify_state_change();
        } else if self.decoder_state == StreamState::ListeningForActivity {
            // 如果当前已经在监听，只需确保它能立即重新评估即可
            self.last_attempt_time = None;
        }
    }
    
    // === 控制和查询方法 ===
    
    /// 停止录音并关闭录音文件
    ///
    /// # 返回
    /// * `Ok(())` - 录音停止成功
    /// * `Err(SstvError)` - 文件写入错误
    pub fn stop_recording(&mut self) -> Result<()> {
        if let Some(mut recorder) = self.recorder.take() {
            recorder.finalize()
                .map_err(|e| SstvError::IoError(format!("录音文件写入失败: {}", e)))?;
            println!("[STREAM] 录音已停止并保存");
        }
        // self.recording_enabled = false; // 保持启用状态，以便下一次解码可以再次录音
        Ok(())
    }
    
    /// 暂停解码处理
    ///
    /// 注意：这只是设置内部标志，实际的暂停逻辑将在process_audio_chunk中实现
    pub fn pause(&mut self) {
        // 可以添加暂停标志，在process_audio_chunk中检查
        println!("[STREAM] 解码器已暂停");
    }
    
    /// 恢复解码处理
    pub fn resume(&mut self) {
        // 可以清除暂停标志
        println!("[STREAM] 解码器已恢复");
    }
    
    /// 检查解码器是否已配置完成并准备处理音频
    pub fn is_ready(&self) -> bool {
        // 基本检查：至少需要设置行回调函数才能正常工作
        self.line_callback.is_some()
    }
    
    /// 获取录音文件路径（如果启用了录音）
    pub fn get_recording_path(&self) -> Option<String> {
        // 这里可以在后续实现中返回实际的文件路径
        if self.is_recording() {
            Some("录音中".to_string())
        } else {
            None
        }
    }

    // === 核心音频处理方法 ===
    
    /// 处理一个音频块（核心方法）
    ///
    /// # 参数
    /// * `chunk` - 输入的音频数据块（f32样本数组）
    ///
    /// # 返回
    /// * `Ok(ProcessResult)` - 处理结果，包含状态变化信息
    /// * `Err(SstvError)` - 处理过程中发生的错误
    ///
    /// # 说明
    /// 这是流解码器的核心方法，负责：
    /// - 管理音频缓冲区
    /// - 驱动状态机
    /// - 触发相应的回调函数
    /// - 处理录音功能
    pub fn process_audio_chunk(&mut self, chunk: &[f32]) -> Result<ProcessResult> {
        if chunk.is_empty() {
            return Ok(ProcessResult {
                samples_processed: 0,
                state_changed: false,
                lines_decoded: Vec::new(),
                buffer_overflow: false,
            });
        }

        let initial_state = self.decoder_state.clone();
        let mut result = ProcessResult {
            samples_processed: chunk.len(),
            state_changed: false,
            lines_decoded: Vec::new(),
            buffer_overflow: false,
        };

        // 1. 如果录音已启动，持续写入新数据块
        if let Some(ref mut recorder) = self.recorder {
            let i16_samples: Vec<i16> = chunk.iter()
                .map(|&sample| (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
                .collect();
            if let Err(e) = recorder.write_samples(&i16_samples) {
                log_error!("[STREAM-REC]", "录音写入失败: {}，停止录音。", e);
                // 录音失败不影响解码，但需要停止后续录音尝试
                self.recorder = None;
                self.recording_enabled = false;
            }
        }

        // 2. 音频缓冲区管理
        result.buffer_overflow = self.append_to_buffer(chunk);

        // 3. 状态机驱动处理
        match self.process_state_machine() {
            Ok(lines) => {
                result.lines_decoded = lines;
            },
            Err(e) => {
                let error_msg = format!("状态机处理失败: {}", e);
                self.decoder_state = StreamState::Error(error_msg.clone());
                self.trigger_status_callback(StreamStatus::Error(error_msg));
            }
        }

        // 4. 检测状态变化
        result.state_changed = initial_state != self.decoder_state;
        if result.state_changed {
            println!("[STREAM] 状态变化: {:?} -> {:?}", initial_state, self.decoder_state);
            self.notify_state_change();
        }

        Ok(result)
    }

    // === 私有辅助方法 ===

    #[allow(dead_code)] // 该函数的功能已内联到新的录音流程中
    /// 处理录音功能
    fn handle_recording(&mut self, chunk: &[f32]) -> Result<()> {
        if self.recording_enabled {
            if let Some(ref mut recorder) = self.recorder {
                // 将f32样本转换为i16样本
                let i16_samples: Vec<i16> = chunk.iter()
                    .map(|&sample| (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
                    .collect();
                
                recorder.write_samples(&i16_samples)
                    .map_err(|e| SstvError::IoError(format!("录音写入失败: {}", e)))?;
            }
        }
        Ok(())
    }

    /// 将音频块追加到缓冲区
    /// 返回是否发生溢出
    fn append_to_buffer(&mut self, chunk: &[f32]) -> bool {
        self.audio_buffer.extend_from_slice(chunk);
        
        // 关键修复：仅在"监听"及"识别"状态下，且缓冲区超过最大容量时，才滚动移除旧数据。
        let should_roll = matches!(self.decoder_state, StreamState::ListeningForActivity | StreamState::BufferingForRecognition);
        if should_roll && self.audio_buffer.len() > self.buffer_capacity {
            let samples_to_remove = self.audio_buffer.len() - self.buffer_capacity;
            self.audio_buffer.drain(0..samples_to_remove);
            log_debug!("[STREAM-BUFFER]", "识别缓冲区已滚动，移除旧数据 {} 样本", samples_to_remove);
            
            // 【关键修复】如果信号检测点被移除，需要将其重置
            if let Some(detection_point) = self.signal_activity_detected_at {
                if detection_point < samples_to_remove {
                    self.signal_activity_detected_at = None;
                } else {
                    self.signal_activity_detected_at = Some(detection_point - samples_to_remove);
                }
            }
            
            // 【关键修复】同步调整所有绝对位置书签
            self.sync_search_start_position = self.sync_search_start_position.saturating_sub(samples_to_remove);

            return true;
        }
        
        false
    }

    /// 状态机驱动处理
    fn process_state_machine(&mut self) -> Result<Vec<u32>> {
        let transition = match self.decoder_state {
            StreamState::Idle => {
                // 【关键修复】如果当前是空闲状态，并且已经收到了音频数据，则立即切换到监听状态
                if !self.audio_buffer.is_empty() {
                    StateTransition::MoveTo(StreamState::ListeningForActivity)
                } else {
                    StateTransition::Stay
                }
            },
            StreamState::ListeningForActivity => {
                self.process_listening_for_activity_state()?
            },
            StreamState::BufferingForRecognition => {
                self.process_buffering_for_recognition_state()?
            },
            StreamState::Synchronizing => {
                self.process_synchronizing_state()?
            },
            StreamState::DecodingRealtime => {
                let decoded_lines = self.process_decoding_realtime_state()?;
                if !decoded_lines.is_empty() {
                    // 如果成功解码，立即返回行数据
                    return Ok(decoded_lines); 
                }
                // 没有解码出新行，但也没有错误，保持当前状态
                StateTransition::Stay
            },
            StreamState::AwaitingCorrection => {
                // 在等待校正状态下，不进行任何处理，等待外部指令
                StateTransition::Stay
            },
            StreamState::Finished => {
                // 在已完成状态下，不进行任何处理，等待外部指令
                StateTransition::Stay
            },
            StreamState::Error(_) => {
                // 错误状态下，不进行任何处理
                StateTransition::Stay
            }
        };

        // 应用状态转换
        match transition {
            StateTransition::Stay => Ok(Vec::new()),
            StateTransition::MoveTo(new_state) => {
                log_info!("[STREAM]", "状态变化: {:?} -> {:?}", self.decoder_state, new_state);
                self.decoder_state = new_state;
                self.notify_state_change();
                Ok(Vec::new())
            },
        }
    }

    /// 【重命名并重构】监听信号活动的状态处理 (哨兵)
    fn process_listening_for_activity_state(&mut self) -> Result<StateTransition> {
        // --- 第一优先级：检查是否设置了手动模式 ---
        if let Some(forced_mode) = self.forced_mode {
            log_info!("[STREAM-LISTEN]", "检测到手动模式: {:?}. 切换到同步状态...", forced_mode);
            self.current_mode = Some(forced_mode);
            self.sync_search_start_position = 0; // 手动模式应从头开始搜索
            return Ok(StateTransition::MoveTo(StreamState::Synchronizing));
        }

        // --- 第二优先级：信号活动检测 (哨兵) ---
        // 至少需要1秒的数据才能运行哨兵
        let sentry_window_size = self.sample_rate as usize;
        if self.audio_buffer.len() < sentry_window_size {
            return Ok(StateTransition::Stay);
        }

        // 避免过于频繁的检测
        if let Some(last_time) = self.last_attempt_time {
            if last_time.elapsed() < std::time::Duration::from_secs(1) {
                return Ok(StateTransition::Stay); 
            }
        }
        self.last_attempt_time = Some(Instant::now());
        
        // 向前端报告我们正在做什么
        self.trigger_status_callback(StreamStatus::DetectingSignal {
            buffer_samples: self.audio_buffer.len(),
            buffer_duration_secs: self.get_buffer_duration_secs(),
        });
        
        // 运行哨兵
        if self.detect_signal_activity() {
            log_info!("[STREAM-SENTRY]", "✅ 检测到SSTV信号活动！");
            
            // 记录信号活动在缓冲区中的绝对位置（取检测窗口的起始点）
            self.signal_activity_detected_at = Some(self.audio_buffer.len() - sentry_window_size);
            self.recognition_attempted_durations.clear(); // 清空上次的识别尝试记录
            
            // 重置计时器，用于`BufferingForRecognition`状态的超时
            self.last_attempt_time = Some(Instant::now());

            self.trigger_status_callback(StreamStatus::SignalActivityDetected);
            return Ok(StateTransition::MoveTo(StreamState::BufferingForRecognition));
        }
        
        Ok(StateTransition::Stay)
    }

    /// 【新增】在缓冲中识别模式的状态处理
    fn process_buffering_for_recognition_state(&mut self) -> Result<StateTransition> {
        let detection_point = match self.signal_activity_detected_at {
            Some(point) => point,
            None => {
                log_warn!("[STREAM-RECOG]", "信号检测点丢失（可能因缓冲区滚动），退回到监听状态。");
                return Ok(StateTransition::MoveTo(StreamState::ListeningForActivity));
            }
        };

        // 安全检查：如果检测点因某种原因变得无效，则重置
        if detection_point >= self.audio_buffer.len() {
            log_warn!("[STREAM-RECOG]", "信号检测点无效，退回到监听状态。");
            self.signal_activity_detected_at = None;
            return Ok(StateTransition::MoveTo(StreamState::ListeningForActivity));
        }

        // 超时机制：如果在此状态停留超过7秒仍未成功，则放弃
        if let Some(entry_time) = self.last_attempt_time {
            if entry_time.elapsed() > std::time::Duration::from_secs(7) {
                log_warn!("[STREAM-RECOG]", "识别模式超时（7秒），退回到监听状态。");
                self.signal_activity_detected_at = None;
                return Ok(StateTransition::MoveTo(StreamState::ListeningForActivity));
            }
        }
        
        // --- 分级诊断开始 ---
        let search_buffer = &self.audio_buffer[detection_point..];

        // --- 第一优先级：VIS码即时检测 ---
        // 【关键修改】为VIS检测创建一个带"提前量"的专属缓冲区，以补偿哨兵检测的延迟
        let preroll_samples = (self.sample_rate as f64 * (self.vis_search_preroll_ms as f64 / 1000.0)).round() as usize;
        let vis_search_start_pos = detection_point.saturating_sub(preroll_samples);
        let vis_search_buffer = &self.audio_buffer[vis_search_start_pos..];

        // 使用新的 vis_search_buffer 的长度来判断是否足够
        if vis_search_buffer.len() >= (self.sample_rate as f64 * 1.5) as usize {
            log_info!("[STREAM-RECOG-VIS]", "尝试VIS码检测(含 {}ms 提前量)，搜索缓冲区长度: {} 样本 ({:.2}s)", self.vis_search_preroll_ms, vis_search_buffer.len(), vis_search_buffer.len() as f32 / self.sample_rate as f32);
            match self.vis_detector.detect_all_vis_events(vis_search_buffer) {
                Ok(events) => {
                    if let Some(SignalEvent::CompleteVisCodeDetected { mode, end_position, .. }) = events.first() {
                        // 【关键修改】将相对位置转换为绝对位置时，要使用 vis_search_start_pos 作为基准
                        let absolute_end_position = vis_search_start_pos + *end_position;
                        log_info!("[STREAM-RECOG]", "✅ VIS码优先识别成功: {:?}. 切换到同步状态...", mode);
                        self.current_mode = Some(*mode);
                        self.sync_search_start_position = absolute_end_position;
                        return Ok(StateTransition::MoveTo(StreamState::Synchronizing));
                    } else if !events.is_empty() {
                        log_info!("[STREAM-RECOG-VIS]", "VIS检测器返回了不完整的事件: {:?}", events);
                    } else {
                        log_debug!("[STREAM-RECOG-VIS]", "VIS检测未找到任何完整事件。");
                    }
                },
                Err(e) => {
                    log_warn!("[STREAM-RECOG-VIS]", "VIS检测器返回错误: {:?}，将回退到中途识别。", e);
                }
            }
        } else {
            // 【日志调整】使用新的缓冲区长度信息
            log_debug!("[STREAM-RECOG-VIS]", "带提前量的缓冲区不足 ({:.2}s)，跳过VIS码检测。", vis_search_buffer.len() as f32 / self.sample_rate as f32);
        }

        // --- 第二优先级：中途识别 (仅在VIS失败后执行) ---
        let duration_since_detection = search_buffer.len() as f32 / self.sample_rate as f32;
        let mut stage_to_attempt: Option<u32> = None;

        if duration_since_detection >= 3.0 && !self.recognition_attempted_durations.contains(&3) {
            stage_to_attempt = Some(3);
        } else if duration_since_detection >= 5.0 && !self.recognition_attempted_durations.contains(&5) {
            stage_to_attempt = Some(5);
        } else if duration_since_detection > 5.0 {
            if let Some(last_check_time) = self.last_attempt_time {
                 if last_check_time.elapsed() < std::time::Duration::from_secs(1) {
                    return Ok(StateTransition::Stay);
                }
            }
            stage_to_attempt = Some(5);
        }
        
        if let Some(stage_duration_s) = stage_to_attempt {
            log_info!("[STREAM-RECOG]", "缓冲区达到 {:.2} 秒 (VIS失败)，开始尝试 {} 秒中途识别...", duration_since_detection, stage_duration_s);
            
            // 【关键修复】将记录逻辑移出if块，确保每次尝试都会被记录
            if stage_duration_s <= 5 && !self.recognition_attempted_durations.contains(&stage_duration_s) {
                self.recognition_attempted_durations.push(stage_duration_s);
            }
            // 滚动识别不需要计时器，它由新数据块驱动，但这里保留以控制频率
            // self.last_attempt_time = Some(Instant::now());

            // 【关键】确保传递给解码器的数据切片不超过所选阶段的长度
            // 注意：这里我们使用 search_buffer，而不是整个 audio_buffer
            let samples_to_check = (self.sample_rate as u32 * stage_duration_s) as usize;
            let end_pos = search_buffer.len();
            let start_pos = end_pos.saturating_sub(samples_to_check);

            let buffer_to_check = &search_buffer[start_pos..end_pos];
            let mut temp_unified_decoder = UnifiedSstvDecoder::new(buffer_to_check, self.sample_rate)?;

            match temp_unified_decoder.identify_mode_and_initial_sync_params() {
                Ok((identified_mode, relative_start_pos, precise_duration)) => {
                    log_info!("[STREAM-RECOG]", "✅ 中途识别成功: {:?}.", identified_mode);
                    
                    if !identified_mode.is_decodable() {
                        log_warn!("[STREAM-RECOG]", "识别到不支持解码的模式: {:?}. 将报告结果并停止。", identified_mode);
                        
                        self.current_mode = Some(identified_mode);
                        self.trigger_status_callback(StreamStatus::RecognitionComplete(identified_mode));
                        
                        // 停止录音，但不最终化图像（因为没有图像）
                        self.stop_recording()?;
                        
                        // 移动到等待状态，这会停止所有进一步的处理，等待用户重置
                        return Ok(StateTransition::MoveTo(StreamState::AwaitingCorrection));
                    }

                    // 【关键】将相对起始位置转换为绝对位置
                    let absolute_start_pos = detection_point + start_pos + relative_start_pos;
                    return self.transition_to_decoding(identified_mode, absolute_start_pos, precise_duration);
                },
                Err(_) => {
                    log_info!("[STREAM-RECOG]", "在 {} 秒时中途识别失败，等待更多数据...", stage_duration_s);
                }
            }
        }

        Ok(StateTransition::Stay)
    }

    /// 【新增】信号活动检测器（哨兵）的实现
    fn detect_signal_activity(&mut self) -> bool {
        let sentry_window_size = self.sample_rate as usize;
        let window = &self.audio_buffer[self.audio_buffer.len() - sentry_window_size..];

        // 为每个频率运行Goertzel
        self.sentry_goertzel_1200.reset();
        self.sentry_goertzel_1500.reset();
        self.sentry_goertzel_1900.reset();
        self.sentry_goertzel_2300.reset();

        for &sample in window {
            self.sentry_goertzel_1200.process_sample(sample);
            self.sentry_goertzel_1500.process_sample(sample);
            self.sentry_goertzel_1900.process_sample(sample);
            self.sentry_goertzel_2300.process_sample(sample);
        }

        let mag1200 = self.sentry_goertzel_1200.get_magnitude_squared();
        let mag1500 = self.sentry_goertzel_1500.get_magnitude_squared();
        let mag1900 = self.sentry_goertzel_1900.get_magnitude_squared();
        let mag2300 = self.sentry_goertzel_2300.get_magnitude_squared();

        // 定义一个合理的能量阈值，以避免被背景噪声误触发
        const ENERGY_THRESHOLD: f64 = 1.0; 

        mag1200 > ENERGY_THRESHOLD || mag1500 > ENERGY_THRESHOLD || mag1900 > ENERGY_THRESHOLD || mag2300 > ENERGY_THRESHOLD
    }

    /// 【废弃】旧的监听状态处理函数
    #[allow(dead_code)]
    fn process_listening_state(&mut self) -> Result<StateTransition> {
        // --- 第一步：检查是否设置了手动模式 ---
        if let Some(forced_mode) = self.forced_mode {
            // 如果模式已被强制指定，我们的任务就从"识别模式"简化为"寻找该模式的第一个同步脉冲"。
            // 这个任务正是 Synchronizing 状态的职责。
            log_info!("[STREAM-LISTEN]", "检测到手动模式: {:?}. 切换到同步状态...", forced_mode);
            self.current_mode = Some(forced_mode);
            // 注意：这里不初始化ModeDecoder，将此任务留给Synchronizing状态，
            // 因为它需要找到第一个同步点来初始化飞轮。
            return Ok(StateTransition::MoveTo(StreamState::Synchronizing));
        }

        if let Some(last_time) = self.last_attempt_time {
            if last_time.elapsed() < std::time::Duration::from_secs(1) {
                return Ok(StateTransition::Stay); 
            }
        }
        
        self.last_attempt_time = Some(Instant::now());
        
        // 【关键修复】在每次识别尝试时，都向前端发送最新的缓冲区状态
        self.trigger_status_callback(StreamStatus::DetectingSignal {
            buffer_samples: self.audio_buffer.len(),
            buffer_duration_secs: self.get_buffer_duration_secs(),
        });
        
        log_info!("[STREAM-LISTEN]", "进行SSTV信号识别尝试... 缓冲区已用: {:.1}%", self.get_buffer_usage() * 100.0);

        let min_buffer_for_midstream = (self.sample_rate as f64 * 1.5).round() as usize;
        if self.audio_buffer.len() < min_buffer_for_midstream {
            return Ok(StateTransition::Stay); // 等待更多数据
        }

        log_info!("[STREAM]", "VIS未检测到，缓冲区数据充足，启动[时序+结构]中途解码引擎。");

        // --- 关键修复：实现增量识别，而不是每次都从头扫描 ---
        // 1. 只对上次扫描结束后的新数据进行识别
        let search_buffer = &self.audio_buffer[self.listening_scan_offset..];
        
        // 2. 准备更新扫描偏移量，为下一次识别做准备
        // 保留一小部分重叠区域（例如1秒），以处理跨越块边界的信号
        let overlap_samples = self.sample_rate as usize; 
        let next_scan_offset = self.audio_buffer.len().saturating_sub(overlap_samples);

        // --- 开始集成 UnifiedSstvDecoder 的两阶段中途解码逻辑 ---
        
        // 创建一个临时的 UnifiedSstvDecoder 实例，作用于新的搜索缓冲区
        let mut temp_unified_decoder = UnifiedSstvDecoder::new(search_buffer, self.sample_rate)?;

        // 阶段 1: 快速识别 (8行扫描 + 结构验证)，确定模式
        match temp_unified_decoder.identify_mode_and_initial_sync_params() {
            Ok((identified_mode, start_pos, precise_duration)) => {
                log_info!("[STREAM]", "✅ 阶段1(快速识别)成功: {:?}.", identified_mode);

                // 检查模式是否可解码
                if !identified_mode.is_decodable() {
                    log_warn!("[STREAM]", "中途解码识别模式: {:?}，但该模式当前不支持解码。继续监听...", identified_mode);
                    // 【关键修复】识别到不支持的模式时，不应重置缓冲区或监听状态，只需继续等待下一个有效的信号。
                    self.listening_scan_offset = next_scan_offset;
                    return Ok(StateTransition::Stay);
                }

                // 阶段 2: 精确同步 (仅对非Martin模式)
                // 【关键修复】在完整的缓冲区上进行精确同步，以获得最可靠的结果
                let (final_precise_duration, final_start_pos) = if matches!(identified_mode, SstvMode::MartinM1 | SstvMode::MartinM2 | SstvMode::MartinM3 | SstvMode::MartinM4) {
                    log_info!("[STREAM]", "Martin模式跳过阶段2，直接使用阶段1的精确结果。");
                    (precise_duration, start_pos + self.listening_scan_offset)
                } else {
                    log_info!("[STREAM]", "进入阶段2(精确同步)...");
                    let mut final_sync_decoder = UnifiedSstvDecoder::new(&self.audio_buffer, self.sample_rate)?;
                    let spec = identified_mode.get_spec();
                    let theoretical_line_duration_samples = (spec.line_time / 1000.0 * self.sample_rate as f64).round() as usize;
                    let pulse_duration_samples = (spec.sync_time / 1000.0 * self.sample_rate as f64).round() as usize;

                    match final_sync_decoder.find_sync_point_robust(
                        0, 15,
                        theoretical_line_duration_samples,
                        pulse_duration_samples,
                        None,
                        matches!(identified_mode, SstvMode::Robot72),
                    ) {
                        Ok((precise_duration_stage2, start_pos_stage2, _inliers)) => {
                            log_info!("[STREAM]", "🎯 阶段2(精确同步)完成. 精确行长: {:.2}ms, 起始位置: {}",
                                     precise_duration_stage2 / self.sample_rate as f64 * 1000.0, start_pos_stage2);
                            (precise_duration_stage2, start_pos_stage2)
                        },
                        Err(e) => {
                            log_error!("[STREAM]", "阶段2(精确同步)失败 (模式: {:?}): {:?}. 等待更多音频数据...", identified_mode, e);
                            self.listening_scan_offset = next_scan_offset;
                            return Ok(StateTransition::Stay);
                        }
                    }
                };
                
                // --- 识别成功，执行"原子化切换" ---
                self.transition_to_decoding(identified_mode, final_start_pos, final_precise_duration)
                            },
                            Err(e) => {
                log_warn!("[STREAM]", "中途解码识别失败: {:?}. 等待更多音频数据后重试...", e);
                self.listening_scan_offset = next_scan_offset;
                Ok(StateTransition::Stay)
            }
        }
    }

    /// 新增：同步状态处理
    fn process_synchronizing_state(&mut self) -> Result<StateTransition> {
        let mode = self.current_mode.ok_or_else(|| SstvError::InvalidDecoderState {
            current_state: "Synchronizing".to_string(),
            expected_operation: "current_mode should be Some".to_string(),
        })?;
    
        // 需要足够的数据来进行鲁棒的同步点搜索（例如，至少10行）
        let spec = mode.get_spec();
        let line_duration_samples = (spec.line_time / 1000.0 * self.sample_rate as f64).round() as usize;
        let min_buffer_len_for_sync = line_duration_samples * 10;
    
        // 关键修复：确保在搜索起始点之后有足够的数据
        if self.audio_buffer.len() < self.sync_search_start_position + min_buffer_len_for_sync {
            log_debug!("[STREAM-SYNC]", "等待更多数据进行同步... (需要 {} 样本在 {} 之后, 当前总计 {})",
                       min_buffer_len_for_sync, self.sync_search_start_position, self.audio_buffer.len());
            return Ok(StateTransition::Stay);
        }
        
        log_info!("[STREAM-SYNC]", "缓冲区足够，开始为模式 {:?} 在样本 {} 之后搜索稳定同步点...", mode, self.sync_search_start_position);
    
        // 从指定的起始点开始搜索
        let search_buffer = &self.audio_buffer[self.sync_search_start_position..];
        let mut temp_unified_decoder = UnifiedSstvDecoder::new(search_buffer, self.sample_rate)?;
        let theoretical_line_duration_samples = (spec.line_time / 1000.0 * self.sample_rate as f64).round() as usize;
        let pulse_duration_samples = (spec.sync_time / 1000.0 * self.sample_rate as f64).round() as usize;
        
        // 在切片上搜索，所以起始搜索位置是0
        match temp_unified_decoder.find_sync_point_robust(
            0, 15,
            theoretical_line_duration_samples,
            pulse_duration_samples,
            None,
            matches!(mode, SstvMode::Robot72),
        ) {
            Ok((precise_duration, relative_start_pos, _inliers)) => {
                // 将相对位置转换为绝对位置
                let absolute_start_pos = self.sync_search_start_position + relative_start_pos;
                log_info!("[STREAM-SYNC]", "✅ 同步点锁定！精确行长: {:.2}ms, 绝对起始位置: {}",
                         precise_duration / self.sample_rate as f64 * 1000.0, absolute_start_pos);
                
                self.transition_to_decoding(mode, absolute_start_pos, precise_duration)
            }
            Err(e) => {
                // 关键修复：不耗尽缓冲区，而是向前移动搜索点以避免卡住
                log_warn!("[STREAM-SYNC]", "搜索同步点失败: {:?}. 将跳过1秒数据并重试...", e);
                self.sync_search_start_position += self.sample_rate as usize;

                if self.sync_search_start_position >= self.audio_buffer.len() {
                    log_warn!("[STREAM-SYNC]", "同步搜索已越过缓冲区末尾，返回监听状态。");
                    self.signal_activity_detected_at = None; // 清理相关状态
                    return Ok(StateTransition::MoveTo(StreamState::ListeningForActivity));
                }
                log_info!("[STREAM-SYNC]", "同步搜索起始点已前移至 {}", self.sync_search_start_position);
                Ok(StateTransition::Stay)
            }
        }
    }

    /// 实时逐行解码处理
    fn process_decoding_realtime_state(&mut self) -> Result<Vec<u32>> {
        let mut decoded_lines = Vec::new();
        
        let mode = self.current_mode.ok_or(SstvError::InvalidDecoderState {
            current_state: "DecodingRealtime".to_string(),
            expected_operation: "current_mode should be Some".to_string(),
        })?;
        let spec = mode.get_spec();
        let total_lines = spec.num_lines;
                            
        // 【核心修复】移除函数顶部的可变借用，以避免生命周期过长导致的冲突
        // let mode_decoder = self.mode_decoder.as_mut().unwrap();

        // 循环解码，直到缓冲区数据不足以处理下一行
        loop {
            if self.current_line >= total_lines {
                log_info!("[STREAM]", "解码完成所有 {} 行，进入等待校正状态", total_lines);
                self.finalize_decoding()?;
                break;
            }
            // PD120模式特殊处理：跳过奇数行，因为它们与偶数行一起解码
            if spec.mode == SstvMode::Pd120 && self.current_line % 2 != 0 {
                self.current_line += 1;
                continue;
            }
            // 【需求4.1 & 核心修复】在独立的、短暂的生命周期内保存快照
            if let Some(flywheel) = self.mode_decoder.as_mut().unwrap().flywheel.clone() {
                // 只有当历史记录的最新行号与当前行号不同时才添加，避免重复添加
                if self.state_history.back().map_or(true, |s| s.line_number != self.current_line) {
                    let snapshot = LineStateSnapshot {
                        line_number: self.current_line,
                        flywheel_state: flywheel,
                    };
                    self.state_history.push_back(snapshot);
                    // 保持历史记录长度
                    if self.state_history.len() > 10 {
                        self.state_history.pop_front();
                    }
                }
            }

            // 关键逻辑：区分第一次锚定和后续的飞轮预测
            let anchor_pos = if self.is_anchoring {
                self.is_anchoring = false; // 消耗锚定标志，只用一次
                Some(self.last_sync_position)
            } else {
                None
            };
            
            // 【核心修复】在独立的、短暂的生命周期内获取解码结果
            let line_result = {
                let mode_decoder = self.mode_decoder.as_mut().unwrap();
                mode_decoder.process_line(&self.audio_buffer, self.current_line as usize, anchor_pos)
            };

            match line_result {
                LineProcessingResult::Success { start_pos: decoding_start_pos } => {
                    // --- 成功解码一行 ---
                    log_debug!("[STREAM]", "成功解码第 {} 行，解码起始于样本 {}", self.current_line, decoding_start_pos);

                    // --- [核心修复] 将变量定义移至外部作用域 ---
                    let lines_decoded_this_turn = if spec.mode == SstvMode::Pd120 { 2 } else { 1 };

                    // --- 使用 take() 模式解耦回调与数据源，解决借用冲突 ---
                    // 1. 回调和状态更新 (现在可以安全地借用self)
                    if let Some(mut callback) = self.line_callback.take() {
                        // 在回调被移出后，可以安全地对 self 进行不可变借用
                        let image_buffer = self.mode_decoder.as_ref().unwrap().get_image_buffer();
                        let width = spec.img_width as usize;
                        
                        // 【关键修复】针对PD120模式，分别触发两行的回调
                        if spec.mode == SstvMode::Pd120 {
                            // 触发偶数行回调
                            let even_line_start_idx = self.current_line as usize * width * 3;
                            let even_line_end_idx = (self.current_line as usize + 1) * width * 3;
                            if even_line_end_idx <= image_buffer.len() {
                                callback(self.current_line, &image_buffer[even_line_start_idx..even_line_end_idx]);
                            }

                            // 触发奇数行回调
                            let odd_line_num = self.current_line + 1;
                            let odd_line_start_idx = odd_line_num as usize * width * 3;
                            let odd_line_end_idx = (odd_line_num as usize + 1) * width * 3;
                            if odd_line_end_idx <= image_buffer.len() {
                                callback(odd_line_num, &image_buffer[odd_line_start_idx..odd_line_end_idx]);
                            }
                        } else {
                            // 其他模式的单行回调
                            let line_start_idx = self.current_line as usize * width * 3;
                            let line_end_idx = (self.current_line as usize + 1) * width * 3;
                            if line_end_idx <= image_buffer.len() {
                                callback(self.current_line, &image_buffer[line_start_idx..line_end_idx]);
                            }
                        }
                        
                        // 将回调函数放回原位
                        self.line_callback = Some(callback);
                    }
                    
                    decoded_lines.push(self.current_line);
                    if spec.mode == SstvMode::Pd120 {
                        decoded_lines.push(self.current_line + 1);
                    }
                    
                    // 2. 【关键修复】移除缓冲区消耗逻辑。
                    // 最终校正需要完整的音频数据，因此在解码过程中我们不再消耗缓冲区。
                    // 缓冲区大小由 self.buffer_capacity (30秒) 控制，可防止无限增长。
                    
                    // 3. 更新行号和进度 (现在可以安全地借用self)
                    self.current_line += lines_decoded_this_turn as u32;

                    self.trigger_progress_callback(self.current_line as f32 / total_lines as f32);
                    self.trigger_status_callback(StreamStatus::DecodingProgress { 
                        current_line: self.current_line,
                        total_lines,
                        buffer_samples: self.audio_buffer.len(),
                        buffer_duration_secs: self.get_buffer_duration_secs(),
                    });
                }
                LineProcessingResult::DataInsufficient => {
                    log_debug!("[STREAM]", "数据不足，在第 {} 行等待下一音频块。", self.current_line);
                    break; // 退出循环，保持 DecodingRealtime 状态，等待更多数据
                },
                LineProcessingResult::CatastrophicFailure { failed_line, .. } => {
                    // 【需求4.3】触发"追溯性校正"流程
                    log_warn!("[STREAM-不死鸟]", "检测到灾难性同步失败于第 {} 行！启动追溯性校正...", failed_line);
                    
                    // a. 状态回滚
                    let mut rollback_point: Option<LineStateSnapshot> = None;
                    // 回滚到失败行之前的3行，或历史记录的开头
                    let target_rollback_line = failed_line.saturating_sub(3) as u32;

                    while let Some(snapshot) = self.state_history.pop_back() {
                        if snapshot.line_number <= target_rollback_line {
                            rollback_point = Some(snapshot);
                            break;
                        }
                    }

                    if let Some(snapshot) = rollback_point {
                        log_info!("[STREAM-不死鸟]", "成功回滚到第 {} 行的健康状态。", snapshot.line_number);
                        
                        // b. 静默重绘
                        // i. 恢复飞轮状态并重置相位累加器
                        {
                            let mode_decoder = self.mode_decoder.as_mut().unwrap();
                            mode_decoder.flywheel = Some(snapshot.flywheel_state);
                            if let Some(fw) = &mut mode_decoder.flywheel {
                                fw.phase_error_accumulator = 0.0; // 【需求4.4】
                            }
                        }

                        let mut lines_to_rerender = Vec::new();
                        let redraw_start_line = snapshot.line_number;

                        // ii. 从回滚点循环到失败行
                        for line_to_redraw in redraw_start_line..=failed_line as u32 {
                             // iii. 强制信任飞轮预测进行重绘 (fixed_start_pos: None 会触发预测)
                            if let LineProcessingResult::Success { .. } = self.mode_decoder.as_mut().unwrap().process_line(&self.audio_buffer, line_to_redraw as usize, None) {
                                // iv. 获取重绘后的像素数据
                                let line_start_idx = line_to_redraw as usize * spec.img_width as usize * 3;
                                let line_end_idx = (line_to_redraw as usize + 1) * spec.img_width as usize * 3;
                                let image_buffer = self.mode_decoder.as_ref().unwrap().get_image_buffer();
                                if line_end_idx <= image_buffer.len() {
                                    let line_data = image_buffer[line_start_idx..line_end_idx].to_vec();
                                    lines_to_rerender.push((line_to_redraw, line_data));
                                    log_debug!("[STREAM-不死鸟]", "已静默重绘第 {} 行。", line_to_redraw);
                                }
                            }
                        }

                        // c. 状态同步
                        self.current_line = (failed_line + 1) as u32;

                        // d. 前端通信 (现在可以安全地借用self)
                        if !lines_to_rerender.is_empty() {
                            log_info!("[STREAM-不死鸟]", "✅ 追溯性校正完成，向前端发送 {} 行替换指令。", lines_to_rerender.len());
                            self.trigger_status_callback(StreamStatus::LinesCorrected { corrected_lines: lines_to_rerender });
                        }
                    } else {
                        log_error!("[STREAM-不死鸟]", "❌ 追溯性校正失败：无法找到有效的回滚点。");
                        // 如果无法回滚，则作为致命错误处理
                        let err_msg = format!("在第 {} 行发生灾难性失败且无法回滚", failed_line);
                        self.decoder_state = StreamState::Error(err_msg.clone());
                        self.trigger_status_callback(StreamStatus::Error(err_msg));
                        break; // 退出循环，将由状态机处理错误恢复
                    }
                },
                LineProcessingResult::FatalError(e) => {
                    // 任何其他错误都是致命的，需要重置解码器
                    let err_msg = format!("在第 {} 行解码失败，错误类型: {:?}", self.current_line, e);
                    log_error!("[STREAM]", "{}", &err_msg);
                    self.decoder_state = StreamState::Error(err_msg.clone());
                    self.trigger_status_callback(StreamStatus::Error(err_msg));
                    break; // 退出循环，将由状态机处理错误恢复
                }
            }
        }

        Ok(decoded_lines)
    }

    /// 获取SSTV模式的行数
    fn get_mode_line_count(&self, mode: SstvMode) -> u32 {
        mode.get_spec().num_lines
    }

    /// 通知状态变化
    fn notify_state_change(&mut self) {
        match &self.decoder_state {
            StreamState::ListeningForActivity => {
                self.trigger_status_callback(StreamStatus::DetectingSignal {
                    buffer_samples: self.audio_buffer.len(),
                    buffer_duration_secs: self.get_buffer_duration_secs(),
                });
            },
            StreamState::BufferingForRecognition => {
                // 【修复】此状态仍在识别中，应发送DetectingSignal状态以更新UI，
                // 而不是会导致崩溃的DecodingProgress。
                // 这同时解决了unused_variable警告和潜在的panic。
                self.trigger_status_callback(StreamStatus::DetectingSignal {
                    buffer_samples: self.audio_buffer.len(),
                    buffer_duration_secs: self.get_buffer_duration_secs(),
                });
            },
            StreamState::Synchronizing => {
                if let Some(mode) = self.current_mode {
                    self.trigger_status_callback(StreamStatus::ModeDetected(mode));
                }
            },
            StreamState::DecodingRealtime => {
                if let Some(mode) = self.current_mode {
                    self.trigger_status_callback(StreamStatus::DecodingProgress { 
                        current_line: 0, 
                        total_lines: self.get_mode_line_count(mode),
                        buffer_samples: self.audio_buffer.len(),
                        buffer_duration_secs: self.get_buffer_duration_secs(),
                    });
                }
            },
            StreamState::Finished => {
                self.trigger_status_callback(StreamStatus::Finished);
            },
            StreamState::Error(msg) => {
                self.trigger_status_callback(StreamStatus::Error(msg.clone()));
            },
            _ => {}
        }
    }

    /// 触发进度回调
    fn trigger_progress_callback(&mut self, progress: f32) {
        if let Some(ref mut callback) = self.progress_callback {
            callback(progress.clamp(0.0, 1.0));
        }
    }

    /// 触发状态回调
    fn trigger_status_callback(&mut self, status: StreamStatus) {
        if let Some(ref mut callback) = self.status_callback {
            callback(status);
        }
    }

    /// 获取当前缓冲区中可用的样本数据
    pub fn get_available_samples_count(&self) -> usize {
        self.audio_buffer.len()
    }

    /// 获取解码器的详细状态信息
    pub fn get_detailed_status(&self) -> String {
        format!(
            "状态: {}, 模式: {:?}, 缓冲区使用: {:.1}%, 录音: {}",
            self.decoder_state,
            self.current_mode,
            self.get_buffer_usage() * 100.0,
            if self.is_recording() { "开启" } else { "关闭" }
        )
    }

    /// 【新增】统一的最终处理函数
    ///
    /// 该函数负责执行最终的校正、填充和发送图像。
    /// 它会在解码正常完成或被用户手动停止时调用。
    pub fn finalize_decoding(&mut self) -> Result<()> {
        if self.decoder_state == StreamState::Finished || self.decoder_state == StreamState::AwaitingCorrection {
            return Ok(()); // 已经处理过，直接返回
        }

        log_info!("[STREAM-FINALIZE]", "开始执行最终定稿处理...");

        if let Some(decoder) = self.mode_decoder.as_mut() {
            // 步骤 1: 如果解码未完成，用黑色填充剩余部分
            let img_width = decoder.get_spec().img_width;
            let num_lines = decoder.get_spec().num_lines;

            if self.current_line < num_lines {
                log_info!("[STREAM-FINALIZE]", "解码未完成 ({} / {} 行)，用黑色填充剩余部分。", self.current_line, num_lines);
                decoder.fill_buffer_with_black(self.current_line as usize, num_lines as usize);
            }
            
            // 步骤 2: 获取最终的（未校正）图像并发送到前端，让用户决定是否校正
            let final_image_buffer = decoder.get_image_buffer().clone();
            let final_image = RgbImage::from_raw(img_width, num_lines, final_image_buffer)
                .ok_or_else(|| SstvError::DecodingError("无法从原始缓冲区创建最终图像".to_string()))?;
            
            log_info!("[STREAM-FINALIZE]", "发送解码完成信号及未校正的最终图像，大小: {} 字节。", final_image.len());
            // 使用 DecodingComplete 状态发送未校正的图像，前端UI将显示 "全局校正" 按钮
            self.trigger_status_callback(StreamStatus::DecodingComplete(final_image));

        } else {
            // 如果没有解码器（例如，从未成功识别模式），也触发一个空完成事件
            log_info!("[STREAM-FINALIZE]", "未启动解码，发送空的完成信号。");
            let empty_image = RgbImage::new(0, 0);
            self.trigger_status_callback(StreamStatus::DecodingComplete(empty_image));
        }

        // 步骤 3: 更新状态为等待校正
        self.decoder_state = StreamState::AwaitingCorrection;
        Ok(())
    }

    /// 【新增】执行全局校正
    pub fn run_global_correction(&mut self) -> Result<()> {
        if self.decoder_state != StreamState::AwaitingCorrection {
            return Err(SstvError::InvalidDecoderState {
                current_state: self.decoder_state.to_string(),
                expected_operation: "run_global_correction 只能在 AwaitingCorrection 状态下调用".to_string(),
            });
        }
        
        let mode = self.current_mode.ok_or_else(|| SstvError::InvalidDecoderState {
            current_state: "AwaitingCorrection".to_string(),
            expected_operation: "current_mode should be Some".to_string(),
        })?;
        
        log_info!("[STREAM-CORRECTION]", "收到全局校正指令，将使用从信号起始点开始的完整音频数据重新解码...");
        
        // 【核心修改】使用非破坏性指针，为校正解码器提供一个干净的音频切片。
        // 这避免了解码器在信号开始前的噪声上浪费时间，并保证了数据的完整性。
        let buffer_slice = if self.decoding_start_offset < self.audio_buffer.len() {
            &self.audio_buffer[self.decoding_start_offset..]
        } else {
            &[] // 如果偏移量无效，则传递空切片，避免panic
        };

        // 使用一个全新的 UnifiedSstvDecoder 实例来执行高质量解码
        let mut correction_decoder = UnifiedSstvDecoder::new(buffer_slice, self.sample_rate)?;
        
        // 调用新的、专用于此目的的函数
        match correction_decoder.decode_known_mode_from_buffer(mode) {
            Ok((_, rgb_data)) => {
                let final_image = RgbImage::from_raw(mode.get_spec().img_width, mode.get_spec().num_lines, rgb_data)
                    .ok_or_else(|| SstvError::DecodingError("无法从校正后的缓冲区创建最终图像".to_string()))?;
                
                log_info!("[STREAM-CORRECTION]", "✅ 全局校正成功，发送最终图像。");
                self.trigger_status_callback(StreamStatus::CorrectionComplete(final_image));
                self.decoder_state = StreamState::Finished;
            }
            Err(e) => {
                log_error!("[STREAM-CORRECTION]", "❌ 全局校正失败: {:?}", e);
                self.trigger_status_callback(StreamStatus::Error(format!("全局校正失败: {}", e)));
                self.decoder_state = StreamState::Error(e.to_string());
            }
        }
        
        Ok(())
    }

    /// 获取缓冲区持续时间（秒）
    fn get_buffer_duration_secs(&self) -> f32 {
        self.audio_buffer.len() as f32 / self.sample_rate as f32
    }

    /// 新增：检查解码器是否已完成其工作流
    pub fn is_finished(&self) -> bool {
        *self.get_current_state() == StreamState::Finished
    }

    /// 新增：从外部触发 "Finished" 状态回调
    pub fn send_finished_status(&mut self) {
        self.trigger_status_callback(StreamStatus::Finished);
    }

    /// 新增：重构出的辅助函数，用于从识别/同步成功后转换到解码状态
    fn transition_to_decoding(&mut self, mode: SstvMode, start_pos: usize, precise_duration: f64) -> Result<StateTransition> {
        // 步骤 1: 【核心修改】移除破坏性的 drain 操作，改用"非破坏性指针"
        if start_pos >= self.audio_buffer.len() {
            log_error!("[STREAM]", "识别的起始点 {} 超出缓冲区长度 {}，重置解码器", start_pos, self.audio_buffer.len());
            self.reset()?;
            return Ok(StateTransition::MoveTo(StreamState::Idle));
        }
        // self.audio_buffer.drain(..start_pos); // [REMOVED]
        self.decoding_start_offset = start_pos;
        log_info!("[STREAM]", "识别成功，执行非破坏性切换：信号起始指针设置为 {}", start_pos);

        // --- 录音功能：基于"非破坏性指针"启动 ---
        if self.recording_enabled && self.recorder.is_none() {
            if let Some(path) = &self.recording_path {
                log_info!("[STREAM-REC]", "启动录音机，从信号起始点开始写入，路径: {:?}", path);
                match WavWriter::new(path, self.sample_rate) {
                    Ok(mut writer) => {
                        // 【修改】只将识别出的有效信号部分（从指针位置开始）写入录音文件
                        let i16_samples: Vec<i16> = self.audio_buffer[start_pos..].iter()
                            .map(|&s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
                            .collect();
                        
                        if let Err(e) = writer.write_samples(&i16_samples) {
                            log_error!("[STREAM-REC]", "无法写入初始缓冲数据: {}", e);
                            self.recording_enabled = false;
                        } else {
                            log_info!("[STREAM-REC]", "成功写入 {} 个样本的初始音频数据到录音文件。", i16_samples.len());
                            self.recorder = Some(writer);
                        }
                    },
                    Err(e) => {
                        log_error!("[STREAM-REC]", "无法创建录音文件: {}", e);
                        self.recording_enabled = false;
                    }
                }
            }
        }

        // 步骤 2: 切换到解码阶段，并传递绝对坐标
        let mut mode_decoder = ModeDecoder::new(self.sample_rate as f64, mode);
        // 【修改】使用绝对起始位置初始化飞轮
        mode_decoder.initialize_flywheel(start_pos, precise_duration, 0);
        mode_decoder.is_streaming_mode = true;
        
        self.mode_decoder = Some(mode_decoder);
        self.current_mode = Some(mode);
        self.current_line = 0;
        // 【修改】锚点位置也必须是绝对坐标
        self.last_sync_position = start_pos;
        self.is_anchoring = true;
        self.last_attempt_time = None;
        
        self.trigger_status_callback(StreamStatus::ModeDetected(mode));

        Ok(StateTransition::MoveTo(StreamState::DecodingRealtime))
    }
}

/// 将SignalEvent转换为SSTV模式和位置
#[allow(dead_code)] // 事件转换功能预留，将在VIS检测集成时使用
fn event_to_mode(event: &SignalEvent) -> Option<(SstvMode, usize)> {
    match event {
        SignalEvent::CompleteVisCodeDetected { mode, end_position, .. } => Some((*mode, *end_position)),
        SignalEvent::IncompleteVisCodeDetected { mode, end_position, .. } => Some((*mode, *end_position)),
        SignalEvent::VisCodeDetected { mode, end_position, .. } => Some((*mode, *end_position)),
        _ => None,
    }
}

/// 解码器配置信息
#[derive(Debug, Clone)]
pub struct StreamDecoderConfig {
    pub sample_rate: u32,
    pub buffer_capacity: usize,
    pub chunk_size: usize,
    pub recording_enabled: bool,
}

impl Default for StreamDecoder {
    fn default() -> Self {
        Self::new(16000) // 默认使用16kHz采样率
    }
}

impl std::fmt::Display for StreamState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StreamState::Idle => write!(f, "Idle"),
            StreamState::ListeningForActivity => write!(f, "ListeningForActivity"),
            StreamState::BufferingForRecognition => write!(f, "BufferingForRecognition"),
            StreamState::Synchronizing => write!(f, "Synchronizing"),
            StreamState::DecodingRealtime => write!(f, "DecodingRealtime"),
            StreamState::AwaitingCorrection => write!(f, "AwaitingCorrection"),
            StreamState::Finished => write!(f, "Finished"),
            StreamState::Error(e) => write!(f, "Error({})", e),
        }
    }
}

impl std::fmt::Display for StreamStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StreamStatus::Ready => write!(f, "Ready"),
            StreamStatus::SignalActivityDetected => write!(f, "SignalActivityDetected"),
            StreamStatus::DetectingSignal { buffer_samples, buffer_duration_secs } => write!(f, "DetectingSignal, Buffer: {} samples ({:.2}s)", buffer_samples, buffer_duration_secs),
            StreamStatus::ModeDetected(mode) => write!(f, "ModeDetected({:?})", mode),
            StreamStatus::DecodingProgress { current_line, total_lines, buffer_samples, buffer_duration_secs } => write!(f, "DecodingProgress({}/{}), Buffer: {} samples ({:.2}s)", current_line, total_lines, buffer_samples, buffer_duration_secs),
            StreamStatus::DecodingComplete(image_buffer) => write!(f, "DecodingComplete(image_buffer_length: {})", image_buffer.len()),
            StreamStatus::LinesCorrected { corrected_lines } => write!(f, "LinesCorrected(count: {})", corrected_lines.len()),
            StreamStatus::CorrectionComplete(image_buffer) => write!(f, "CorrectionComplete(image_buffer_length: {})", image_buffer.len()),
            StreamStatus::RecognitionComplete(mode) => write!(f, "RecognitionComplete({:?})", mode),
            StreamStatus::Finished => write!(f, "Finished"),
            StreamStatus::Error(e) => write!(f, "Error({})", e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stream_decoder_creation() {
        let decoder = StreamDecoder::new(16000);
        assert_eq!(decoder.sample_rate, 16000);
        assert_eq!(*decoder.get_current_state(), StreamState::Idle);
        assert_eq!(decoder.get_current_mode(), None);
        assert!(!decoder.is_recording());
    }

    #[test]
    fn test_stream_decoder_default() {
        let decoder = StreamDecoder::default();
        assert_eq!(decoder.sample_rate, 16000);
    }

    #[test]
    fn test_buffer_usage_calculation() {
        let decoder = StreamDecoder::new(16000);
        assert_eq!(decoder.get_buffer_usage(), 0.0);
    }

    #[test]
    fn test_state_display() {
        let state = StreamState::ListeningForActivity;
        assert_eq!(format!("{}", state), "ListeningForActivity");
        
        let status = StreamStatus::DetectingSignal { buffer_samples: 16000, buffer_duration_secs: 1.0 };
        assert_eq!(format!("{}", status), "DetectingSignal, Buffer: 16000 samples (1.00s)");
        
        let status = StreamStatus::DecodingProgress { 
            current_line: 10, 
            total_lines: 256,
            buffer_samples: 32000,
            buffer_duration_secs: 2.0,
        };
        assert_eq!(format!("{}", status), "DecodingProgress(10/256), Buffer: 32000 samples (2.00s)");
    }

    #[test]
    fn test_config_retrieval() {
        let decoder = StreamDecoder::new(22050);
        let config = decoder.get_config();
        assert_eq!(config.sample_rate, 22050);
        assert!(!config.recording_enabled);
    }

    #[test]
    fn test_builder_pattern() {
        // 测试Builder模式的链式调用
        let decoder = StreamDecoder::new(16000)
            .with_line_callback(|_line, _data| {
                // 模拟回调，测试编译通过
                println!("Line callback triggered: line {}", _line);
            })
            .with_status_callback(|_status| {
                // 模拟回调，测试编译通过
                println!("Status callback triggered");
            })
            .with_progress_callback(|_progress| {
                // 模拟回调，测试编译通过
                println!("Progress callback triggered: {:.1}%", _progress * 100.0);
            })
            .with_buffer_size(16384)
            .with_chunk_size(2048);
        
        assert_eq!(decoder.buffer_capacity, 16384);
        assert_eq!(decoder.chunk_size, 2048);
        assert!(decoder.line_callback.is_some());
        assert!(decoder.status_callback.is_some());
        assert!(decoder.progress_callback.is_some());
    }

    #[test]
    fn test_buffer_size_limits() {
        let decoder = StreamDecoder::new(16000)
            .with_buffer_size(100); // 太小的值
        
        // 应该被调整到最小值（采样率）
        assert!(decoder.buffer_capacity >= 16000);
    }

    #[test]
    fn test_chunk_size_limits() {
        let decoder = StreamDecoder::new(16000)
            .with_chunk_size(100); // 太小的值
        
        // 应该被调整到合理范围
        assert!(decoder.chunk_size >= 512);
        assert!(decoder.chunk_size <= 16384);
    }

    #[test]
    fn test_readiness_check() {
        let decoder_not_ready = StreamDecoder::new(16000);
        assert!(!decoder_not_ready.is_ready());
        
        let decoder_ready = StreamDecoder::new(16000)
            .with_line_callback(|_line, _data| {});
        assert!(decoder_ready.is_ready());
    }
}
