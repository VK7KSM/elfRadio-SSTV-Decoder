use crate::audio::load_wav_file;
use crate::dsp_tools::Goertzel;
use crate::error::{Result, SstvError};
use crate::events::SignalEvent;
use crate::mode_decoders::{LineProcessingResult, ModeDecoder};
use crate::sstv::SstvMode;
use crate::sync_detector::SyncDetector;
use crate::vis_detector::VisDetector;
use std::path::Path;
use std::time::Instant;
use std::sync::Arc;

// 导入日志宏
use crate::{log_error, log_warn, log_info, log_debug};

enum HubState {
    Listening,
    Decoding {
        decoder: ModeDecoder,
        mode: SstvMode,
    },
    Finished,
}

pub struct UnifiedSstvDecoder<'a> {
    state: HubState,
    samples: &'a [f32],
    sample_rate: f64,
    vis_detector: VisDetector,
    sync_detector: SyncDetector,
    /// 性能监控数据
    performance_stats: PerformanceStats,
}

/// 性能统计结构
#[derive(Debug, Default)]
pub struct PerformanceStats {
    pub vis_detection_time_ms: f64,
    pub sync_detection_time_ms: f64,
    pub parallel_efficiency: f64,
    pub memory_usage_mb: f64,
    pub total_detection_time_ms: f64,
}

/// 并行检测结果
#[derive(Debug)]
pub struct ParallelDetectionResults {
    pub vis_events: Vec<SignalEvent>,
    pub sync_events: Vec<SignalEvent>,
    pub vis_detection_time: f64,
    pub sync_detection_time: f64,
    pub parallel_efficiency: f64,
}

/// 并行检测配置
#[derive(Debug, Clone)]
pub struct ParallelConfig {
    pub enable_parallel: bool,
    pub chunk_size: usize,
    pub memory_limit_mb: usize,
    pub efficiency_threshold: f64,
}

impl Default for ParallelConfig {
    fn default() -> Self {
        Self {
            enable_parallel: true,
            chunk_size: 16384,  // 16K样本块
            memory_limit_mb: 128,  // 128MB限制
            efficiency_threshold: 1.2,  // 至少20%性能提升
        }
    }
}

/// 解码报告结构
#[derive(Debug, Clone)]
pub struct DecodingReport {
    pub mode: Option<SstvMode>,
    pub signal_integrity: SignalIntegrity,
    pub vis_detection: VisDetectionReport,
    pub sync_analysis: SyncAnalysisReport,
    pub decoding_performance: PerformanceReport,
    pub signal_quality: SignalQualityReport,
    pub recommendations: Vec<String>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum SignalIntegrity {
    Complete,      // 完整SSTV文件
    Incomplete,    // 缺少前导音或停止位
    MidStream,     // 中途识别
    Unknown,       // 未知状态
}

#[derive(Debug, Clone)]
pub struct VisDetectionReport {
    pub detected: bool,
    pub vis_code: Option<u8>,
    pub confidence: f32,
    pub start_position: Option<usize>,
    pub end_position: Option<usize>,
    pub parity_check: bool,
    pub stop_bit_detected: bool,
}

#[derive(Debug, Clone)]
pub struct SyncAnalysisReport {
    pub stable_period_detected: bool,
    pub period_ms: Option<usize>,
    pub confidence: f32,
    pub sync_points_found: usize,
    pub flywheel_corrections: usize,
    pub flywheel_accuracy: f32,
}

#[derive(Debug, Clone)]
pub struct PerformanceReport {
    pub total_time_ms: f64,
    pub vis_detection_time_ms: f64,
    pub sync_detection_time_ms: f64,
    pub decoding_time_ms: f64,
    pub memory_usage_mb: f64,
    pub parallel_efficiency: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct SignalQualityReport {
    pub estimated_snr_db: Option<f32>,
    pub sync_pulse_strength: f32,
    pub frequency_stability: f32,
    pub noise_level: f32,
    pub quality_score: f32, // 0.0-1.0
}

impl<'a> UnifiedSstvDecoder<'a> {
    pub fn new(samples: &'a [f32], sample_rate: u32) -> Result<Self> {
        Ok(Self {
            state: HubState::Listening,
            samples,
            sample_rate: sample_rate as f64,
            vis_detector: VisDetector::new(sample_rate),
            sync_detector: SyncDetector::new(sample_rate),
            performance_stats: PerformanceStats::default(),
        })
    }
    
    pub fn from_samples(samples: &'a [f32], sample_rate: u32) -> Result<Self> {
        Self::new(samples, sample_rate)
    }

    pub fn from_wav_file(samples: &'a [f32], sample_rate: u32) -> Result<Self> {
        Self::from_samples(samples, sample_rate)
    }

    pub fn detect_vis_events(&mut self) -> Result<Vec<SignalEvent>> {
        self.vis_detector.detect_all_vis_events(self.samples)
    }

    pub fn detect_sync_events(&mut self) -> Vec<SignalEvent> {
        self.sync_detector.process_chunk(self.samples, 0)
    }

    pub fn decode_auto(&mut self) -> Result<(SstvMode, Vec<u8>)> {
        if let HubState::Listening = self.state {
            log_info!("HUB", "状态: Listening. 开始搜集情报...");
            
            let vis_events_result = self.vis_detector.detect_all_vis_events(self.samples);

            if let Ok(vis_events) = vis_events_result {
                if let Some(best_vis) = vis_events.into_iter().next() {
                    if let SignalEvent::CompleteVisCodeDetected { mode, end_position, .. } = best_vis {
                            // --- 修改点 1: 在VIS解码路径检查模式是否可解码 ---
                            if !mode.is_decodable() {
                                log_info!("HUB", "决策: 检测到完整VIS信号，模式: {:?}，但该模式当前不支持解码。", mode);
                                // 对于可识别但不可解码的模式，返回成功和空图像缓冲区，然后优雅退出
                                return Ok((mode, Vec::new()));
                            }

                            log_info!("HUB", "决策: 检测到完整VIS信号，优先级最高。模式: {:?}", mode);
                            log_info!("HUB", "信号完整性: ✅ 完整SSTV文件 (有前导音+VIS+停止位)");
                            // 完整信号使用标准线性解码流程
                            return self.decode_complete_sstv_signal(mode, end_position);
                    }
                }
            }
            
            // --- [方案升级] 采用两步中途解码策略 ---
            log_info!("HUB", "VIS检测未找到完整信号，回退到两阶段中途解码...");
            // 阶段 1: 快速识别 (8行扫描 + 结构验证)，仅为确定模式。
            return match self.identify_mode_and_initial_sync_params() {
                Ok((identified_mode, rough_start_pos, precise_duration_from_stage1)) => {
                    log_info!("HUB", "✅ 阶段1(快速识别)成功: {:?}.", identified_mode);

                    // 检查是否是Martin模式（已经完成了精确扫描）
                    let (final_precise_duration, final_start_pos) = if matches!(identified_mode, SstvMode::MartinM1 | SstvMode::MartinM2 | SstvMode::MartinM3 | SstvMode::MartinM4) {
                        // Martin模式在阶段1中已经完成了15行精确扫描，直接使用结果
                        log_info!("HUB", "Martin模式跳过阶段2，直接使用阶段1的精确结果");
                        (precise_duration_from_stage1, rough_start_pos)
                    } else {
                        // 其他模式需要进行阶段2的精确同步
                        log_info!("HUB", "进入阶段2(精确同步)...");
                        
                        let spec = identified_mode.get_spec();
                        let theoretical_line_duration_samples = (spec.line_time / 1000.0 * self.sample_rate).round() as usize;
                        let pulse_duration_samples = (spec.sync_time / 1000.0 * self.sample_rate).round() as usize;

                        match self.find_sync_point_robust(
                            0, // 总是从头开始搜索以获得最佳结果
                            15, // 使用15行扫描以确保行长计算的精度
                            theoretical_line_duration_samples,
                            pulse_duration_samples,
                            None,
                            matches!(identified_mode, SstvMode::Robot72),
                        ) {
                            Ok((precise_duration, start_pos, _inliers)) => {
                                log_info!("HUB", "🎯 阶段2(精确同步)完成. 精确行长: {:.2}ms, 起始位置: {}",
                                         precise_duration / self.sample_rate * 1000.0, start_pos);
                                (precise_duration, start_pos)
                            },
                            Err(e) => {
                                log_error!("HUB", "阶段2(精确同步)失败 (模式: {:?}): {:?}", identified_mode, e);
                                return Err(e);
                            }
                        }
                    };

                    // 检查模式是否可解码
                    if !identified_mode.is_decodable() {
                        log_warn!("HUB", "中途解码识别模式: {:?}，但该模式当前不支持解码。", identified_mode);
                        return Ok((identified_mode, Vec::new()));
                    }

                    // --- 阶段 3: 解码 ---
                    let mut decoder = ModeDecoder::new(self.sample_rate, identified_mode);
                    if decoder.decode_mid_stream(self.samples, 0, final_start_pos, final_precise_duration).is_ok() {
                        self.state = HubState::Finished;
                        Ok((identified_mode, decoder.get_image_buffer().clone()))
                    } else {
                        Err(SstvError::DecodingError("中途解码飞轮启动失败".into()))
                    }
                },
                Err(e) => {
                    log_error!("HUB", "阶段1(快速识别)失败: {:?}", e);
                    Err(e)
                }
            };
        }
        
        // 如果状态不是Listening，则返回错误
        Err(SstvError::DecodingError("decode_auto 必须在 Listening 状态下调用".to_string()))
    }

    /// 新增：从一个已知的模式和完整的音频缓冲区开始解码（用于全局校正）
    pub fn decode_known_mode_from_buffer(&mut self, mode: SstvMode) -> Result<(SstvMode, Vec<u8>)> {
        log_info!("HUB", "启动已知模式的缓冲区解码流程 (用于全局校正)");
        log_info!("HUB", "模式: {:?}", mode);

        let spec = mode.get_spec();
        let theoretical_line_duration_samples = (spec.line_time / 1000.0 * self.sample_rate).round() as usize;
        let pulse_duration_samples = (spec.sync_time / 1000.0 * self.sample_rate).round() as usize;
        
        // 步骤 1: 使用鲁棒同步算法找到最佳的起始点和行长
        // 我们扫描20行以获得高精度结果
        let (precise_duration, intercept, start_line_offset) = match self.find_sync_point_robust(
            0, 20, theoretical_line_duration_samples, pulse_duration_samples, None, false
        ) {
            Ok((duration, _, inliers)) => {
                log_info!("HUB", "✅ 全局校正的鲁棒同步分析成功。");
                
                // 通过线性回归计算理论上的第0行位置
                let (slope, intercept_calc) = self.linear_regression_from_inliers(&inliers);
                log_info!("HUB", "   - 线性回归结果: 精确行长 = {:.2}, 截距 = {:.2}", slope, intercept_calc);

                let mut final_intercept = intercept_calc;
                let mut start_line = 0;

                if intercept_calc < 0.0 {
                    log_warn!("HUB", "检测到负截距 ({})，可能由信号开头的噪声引起。", intercept_calc);
                    log_warn!("HUB", "将放弃第0行，从第1行开始重绘以保证图像几何稳定。");
                    
                    final_intercept += slope;
                    start_line = 1;
                    
                    log_warn!("HUB", "新的解码起始截距: {:.2} (对应第1行)", final_intercept);
                }
                (duration, final_intercept, start_line)
            },
            Err(e) => {
                log_error!("HUB", "全局校正的鲁棒同步失败: {:?}", e);
                return Err(e);
            }
        };

        // 步骤 2: 确定性重绘
        let mut decoder = ModeDecoder::new(self.sample_rate, mode);
        decoder.is_streaming_mode = false; 

        let num_lines = spec.num_lines as usize;
        for line_num in start_line_offset..num_lines {
            let corrected_pos = (intercept + precise_duration * (line_num as f64 - start_line_offset as f64)).round() as usize;
            
            match decoder.decode_single_line(self.samples, line_num, corrected_pos) {
                Ok(line_channels) => {
                    if let Err(e) = decoder.write_line_to_buffer(line_num, &line_channels) {
                        log_warn!("[CORRECTION-REDRAW]", "重绘行 {} 时写入缓冲区失败: {:?}", line_num, e);
                    }
                },
                Err(e) => {
                    log_warn!("[CORRECTION-REDRAW]", "重绘行 {} 时解码失败: {:?}，填充黑色。", line_num, e);
                    decoder.fill_buffer_with_black(line_num, line_num + 1);
                }
            }
        }
        
        // 如果我们跳过了第一行，需要用黑色填充它
        if start_line_offset > 0 {
            decoder.fill_buffer_with_black(0, start_line_offset);
        }

        self.state = HubState::Finished;
        Ok((mode, decoder.get_image_buffer().clone()))
    }

    /// 公共API：从一个已知的VIS码事件开始解码
    #[allow(dead_code)]
    pub fn decode_from_vis(&mut self, mode: SstvMode, vis_end_position: usize) -> Result<(SstvMode, Vec<u8>)> {
        let spec = mode.get_spec();
        
        log_info!("HUB", "开始VIS码解码流程，模式: {:?}, VIS结束位置: {}", mode, vis_end_position);

        // === 【步骤4】在decode_from_vis中应用相同的智能策略 ===
        
        let line_duration_samples = (spec.line_time / 1000.0 * self.sample_rate).round() as usize;
        let pulse_duration_samples = (spec.sync_time / 1000.0 * self.sample_rate).round() as usize;

        // 策略选择：前导音优先，同步脉冲备用
        let (strategy_name, leader_tone_filter, robust_search_start) = match self.search_for_leader_tone_legacy(vis_end_position, &spec) {
            Ok(leader_end_pos) => {
                log_info!("DECISION", "✅ VIS解码策略: 前导音引导");
                log_info!("DECISION", "   前导音结束位置: {} 样本", leader_end_pos);
                ("leader_tone_guided", Some(leader_end_pos), vis_end_position)
            },
            Err(leader_err) => {
                log_warn!("DECISION", "⚠️  VIS解码前导音失败: {:?}", leader_err);
                log_info!("DECISION", "🔄 切换到备用策略");
                
                match self.find_first_sync_after_vis(vis_end_position, &spec) {
                    Ok((first_sync_start, quality_score)) => {
                        let estimated_data_start = first_sync_start + pulse_duration_samples;
                        log_info!("DECISION", "✅ VIS解码备用策略成功 (质量: {:.3})", quality_score);
                        ("sync_pulse_fallback", None, estimated_data_start)
                    },
                    Err(sync_err) => {
                        log_error!("DECISION", "❌ VIS解码所有策略失败: {:?}", sync_err);
                        return Err(SstvError::DecodingError("VIS码解码：所有信号定位策略均失败".into()));
                    }
                }
            }
        };

        // 第二步：执行鲁棒同步
        let (precise_duration, first_line_pos, _inliers) = self.find_sync_point_robust(
            robust_search_start,     // 智能策略确定的搜索起始位置
            8,                       // 扫描8行
            line_duration_samples,   
            pulse_duration_samples,  
            leader_tone_filter,      // 前导音过滤条件
            false                    // 新增：在VIS解码中不进行谐波检查
        )?;

        // 从找到的第一个可靠行作为起始点
        log_info!("HUB", "🎯 VIS解码鲁棒同步成功 (策略: {}):", strategy_name);
        log_info!("HUB", "   - 精确行长: {:.2} 样本 ({:.2}ms)", precise_duration, precise_duration / self.sample_rate * 1000.0);
        log_info!("HUB", "   - 数据起点: {} 样本", first_line_pos);

        let mut decoder = ModeDecoder::new(self.sample_rate, mode);
        decoder.initialize_flywheel(first_line_pos, precise_duration, 0);
        
        log_info!("HUB", "已根据VIS码初始化解码器. 最终起始点: {}, 精确行长: {:.2}", first_line_pos, precise_duration);
        self.state = HubState::Decoding { decoder, mode };
        
        let mut temp_state = std::mem::replace(&mut self.state, HubState::Finished);
        if let HubState::Decoding { ref mut decoder, mode } = temp_state {
            decoder.decode_from_flywheel(self.samples)?;
            let result = Ok((mode, decoder.get_image_buffer().clone()));
            self.state = HubState::Finished;
            return result;
        }
        self.state = temp_state;
        
        Err(SstvError::DecodingError("无法切换到解码状态".to_string()))
    }

    /// 公共API：从一个猜测的模式和同步点开始解码
    #[allow(dead_code)]
    pub fn decode_from_sync(&mut self, mode: SstvMode, sync_pos: usize) -> Result<(SstvMode, Vec<u8>)> {
        let spec = mode.get_spec();
        let theoretical_duration = spec.line_time / 1000.0 * self.sample_rate;

        let mut decoder = ModeDecoder::new(self.sample_rate, mode);
        decoder.initialize_flywheel(sync_pos, theoretical_duration, 0);
        
        log_info!("HUB", "已根据同步脉冲猜测初始化解码器. 起始点: {}, 理论行长: {:.2}", sync_pos, theoretical_duration);
        self.state = HubState::Decoding { decoder, mode };

        let mut temp_state = std::mem::replace(&mut self.state, HubState::Finished);
        if let HubState::Decoding { ref mut decoder, mode } = temp_state {
            for line_num in 0..spec.num_lines as usize {
                match decoder.process_line(self.samples, line_num, None) {
                    LineProcessingResult::Success { .. } => { /* continue */ },
                    LineProcessingResult::DataInsufficient => {
                        eprintln!("[HUB] 解码行 {} 时数据不足. 停止解码.", line_num);
                        break;
                    },
                    LineProcessingResult::CatastrophicFailure { failed_line, .. } => {
                        eprintln!("[HUB] 解码行 {} 时发生灾难性失败. 继续尝试...", failed_line);
                    },
                    LineProcessingResult::FatalError(e) => {
                        eprintln!("[HUB] 解码行 {} 时出错: {:?}. 继续尝试...", line_num, e);
                    }
                }
            }
            let result = Ok((mode, decoder.get_image_buffer().clone()));
            self.state = HubState::Finished;
            return result;
        }
        self.state = temp_state;

        Err(SstvError::DecodingError("无法切换到解码状态".to_string()))
    }

    /// 内部辅助函数：执行迭代模式验证，识别SSTV模式并确定初始飞轮参数
    ///
    /// # 返回
    /// Ok((SstvMode, initial_sync_position, precise_line_duration)) 如果成功识别
    /// Err(SstvError) 如果所有尝试都失败
    pub(crate) fn identify_mode_and_initial_sync_params(&mut self) -> Result<(SstvMode, usize, f64)> {
        log_info!("HUB", "启动中途识别：基于时序与结构验证的决策树");
    
        // 1. 获取按优先级排序的所有可识别模式列表
        let prioritized_modes = SstvMode::get_prioritized_decodable_modes();
    
        for mode in prioritized_modes {
            let spec = mode.get_spec();
    
            // 跳过未在ModeSpec中定义时序的模式 (line_time == 0.0)
            if spec.line_time <= 1e-6 {
                continue;
            }
    
            log_info!("HUB", "决策分支: 尝试验证模式 {:?}", mode);
            let theoretical_line_duration_samples = (spec.line_time / 1000.0 * self.sample_rate).round() as usize;
            let pulse_duration_samples = (spec.sync_time / 1000.0 * self.sample_rate).round() as usize;
    
            // 【特殊处理】Martin系列模式：跳过结构验证，使用15行精确扫描，完成后直接返回
            if matches!(mode, SstvMode::MartinM1 | SstvMode::MartinM2 | SstvMode::MartinM3 | SstvMode::MartinM4) {
                // 步骤1: 8行时序假设验证
                match self.find_sync_point_robust(
                    0,
                    8,
                    theoretical_line_duration_samples,
                    pulse_duration_samples,
                    None,
                    // 【新增修改】为Martin M1模式启用谐波检查，防止与Martin M2混淆
                    matches!(mode, SstvMode::MartinM1),
                ) {
                    Ok((rough_duration, _, _)) => {
                        log_info!(
                            "HUB",
                            "Martin模式 {:?} 8行时序假设成立，行长: {:.2}ms",
                            mode,
                            rough_duration / self.sample_rate * 1000.0
                        );
    
                        // 步骤2: 立即进行15行精确扫描以获得高精度行长
                        match self.find_sync_point_robust(
                            0,
                            15, // 使用15行获取高精度
                            theoretical_line_duration_samples,
                            pulse_duration_samples,
                            None,
                            // 【新增修改】为Martin M1模式启用谐波检查，防止与Martin M2混淆
                            matches!(mode, SstvMode::MartinM1),
                        ) {
                            Ok((precise_duration, first_line_pos, inliers)) => {
                                // 【关键修复】确保15行扫描找到了足够多的可靠同步点（至少一半以上）
                                if inliers.len() >= 8 {
                                    log_info!(
                                        "HUB",
                                        "✅ Martin模式 {:?} 完整识别成功! ({}个内群点). 精确行长: {:.2}ms (跳过通用阶段2)",
                                        mode,
                                        inliers.len(),
                                        precise_duration / self.sample_rate * 1000.0
                                    );
                                    // 【关键修改】Martin模式识别成功后直接返回，带有标记表示已经完成精确扫描
                                    return Ok((mode, first_line_pos, precise_duration));
                                } else {
                                    log_warn!("HUB", "Martin模式 {:?} 15行精确扫描失败，内群点不足({}/{})，继续下一个模式", mode, inliers.len(), 15);
                                    continue;
                                }
                            }
                            Err(_) => {
                                log_debug!("HUB", "Martin模式 {:?} 15行精确扫描失败，继续下一个模式", mode);
                                continue;
                            }
                        }
                    }
                    Err(_) => {
                        log_debug!("HUB", "Martin模式 {:?} 8行时序验证失败，继续下一个模式", mode);
                        continue;
                    }
                }
            } else {
                // 其他模式：使用原有的8行+结构验证流程
                match self.find_sync_point_robust(
                    0,
                    8,
                    theoretical_line_duration_samples,
                    pulse_duration_samples,
                    None,
                    matches!(mode, SstvMode::Robot72),
                ) {
                    Ok((precise_duration, first_line_pos, inliers)) => {
                        log_info!(
                            "HUB",
                            "模式 {:?} 时序假设成立. 精确行长: {:.2}ms",
                            mode,
                            precise_duration / self.sample_rate * 1000.0
                        );
    
                        // 进行结构验证
                        if self._verify_signal_structure(mode, &inliers, precise_duration) {
                            log_info!("HUB", "✅ 模式 {:?} 结构验证成功! 最终确认。", mode);
                            return Ok((mode, first_line_pos, precise_duration));
                        } else {
                            log_warn!("HUB", "模式 {:?} 时序匹配但结构验证失败，拒绝。", mode);
                            continue;
                        }
                    }
                    Err(e) => {
                        log_debug!(
                            "HUB",
                            "模式 {:?} 时序验证失败: {:?}. 继续下一个模式...",
                            mode,
                            e
                        );
                    }
                }
            }
        }
    
        // 如果遍历完所有模式都未能识别，返回友好提示信息
        log_warn!("HUB", "未能识别出匹配的SSTV模式。该音频文件可能：");
        log_warn!("HUB", "  1) 不是SSTV信号");
        log_warn!("HUB", "  2) 信号质量过差或损坏");
        log_warn!("HUB", "  3) 采用了当前不支持的SSTV模式");
        log_info!("HUB", "程序将正常退出。");
        
        Err(SstvError::DecodingError(
            "未能识别SSTV模式 - 该文件可能不包含有效的SSTV信号".to_string(),
        ))
    }

    /// 【新增】检查在特定位置是否存在指定频率的能量峰值
    /// 
    /// # 返回
    /// `true` 如果目标频率的能量显著高于噪声频率且超过最小能量阈值。
    fn check_freq_at_position(
        &mut self,
        center_position: usize,
        frequency: f64,
        noise_frequency: f64,
        window_size: usize,
        threshold_ratio: f64,
        min_energy: f64,
    ) -> bool {
        let search_start = center_position.saturating_sub(window_size / 2);
        let search_end = (center_position + window_size / 2).min(self.samples.len());

        if search_end <= search_start || search_end - search_start < window_size {
            return false;
        }

        let window_slice = &self.samples[search_start..search_end];

        let mut goertzel_target = Goertzel::new(self.sample_rate, frequency, window_size);
        let mut goertzel_noise = Goertzel::new(self.sample_rate, noise_frequency, window_size);

        for &s in window_slice {
            goertzel_target.process_sample(s);
            goertzel_noise.process_sample(s);
        }

        let energy_target = goertzel_target.get_magnitude_squared();
        let energy_noise = goertzel_noise.get_magnitude_squared();

        energy_target > energy_noise * threshold_ratio && energy_target > min_energy
    }
    
    /// 【新增】核心结构验证器
    /// 
    /// 对`find_sync_point_robust`提出的时序假设进行"信号指纹"验证。
    ///
    /// # 参数
    /// * `mode` - 正在被验证的SSTV模式（假设）。
    /// * `inliers` - 由RANSAC算法找到的、符合时序的同步点集合。
    /// * `precise_duration` - 由RANSAC算法计算出的精确行周期。
    ///
    /// # 返回
    /// `true` 如果信号的内部结构与假设的模式匹配。
    fn _verify_signal_structure(
        &mut self,
        mode: SstvMode,
        inliers: &[(f64, f64)],
        _precise_duration: f64,
    ) -> bool {
        let spec = mode.get_spec();

        // 选取最多5对连续的内群点进行抽样验证，以提高效率和鲁棒性
        let inlier_pairs: Vec<_> = inliers.windows(2).take(5).collect();
        if inlier_pairs.is_empty() {
            return false; // 没有足够的数据进行验证
        }
        
        let mut successful_checks = 0;

        for pair in &inlier_pairs {
            let data_start_pos = pair[0].1 as usize; // 获取第一个点的样本位置

            let check_passed = match mode {
                SstvMode::Pd50 | SstvMode::Pd90 | SstvMode::Pd120 | SstvMode::Pd160 | SstvMode::Pd180 | SstvMode::Pd240 | SstvMode::Pd290 => {
                    // PD模式的"负向验证"：确认在同步后沿(Porch)区域 **没有** 1500Hz的分隔符信号。
                    let porch_duration_samples = (spec.porch_time / 1000.0 * self.sample_rate).round() as usize;
                    if porch_duration_samples == 0 { continue; } // 没有后沿可检查，跳过

                    // [BUG修复] 检测点应在同步脉冲之后，位于后沿(porch)的中心。
                    // 原代码错误地在 data_start_pos 之前查找。
                    let check_center_pos = data_start_pos + porch_duration_samples / 2;
                    let window = (porch_duration_samples as f64 * 1.5).round() as usize;
                    
                    // 如果没有找到1500Hz信号，则验证通过。
                    !self.check_freq_at_position(check_center_pos, 1500.0, 1700.0, window, 5.0, 1e-10)
                },

                SstvMode::Robot72 => {
                    // [逻辑升级] Robot72的结构验证使用"长同步后沿"作为其独一无二的指纹。
                    // Robot模式家族（36/72）拥有一个3.0ms的1500Hz后沿，而Martin/Scottie模式的后沿要短得多。
                    // 这一个特征就足以将它们清晰地区分开。
                    
                    let porch_duration_samples = (spec.porch_time / 1000.0 * self.sample_rate).round() as usize;
                    
                    // 健壮性检查：确保后沿时间大于2.5ms，以明确其为Robot模式特征
                    if porch_duration_samples < (2.5 / 1000.0 * self.sample_rate).round() as usize {
                        return false;
                    }

                    // 检测点位于后沿的中心
                    let check_center_pos = data_start_pos + porch_duration_samples / 2;
                    // 使用一个舒适地位于后沿内部的窗口进行检测，避免边缘效应
                    let window = (porch_duration_samples as f64 * 0.7).round() as usize;
                    
                    // 验证是否存在一个显著的1500Hz信号（后沿），并使用1900Hz（亮度信号中心）作为噪声参考
                    self.check_freq_at_position(check_center_pos, 1500.0, 1900.0, window, 4.0, 1e-10)
                },

                SstvMode::Robot36 => {
                    // [逻辑升级] Robot36的结构验证升级为两步，以解决与Martin模式的混淆问题。
                    let data_start_pos = pair[0].1 as usize; // 同步脉冲结束，数据开始的位置
                    let porch_duration_samples = (spec.porch_time / 1000.0 * self.sample_rate).round() as usize;
                    
                    // --- 步骤 1: 验证同步后沿 (保留当前有效逻辑) ---
                    let porch_check_passed = {
                        if porch_duration_samples == 0 { false } else {
                            let check_center_pos = data_start_pos + porch_duration_samples / 2;
                            let window = (porch_duration_samples as f64 * 1.5).round() as usize;
                            self.check_freq_at_position(check_center_pos, 1500.0, 1700.0, window, 5.0, 1e-11)
                        }
                    };

                    if !porch_check_passed {
                        return false; // 如果连后沿都没有，直接拒绝
                    }

                    // --- 步骤 2: 验证88ms Y扫描之后的分隔符 (新增的、决定性的"指纹"检查) ---
                    let y_scan_duration_ms = 88.0;
                    let y_scan_samples = (y_scan_duration_ms / 1000.0 * self.sample_rate).round() as usize;
                    let separator_duration_samples = (spec.septr_time / 1000.0 * self.sample_rate).round() as usize;

                    // 分隔符的理论中心位置 = 数据起点 + 后沿时长 + Y扫描时长 + 分隔符时长的一半
                    let separator_center_pos = data_start_pos + porch_duration_samples + y_scan_samples + separator_duration_samples / 2;
                    let window = (separator_duration_samples as f64 * 1.5).round() as usize;
                    
                    // Robot36的分隔符是1500Hz或2300Hz，我们检查其中任意一个是否存在即可
                    let separator_check_1500 = self.check_freq_at_position(separator_center_pos, 1500.0, 1900.0, window, 5.0, 1e-11);
                    let separator_check_2300 = self.check_freq_at_position(separator_center_pos, 2300.0, 1900.0, window, 5.0, 1e-11);
                    
                    // 只有当后沿存在，并且在Y扫描之后找到了分隔符，才最终确认是Robot36
                    separator_check_1500 || separator_check_2300
                },

                SstvMode::MartinM1 | SstvMode::MartinM2 | SstvMode::MartinM3 | SstvMode::MartinM4 => {
                    // Martin模式的新验证策略：检查Green扫描区域的调频特征
                    // Martin模式在Green扫描期间使用1500-2300Hz的调频信号，具有独特的频谱分布
                    let porch_samples = (spec.porch_time / 1000.0 * self.sample_rate).round() as usize;
                    let green_scan_duration_samples = (spec.pixel_time * spec.img_width as f64 / 1000.0 * self.sample_rate).round() as usize;

                    // 在Green扫描区域的中间检查调频信号特征
                    let green_scan_start = data_start_pos + porch_samples;
                    let green_scan_middle = green_scan_start + green_scan_duration_samples / 2;
                    let window = (green_scan_duration_samples as f64 * 0.3).round() as usize; // 使用30%的扫描区域作为检测窗口

                    // Martin模式的Green扫描应该同时包含1500Hz和2300Hz频率成分（调频信号）
                    let has_1500hz = self.check_freq_at_position(green_scan_middle, 1500.0, 1200.0, window, 3.0, 1e-12);
                    let has_2300hz = self.check_freq_at_position(green_scan_middle, 2300.0, 2000.0, window, 3.0, 1e-12);
                    
                    // Martin模式的独特特征：Green扫描区域应包含调频信号的两个频率端点
                    has_1500hz && has_2300hz
                },

                SstvMode::ScottieS1 | SstvMode::ScottieS2 | SstvMode::ScottieS3 | SstvMode::ScottieS4 | SstvMode::ScottieDx => {
                    // Scottie模式的"正向验证"：确认在Green和Blue通道之间 **存在** 1500Hz的分隔符。
                    // Scottie时序复杂，分隔符在同步脉冲之前，需从Red通道的起点(data_start_pos)回溯。
                    let porch_samples = (spec.porch_time / 1000.0 * self.sample_rate).round() as usize;
                    let sync_samples = (spec.sync_time / 1000.0 * self.sample_rate).round() as usize;
                    let blue_scan_samples = (spec.pixel_time * spec.img_width as f64 / 1000.0 * self.sample_rate).round() as usize;
                    let separator_duration_samples = (spec.septr_time / 1000.0 * self.sample_rate).round() as usize;
                    
                    // 修正：定位到 G-B 分隔符的中心
                    // G-B 分隔符在 B 通道扫描之前
                    let separator_start_pos = data_start_pos
                                    .saturating_sub(porch_samples)
                                    .saturating_sub(sync_samples)
                                    .saturating_sub(blue_scan_samples)
                                    .saturating_sub(separator_duration_samples); // 回溯到分隔符起点
                    
                    let check_center_pos = separator_start_pos + separator_duration_samples / 2;
                    let window = (separator_duration_samples as f64 * 0.8).round() as usize;

                    self.check_freq_at_position(check_center_pos, 1500.0, 1700.0, window, 5.0, 1e-11)
                },

                // 默认情况下，任何未明确定义验证规则的模式都视为验证失败。
                _ => false,
            };
            
            if check_passed {
                successful_checks += 1;
            }
        }

        // 决策：超过半数的抽样检查必须通过，才认为该模式的结构得到确认。
        let required_successes = (inlier_pairs.len() as f32 / 2.0).ceil() as usize;
        successful_checks >= required_successes
    }

    /// 【新增】重构前的简单前导音搜索逻辑（仅用于过滤）
    fn search_for_leader_tone_legacy(&mut self, search_start_sample: usize, spec: &crate::sstv::ModeSpec) -> Result<usize> {
        const LEADER_FREQ: f64 = 1900.0;
        let step = (self.sample_rate * 0.002).round() as usize; // 2ms步长
        let window_size = (self.sample_rate * 0.010).round() as usize; // 10ms窗口
        let search_end = (search_start_sample + (spec.line_time / 1000.0 * self.sample_rate).round() as usize * 10).min(self.samples.len());
    
        let mut consecutive_detections = 0;
        let required_detections = 3;
        
        let mut goertzel_1900 = Goertzel::new(self.sample_rate, LEADER_FREQ, window_size);
        // 创建一个用于比较的非目标频率检测器
        let mut goertzel_noise = Goertzel::new(self.sample_rate, 1500.0, window_size);

        log_info!("LEADER-TONE-LEGACY", "开始搜索1900Hz前导音 (用于过滤)");
        log_info!("LEADER-TONE-LEGACY", "   搜索范围: {} - {} ({:.1}ms)", 
                 search_start_sample, search_end, 
                 (search_end - search_start_sample) as f64 / self.sample_rate * 1000.0);

        for i in (search_start_sample..search_end).step_by(step) {
            let window_end = (i + window_size).min(self.samples.len());
            if window_end <= i { break; }
            
            let window_slice = &self.samples[i..window_end];
            
            goertzel_1900.reset();
            goertzel_noise.reset();
            for &s in window_slice {
                goertzel_1900.process_sample(s);
                goertzel_noise.process_sample(s);
            }
            let energy_1900 = goertzel_1900.get_magnitude_squared();
            let energy_noise = goertzel_noise.get_magnitude_squared();
            
            // 比较目标频率能量和非目标频率能量，更鲁棒
            if energy_1900 > energy_noise * 2.0 && energy_1900 > 1e-6 {
                consecutive_detections += 1;
                if consecutive_detections >= required_detections {
                    let leader_end_pos = i + window_size;
                    log_info!("LEADER-TONE-LEGACY", "✅ 检测到1900Hz前导音，结束于样本 {}", leader_end_pos);
                    return Ok(leader_end_pos);
                }
            } else {
                consecutive_detections = 0;
            }
        }

        Err(SstvError::DecodingError("在初始区域未找到稳定的1900Hz前导音".into()))
    }

    /// 【修复】恢复重构前的鲁棒同步逻辑，支持前导音过滤
    pub(crate) fn find_sync_point_robust(
        &mut self, 
        search_start_sample: usize, 
        num_scans: usize, 
        theoretical_line_duration: usize, 
        pulse_duration_samples: usize, 
        minimum_sync_point_filter: Option<usize>,
        perform_harmonic_check: bool // 新增参数
    ) -> Result<(f64, usize, Vec<(f64, f64)>)> {
        
        log_info!("ROBUST-SYNC", "开始鲁棒同步分析 (重构前逻辑)");
        log_info!("ROBUST-SYNC", "   搜索起始位置: {} ", search_start_sample);
        log_info!("ROBUST-SYNC", "   扫描行数: {}", num_scans);
        log_info!("ROBUST-SYNC", "   理论行长: {} 样本 ({:.1}ms)", 
                 theoretical_line_duration, 
                 theoretical_line_duration as f64 / self.sample_rate * 1000.0);
        if let Some(filter_pos) = minimum_sync_point_filter {
            log_info!("ROBUST-SYNC", "   最小位置过滤: 只使用样本 {} 之后的同步点", filter_pos);
        }

        // 收集多行的同步脉冲数据起点
        let mut collected_data_points = Vec::new();
        let search_window = theoretical_line_duration / 2;
        
        // 扫描多行寻找同步点
        for line_idx in 0..num_scans {
            let theoretical_pulse_start = search_start_sample + line_idx * theoretical_line_duration;
            
            let search_start = theoretical_pulse_start.saturating_sub(search_window);
            let search_end = (theoretical_pulse_start + search_window).min(self.samples.len());
            
            if search_start >= search_end {
                continue;
            }
            
            match self.find_sync_pulse(search_start..search_end, pulse_duration_samples) {
                Ok(pulse_start) => {
                    let data_start = pulse_start + pulse_duration_samples;
                    
                    // 【关键修复】应用最小位置过滤条件，防止在VIS区域找到假信号
                    if let Some(min_pos) = minimum_sync_point_filter {
                        if data_start < min_pos {
                            log_info!("ROBUST-SYNC", "行{}: 数据起点 {} 被最小位置过滤器排除 (< {})", 
                                     line_idx, data_start, min_pos);
                            continue;
                        }
                    }
                    
                    collected_data_points.push(data_start);
                    log_info!("ROBUST-SYNC", "行{}: 数据起点 {} ✅", line_idx, data_start);
            },
            Err(_) => {
                    log_info!("ROBUST-SYNC", "行{}: 未找到同步脉冲", line_idx);
                }
            }
        }

        // 验证阶段 1: 检查收集到的同步点数量。
        // 如果候选项都很少，说明信号质量极差或模式根本不匹配。
        let min_required_points = (num_scans as f32 * 0.4).ceil() as usize;
        if collected_data_points.len() < min_required_points {
            return Err(SstvError::DecodingError(format!(
                "鲁棒同步失败：收集到的有效同步点不足 ({}/{})", 
                collected_data_points.len(), min_required_points
            )));
        }

        log_info!("ROBUST-SYNC", "收集到 {} 个有效数据点", collected_data_points.len());

        // RANSAC + 线性回归 (保持重构后的改进算法)
        let data_points: Vec<(f64, f64)> = collected_data_points
            .iter()
            .enumerate()
            .map(|(line_idx, &data_start)| (line_idx as f64, data_start as f64))
            .collect();

        let mut best_inliers = Vec::new();
        let theoretical_line_duration_f64 = theoretical_line_duration as f64;
        let tolerance = theoretical_line_duration_f64 * 0.03;

        // RANSAC
        for i in 0..data_points.len() {
            for j in (i + 1)..data_points.len() {
                let (x1, y1) = data_points[i];
                let (x2, y2) = data_points[j];
                
                if (x2 - x1).abs() < 1e-9 { continue; }
                
                let slope = (y2 - y1) / (x2 - x1);
                if (slope - theoretical_line_duration_f64).abs() > tolerance { continue; }
                
                let intercept = y1 - slope * x1;
                let mut current_inliers = Vec::new();
                
                for &(x, y) in &data_points {
                    let predicted_y = intercept + slope * x;
                    if (y - predicted_y).abs() < tolerance {
                        current_inliers.push((x, y));
                    }
                }
                
                if current_inliers.len() > best_inliers.len() {
                    best_inliers = current_inliers;
                }
            }
        }

        // 验证阶段 2: 检查RANSAC找到的内群点数量。
        // 内群点是符合线性模型的"好"数据点。如果好数据点太少，说明模型不可靠。
        // 核心修复：要求至少有50%的候选点是内群点，且最少不少于4个。
        let min_inliers = ((collected_data_points.len() as f32 * 0.5).ceil() as usize).max(4);
        if best_inliers.len() < min_inliers {
            return Err(SstvError::DecodingError(format!(
                "RANSAC失败：内群点不足 ({} < {})", best_inliers.len(), min_inliers
            )));
        }

        log_info!("ROBUST-SYNC", "RANSAC找到 {} 个内群点", best_inliers.len());

        // --- 新增：谐波验证逻辑 ---
        if perform_harmonic_check && best_inliers.len() >= 3 {
            log_info!("ROBOT-VERIFY", "开始谐波验证...");
            best_inliers.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
            
            let mut harmonic_pulses_found = 0;
            
            // 为谐波检测（1200Hz vs 1500Hz）准备Goertzel滤波器
            // 窗口大小设为Robot36/72同步脉冲长度的一半，以提高对短脉冲的敏感度
            let harmonic_window_size = (pulse_duration_samples as f64 * 0.5).round() as usize;
            let mut goertzel_1200 = Goertzel::new(self.sample_rate, 1200.0, harmonic_window_size);
            let mut goertzel_1500 = Goertzel::new(self.sample_rate, 1500.0, harmonic_window_size);
            // 【新增修改】增加1900Hz检测器作为额外的噪声/信号参考，提高谐波检测的鲁棒性
            let mut goertzel_1900 = Goertzel::new(self.sample_rate, 1900.0, harmonic_window_size);

            for i in 0..best_inliers.len() - 1 {
                let (_, y1_f) = best_inliers[i];
                let (_, y2_f) = best_inliers[i+1];
                let pulse1_start = (y1_f as usize).saturating_sub(pulse_duration_samples);
                
                let robot36_line_duration = theoretical_line_duration / 2;
                let midpoint = pulse1_start + robot36_line_duration;
                let search_window_harmonic = robot36_line_duration / 5;
                let search_start = midpoint.saturating_sub(search_window_harmonic);
                let search_end = (midpoint + search_window_harmonic).min(self.samples.len());

                if search_start + harmonic_window_size >= search_end { continue; }
                
                let search_area = &self.samples[search_start..search_end];
                let mut found_harmonic_in_gap = false;

                // 在间隙中点附近滑动窗口，寻找1200Hz能量峰值
                for j in (0..=search_area.len() - harmonic_window_size).step_by(2) {
                    let window_slice = &search_area[j..j + harmonic_window_size];
                    
                    goertzel_1200.reset();
                    goertzel_1500.reset();
                    goertzel_1900.reset(); // 【新增修改】重置1900Hz检测器
                    for &s in window_slice {
                        goertzel_1200.process_sample(s);
                        goertzel_1500.process_sample(s);
                        goertzel_1900.process_sample(s); // 【新增修改】处理1900Hz
                    }
                    let energy_1200 = goertzel_1200.get_magnitude_squared();
                    let energy_1500 = goertzel_1500.get_magnitude_squared();
                    let energy_1900 = goertzel_1900.get_magnitude_squared(); // 【新增修改】获取1900Hz能量

                    // 【逻辑升级】核心判断：1200Hz能量必须显著高于1500Hz和1900Hz，才能被认为是谐波脉冲
                    if energy_1200 > 1e-10 && energy_1200 > energy_1500 * 2.0 && energy_1200 > energy_1900 * 2.0 {
                        log_warn!("ROBOT-VERIFY", "在样本 {:.0} 和 {:.0} 之间的中点附近发现谐波脉冲 (疑似Robot36或MartinM2)", y1_f, y2_f);
                        found_harmonic_in_gap = true;
                        break;
                    }
                }
                
                if found_harmonic_in_gap {
                    harmonic_pulses_found += 1;
                }
            }
            
            // 验证失败的条件: 如果超过1/3的间隙被认为是坏的，则验证失败。
            let max_allowed_bad_gaps = (best_inliers.len() as f32 / 3.0).floor() as usize;
            if harmonic_pulses_found > max_allowed_bad_gaps {
                return Err(SstvError::DecodingError(format!(
                    "谐波验证失败 ({} 个错误间隙 > 允许的 {} 个)。可能是Robot36/72模式混淆。", 
                    harmonic_pulses_found, max_allowed_bad_gaps
                )));
            }
            log_info!("ROBOT-VERIFY", "谐波验证通过 ({} 个错误间隙 <= 允许的 {} 个)。", harmonic_pulses_found, max_allowed_bad_gaps);
        }
        // --- 谐波验证结束 ---

        // 线性回归
        let n = best_inliers.len() as f64;
        let (sum_x, sum_y, sum_xy, sum_x2) = best_inliers
            .iter()
            .fold((0.0, 0.0, 0.0, 0.0), |acc, &(x, y)| {
                (acc.0 + x, acc.1 + y, acc.2 + x * y, acc.3 + x * x)
            });

        let denominator = n * sum_x2 - sum_x * sum_x;
        if denominator.abs() < 1e-9 {
            let first = best_inliers.first().unwrap();
            let last = best_inliers.last().unwrap();
            let estimated_slope = (last.1 - first.1) / (last.0 - first.0);
            return Ok((estimated_slope, first.1 as usize, Vec::new()));
        }

        let precise_line_duration = (n * sum_xy - sum_x * sum_y) / denominator;

        // 验证阶段 3: 检查最终计算出的行长与理论值的偏差。
        // 这是最后的保险，确保即使通过了RANSAC，结果也不能偏离理论太远。
        let deviation_percent = ((precise_line_duration - theoretical_line_duration as f64) / theoretical_line_duration as f64).abs() * 100.0;
        let max_deviation_percent = 2.0; // 最终结果的容忍度设为 2%
        
        if deviation_percent > max_deviation_percent {
            return Err(SstvError::DecodingError(format!(
                "结果验证失败：计算行长({:.1}ms)与理论({:.1}ms)偏差过大({:.1}%>{:.1}%)",
                precise_line_duration / self.sample_rate * 1000.0,
                theoretical_line_duration as f64 / self.sample_rate * 1000.0,
                deviation_percent,
                max_deviation_percent
            )));
        }

        log_info!("ROBUST-SYNC", "线性回归结果:");
        log_info!("ROBUST-SYNC", "   精确行长: {:.2} 样本 ({:.2}ms)", 
                 precise_line_duration, 
                 precise_line_duration / self.sample_rate * 1000.0);

        // 关键一步：找到第一个在RANSAC内群中的点，并将其作为起始点
        best_inliers.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        let first_line_pos = best_inliers
            .first()
            .map(|&(_, y)| y as usize)
            .ok_or_else(|| SstvError::DecodingError("RANSAC成功，但未能找到有效的起始点".into()))?;

        Ok((precise_line_duration, first_line_pos, best_inliers))
    }

    /// 【新增辅助函数1】智能确定搜索起始位置
    #[allow(dead_code)]
    fn determine_search_start_position(&self, vis_end_sample: usize, spec: &crate::sstv::ModeSpec) -> usize {
        // 根据模式特点确定最佳搜索起始位置
        match spec.mode {
            crate::sstv::SstvMode::MartinM1 | crate::sstv::SstvMode::MartinM2 => {
                // Martin模式：VIS后通常有短暂的前导音
                vis_end_sample + ((10.0 / 1000.0) * self.sample_rate).round() as usize
            },
            crate::sstv::SstvMode::ScottieS1 | crate::sstv::SstvMode::ScottieS2 | crate::sstv::SstvMode::ScottieDx => {
                // Scottie模式：VIS后立即有前导音
                vis_end_sample + ((5.0 / 1000.0) * self.sample_rate).round() as usize
            },
            crate::sstv::SstvMode::Robot36 | crate::sstv::SstvMode::Robot72 => {
                // Robot模式：VIS后有较长的前导音
                vis_end_sample + ((8.0 / 1000.0) * self.sample_rate).round() as usize
            },
            _ => {
                // 其他模式使用通用策略
                vis_end_sample + ((10.0 / 1000.0) * self.sample_rate).round() as usize
            }
        }
    }

    /// 【新增辅助函数2】统一的第0行同步脉冲定位
    #[allow(dead_code)]
    fn find_first_sync_pulse_position(&mut self, search_start: usize, spec: &crate::sstv::ModeSpec) -> Result<usize> {
        let pulse_duration_samples = (spec.sync_time / 1000.0 * self.sample_rate).round() as usize;
        let max_search_duration = (spec.line_time * 1.5 / 1000.0 * self.sample_rate).round() as usize;
        let search_end = (search_start + max_search_duration).min(self.samples.len());

        log_info!("SYNC-SEARCH", "开始搜索第0行同步脉冲");
        log_info!("SYNC-SEARCH", "   搜索范围: {} - {} (约 {:.1}秒)", 
                 search_start, search_end, max_search_duration as f64 / self.sample_rate);

        match self.find_sync_pulse(search_start..search_end, pulse_duration_samples) {
            Ok(pulse_start) => {
                let pulse_end = pulse_start + pulse_duration_samples;
                log_info!("SYNC-SEARCH", "✅ 找到第0行同步脉冲: {} - {} (脉冲中心: {})", 
                         pulse_start, pulse_end, pulse_start + pulse_duration_samples/2);
                Ok(pulse_end) // 返回数据起始位置
            },
            Err(e) => {
                log_error!("SYNC-SEARCH", "❌ 未找到第0行同步脉冲: {:?}", e);
                Err(e)
            }
        }
    }

    /// 同步脉冲检测函数（从mode_decoders.rs适配）
    fn find_sync_pulse(&mut self, search_range: std::ops::Range<usize>, pulse_duration_samples: usize) -> Result<usize> {
        if search_range.end > self.samples.len() || search_range.start >= search_range.end {
            return Err(SstvError::InvalidData(format!("无效的同步脉冲搜索范围: {:?}", search_range)));
        }
        let search_area = &self.samples[search_range.clone()];
        if search_area.len() < pulse_duration_samples {
            return Err(SstvError::InvalidData("搜索范围小于脉冲持续时间".into()));
        }

        let mut goertzel_1200 = Goertzel::new(self.sample_rate, 1200.0, pulse_duration_samples);
        let mut best_candidate_index = 0;
        let mut max_energy = 0.0;

        // 使用Goertzel算法在滑动窗口中寻找能量最强的点
        for i in (0..=search_area.len() - pulse_duration_samples).step_by(1) {
            let window_slice = &search_area[i..i + pulse_duration_samples];
            goertzel_1200.reset();
            for &s in window_slice {
                goertzel_1200.process_sample(s);
            }
            let energy = goertzel_1200.get_magnitude_squared();

            if energy > max_energy {
                max_energy = energy;
                best_candidate_index = search_range.start + i;
            }
        }

        // 使用通用的能量阈值
        let energy_threshold = 1e-9;
        
        if max_energy < energy_threshold {
            return Err(SstvError::DecodingError("在精细搜索中未找到足够能量的同步脉冲".into()));
        }

        let pulse_start_index = best_candidate_index;
        log_info!("SYNC", "Goertzel找到同步脉冲起始点 @ {}", pulse_start_index);
        
        Ok(pulse_start_index)
    }

    /// 【重构】直接搜索VIS后的第一个同步脉冲（备用策略）
    fn find_first_sync_after_vis(&mut self, vis_end_sample: usize, spec: &crate::sstv::ModeSpec) -> Result<(usize, f64)> {
        let pulse_duration_samples = (spec.sync_time / 1000.0 * self.sample_rate).round() as usize;
        
        // 智能搜索窗口：根据模式调整搜索范围
        let search_duration_ms = match spec.mode {
            crate::sstv::SstvMode::MartinM1 | crate::sstv::SstvMode::MartinM2 => 200.0, // Martin模式搜索200ms
            crate::sstv::SstvMode::ScottieDx => 150.0, // ScottieDx搜索150ms
            crate::sstv::SstvMode::Robot36 | crate::sstv::SstvMode::Robot72 => 250.0, // Robot模式搜索250ms  
            _ => 180.0, // 其他模式默认180ms
        };
        
        let max_search_samples = (search_duration_ms / 1000.0 * self.sample_rate).round() as usize;
        let search_end = (vis_end_sample + max_search_samples).min(self.samples.len());

        log_info!("SYNC-FALLBACK", "开始直接搜索第一个同步脉冲 (备用策略)");
        log_info!("SYNC-FALLBACK", "   搜索范围: {} - {} ({:.1}ms)", 
                 vis_end_sample, search_end, search_duration_ms);
        log_info!("SYNC-FALLBACK", "   脉冲长度: {} 样本 ({:.1}ms)", 
                 pulse_duration_samples, spec.sync_time);

        // 使用改进的搜索策略：分段搜索 + 质量评估
        let mut best_candidate = None;
        let mut best_quality_score = 0.0;
        
        // 分段搜索：优先搜索更靠近VIS的区域
        let search_segments = vec![
            (vis_end_sample, vis_end_sample + max_search_samples / 3),  // 前1/3
            (vis_end_sample + max_search_samples / 3, vis_end_sample + max_search_samples * 2 / 3), // 中1/3  
            (vis_end_sample + max_search_samples * 2 / 3, search_end), // 后1/3
        ];

        for (segment_idx, (seg_start, seg_end)) in search_segments.iter().enumerate() {
            if *seg_start >= *seg_end { continue; }
            
            match self.find_sync_pulse(*seg_start..*seg_end, pulse_duration_samples) {
                Ok(pulse_start) => {
                    let data_start = pulse_start + pulse_duration_samples;
                    
                    // 质量评估：距离VIS越近，质量分越高
                    let distance_score = 1.0 / ((pulse_start - vis_end_sample) as f64 + 1.0);
                    let segment_bonus = match segment_idx {
                        0 => 2.0, // 前段加分
                        1 => 1.5, // 中段中等
                        2 => 1.0, // 后段基础分
                        _ => 1.0,
                    };
                    let quality_score = distance_score * segment_bonus;
                    
                    log_info!("SYNC-FALLBACK", "段{}: 找到同步脉冲 @ {} (数据起点: {}, 质量: {:.3})", 
                             segment_idx + 1, pulse_start, data_start, quality_score);
                    
                    if quality_score > best_quality_score {
                        best_quality_score = quality_score;
                        best_candidate = Some((pulse_start, data_start));
                    }
                },
                Err(_) => {
                    log_info!("SYNC-FALLBACK", "段{}: 未找到同步脉冲", segment_idx + 1);
                }
            }
        }

        match best_candidate {
            Some((pulse_start, data_start)) => {
                log_info!("SYNC-FALLBACK", "✅ 最佳同步脉冲: 起始 {}, 数据起点 {} (质量: {:.3})", 
                         pulse_start, data_start, best_quality_score);
                Ok((pulse_start, best_quality_score)) // 返回脉冲起始位置和质量分
            },
            None => {
                log_error!("SYNC-FALLBACK", "❌ 在 {:.1}ms 搜索窗口内未找到任何同步脉冲", search_duration_ms);
                Err(SstvError::DecodingError(format!(
                    "备用策略失败：在VIS后 {:.1}ms 内未找到同步脉冲", search_duration_ms
                )))
            }
        }
    }

    /// 【重新设计】识别所有可能的SSTV模式（支持全部22种）
    #[allow(dead_code)]
    fn identify_all_possible_modes(&self, line_duration_ms: usize) -> Vec<(SstvMode, f64, f64)> {
        // 扩大容差范围，考虑采样率误差和信号质量问题
        let tolerance_percent = 0.12; // 12%容差，比VIS检测更宽松
        
        // 通过遍历所有VIS码获取完整的模式列表（包含所有22种模式）
        let all_modes: Vec<SstvMode> = (0..=255)
            .filter_map(SstvMode::from_vis_code)
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();

        let mut matches = Vec::new();
        
        log_info!("MODE-IDENTIFY", "🔍 开始识别SSTV模式 (22种候选):");
        log_info!("MODE-IDENTIFY", "   - 测量周期: {}ms", line_duration_ms);
        log_info!("MODE-IDENTIFY", "   - 识别容差: {:.1}%", tolerance_percent * 100.0);
        
        for mode in all_modes {
            let spec = mode.get_spec();
            
            // 跳过未实现的模式（line_time为0）
            if spec.line_time <= 0.0 {
                continue;
            }
            
            let expected_ms = spec.line_time;
            let diff_percent = ((line_duration_ms as f64 - expected_ms) / expected_ms).abs();
            
            if diff_percent <= tolerance_percent {
                // 计算置信度：误差越小，置信度越高
                let confidence = 1.0 - (diff_percent / tolerance_percent);
                matches.push((mode, confidence, expected_ms));
                
                log_info!("MODE-IDENTIFY", "   ✅ 候选: {:?} (VIS: {}, 期望: {:.1}ms, 误差: {:.2}%, 置信度: {:.3})", 
                         mode, spec.vis_code, expected_ms, diff_percent * 100.0, confidence);
            } else {
                // 可选：显示接近但未通过的模式（用于调试）
                if diff_percent <= tolerance_percent * 1.5 {
                    log_warn!("MODE-IDENTIFY", "   ⚠️  接近: {:?} (期望: {:.1}ms, 误差: {:.2}% > {:.1}%)", 
                             mode, expected_ms, diff_percent * 100.0, tolerance_percent * 100.0);
                }
            }
        }

        if matches.is_empty() {
            log_error!("MODE-IDENTIFY", "❌ 无匹配模式 (周期: {}ms, 容差: {:.1}%)", 
                     line_duration_ms, tolerance_percent * 100.0);
            return Vec::new();
        }

        // 按置信度从高到低排序
        matches.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        
        log_info!("MODE-IDENTIFY", "📊 识别结果汇总 ({} 个匹配):", matches.len());
        for (i, (mode, confidence, expected_ms)) in matches.iter().enumerate() {
            let supported = SstvMode::all_modes().contains(mode);
            log_info!("MODE-IDENTIFY", "   {}. {:?} (置信度: {:.3}, 期望: {:.1}ms) {}", 
                     i + 1, mode, confidence, expected_ms,
                     if supported { "✅可解码" } else { "⚠️仅识别" });
        }
        
        matches
    }

    /// 【保留但简化】获取最佳匹配模式（向后兼容）
    #[allow(dead_code)]
    fn match_duration_to_mode(&self, line_duration_ms: usize) -> Option<SstvMode> {
        let identified_modes = self.identify_all_possible_modes(line_duration_ms);
        identified_modes.first().map(|(mode, _, _)| *mode)
    }

    /// 【保留但重新实现】获取候选模式列表（向后兼容）
    #[allow(dead_code)]
    fn get_candidate_modes_for_duration(&self, line_duration_ms: usize) -> Vec<SstvMode> {
        let identified_modes = self.identify_all_possible_modes(line_duration_ms);
        identified_modes.into_iter()
            .take(5)  // 最多返回5个候选
            .map(|(mode, _, _)| mode)
            .collect()
    }

    /// 解码完整SSTV信号（标准线性解码流程）
    fn decode_complete_sstv_signal(&mut self, mode: SstvMode, vis_end_position: usize) -> Result<(SstvMode, Vec<u8>)> {
        log_info!("COMPLETE-SIGNAL", "开始完整SSTV信号解码流程");
        
        let spec = mode.get_spec();
        let line_duration_samples = (spec.line_time / 1000.0 * self.sample_rate).round() as usize;
        let pulse_duration_samples = (spec.sync_time / 1000.0 * self.sample_rate).round() as usize;

        // Scottie模式特殊处理：需要跳过第一个"Starting sync pulse" 
        let is_scottie_mode = matches!(mode, SstvMode::ScottieS1 | SstvMode::ScottieS2 | SstvMode::ScottieDx);
        
        if is_scottie_mode {
            log_info!("SCOTTIE-FIX", "检测到Scottie模式，执行特殊时序处理");
            
            // 第一步：找到第一个Starting sync pulse（分隔符，不用于解码）
            match self.find_first_sync_after_vis(vis_end_position, &spec) {
                Ok((starting_sync_pos, _)) => {
                    log_info!("SCOTTIE-FIX", "找到Starting sync pulse @ {} (跳过，仅用作分隔符)", starting_sync_pos);
                    
                    // 第二步：从Starting sync pulse后寻找真正的第一行数据区域
                    // Scottie时序：Starting sync -> Green scan -> Separator -> Blue scan -> Real sync -> Porch -> Red scan
                    let green_scan_duration = (spec.img_width as f64 * spec.pixel_time / 1000.0 * self.sample_rate).round() as usize;
                    let separator_duration = (spec.septr_time / 1000.0 * self.sample_rate).round() as usize;
                    let blue_scan_duration = green_scan_duration; // 相同长度
                    
                    // 计算第一个真正同步脉冲的理论位置
                    let first_real_sync_theory = starting_sync_pos + pulse_duration_samples + 
                        green_scan_duration + separator_duration + blue_scan_duration;
                    
                    log_info!("SCOTTIE-FIX", "第一个真正同步脉冲理论位置: {} (Starting sync + {} + Green + Sep + Blue)", 
                             first_real_sync_theory, pulse_duration_samples);
                    
                    // 第三步：在理论位置附近搜索真正的同步脉冲
                    let search_window = line_duration_samples / 8; // 较小搜索窗口
                    let search_start = first_real_sync_theory.saturating_sub(search_window);
                    let search_end = (first_real_sync_theory + search_window).min(self.samples.len());
                    
                    match self.find_sync_pulse(search_start..search_end, pulse_duration_samples) {
                        Ok(real_sync_pos) => {
                            let real_data_start = real_sync_pos + pulse_duration_samples;
                            log_info!("SCOTTIE-FIX", "✅ 找到第一个真正同步脉冲 @ {} (数据起点: {})", 
                                     real_sync_pos, real_data_start);
                            
                            // 第四步：使用真正的同步位置执行鲁棒同步优化
                            if let Ok((precise_duration, first_line_pos, _inliers)) = self.find_sync_point_robust(
                                real_data_start,
                                6, // Scottie模式扫描6行进行优化
                                line_duration_samples,
                                pulse_duration_samples,
                                Some(vis_end_position), // 使用VIS结束位置作为最小过滤条件
                                false // 在VIS解码中不进行谐波检查
                            ) {
                                log_info!("SCOTTIE-FIX", "🎯 Scottie模式鲁棒同步成功:");
                                log_info!("SCOTTIE-FIX", "   - 精确行长: {:.2} 样本", precise_duration);
                                log_info!("SCOTTIE-FIX", "   - 数据起点: {} 样本", first_line_pos);
                                
                                // 第五步：初始化解码器并开始解码
                                let mut decoder = ModeDecoder::new(self.sample_rate, mode);
                                decoder.initialize_flywheel(first_line_pos, precise_duration, 0);
                    
                                if decoder.decode_from_flywheel(self.samples).is_ok() {
                                    self.state = HubState::Finished;
                                    return Ok((mode, decoder.get_image_buffer().clone()));
                                } else {
                                    return Err(SstvError::DecodingError("Scottie模式飞轮解码失败".into()));
                                }
                            } else {
                                return Err(SstvError::DecodingError("Scottie模式鲁棒同步失败".into()));
                            }
                        },
                        Err(_) => {
                            log_error!("SCOTTIE-FIX", "❌ 未找到真正的第一个同步脉冲");
                            return Err(SstvError::DecodingError("Scottie模式第一个真实同步脉冲定位失败".into()));
                        }
                    }
                },
                Err(e) => {
                    log_error!("SCOTTIE-FIX", "❌ 未找到Starting sync pulse: {:?}", e);
                    return Err(SstvError::DecodingError("Scottie模式Starting sync pulse定位失败".into()));
                }
            }
        } else {
            // 非Scottie模式：保持原有逻辑
            match self.find_first_sync_after_vis(vis_end_position, &spec) {
                Ok((first_sync_start, quality_score)) => {
                    log_info!("COMPLETE-SIGNAL", "✅ 找到第一个同步脉冲: {} (质量: {:.3})", first_sync_start, quality_score);
            
                    // 修复PD120图像顶部倾斜问题的核心逻辑
                    let (robust_search_anchor, pd120_backtrack_lines) = if mode == SstvMode::Pd120 {
                        // PD120-FIX-V2: 为了获得更稳定的行周期，我们从更靠后的图像第6行（即第4个信号行，0-indexed=3）开始搜索。
                        // 这样可以避开信号开头可能存在的抖动。
                        let start_signal_line_index = 3; // 对应图像行 6 和 7
                        let theoretical_start = first_sync_start + start_signal_line_index * line_duration_samples;
                        log_info!("PD120-FIX", "跳过前几个同步脉冲，从理论上的第 {} 信号行 (图像第 {} 行) 位置 {} 开始搜索鲁棒同步点。", 
                                 start_signal_line_index + 1, // 日志中用1-based
                                 start_signal_line_index * 2, // 日志中用0-based
                                 theoretical_start);
                        (theoretical_start, start_signal_line_index)
                    } else {
                        (first_sync_start + pulse_duration_samples, 0)
                    };
            
                    // 第二步：执行鲁棒同步优化
                    if let Ok((precise_duration, mut first_line_pos, _inliers)) = self.find_sync_point_robust(
                        robust_search_anchor,
                        8, // 扫描8行进行优化
                        line_duration_samples,
                        pulse_duration_samples,
                        None, // 完整信号无需前导音过滤
                        false // 在VIS解码中不进行谐波检查
                    ) {
                        log_info!("COMPLETE-SIGNAL", "🎯 鲁棒同步成功:");
                        log_info!("COMPLETE-SIGNAL", "   - 精确行长: {:.2} 样本", precise_duration);
                        log_info!("COMPLETE-SIGNAL", "   - 数据起点(未校正): {} 样本", first_line_pos);
            
                        // PD120-FIX: 从鲁棒同步点回溯，找到真正的第0行起点
                        if mode == SstvMode::Pd120 {
                            // 鲁棒搜索是从一个靠后的信号行开始的。
                            // 因此，`first_line_pos` 是该靠后行的起始位置。
                            // 我们需要回溯 `pd120_backtrack_lines` 个行周期，来计算出信号第0行的理论起始位置。
                            let original_pos = first_line_pos;
                            first_line_pos = (original_pos as f64 - pd120_backtrack_lines as f64 * precise_duration).round() as usize;
                            log_info!("PD120-FIX", "从信号第{}行(图像第{}行)的优化起点 {} 回溯, 得到第0行理论起点: {}", 
                                     pd120_backtrack_lines + 1, // 日志中用1-based
                                     pd120_backtrack_lines * 2, // 日志中用0-based
                                     original_pos, 
                                     first_line_pos);
                        }
            
                        // 第三步：初始化解码器并开始解码
                        let mut decoder = ModeDecoder::new(self.sample_rate, mode);
                        decoder.initialize_flywheel(first_line_pos, precise_duration, 0);
            
                        if decoder.decode_from_flywheel(self.samples).is_ok() {
                            self.state = HubState::Finished;
                            return Ok((mode, decoder.get_image_buffer().clone()));
                        } else {
                            return Err(SstvError::DecodingError("完整信号飞轮解码失败".into()));
                        }
                    } else {
                        return Err(SstvError::DecodingError("完整信号鲁棒同步失败".into()));
                    }
                },
                Err(e) => {
                    log_error!("COMPLETE-SIGNAL", "❌ 未找到第一个同步脉冲: {:?}", e);
                    return Err(SstvError::DecodingError("完整信号第一个同步脉冲定位失败".into()));
                }
            }
        }
    }

    /// 解码不完整SSTV信号（中途解码方案）
    #[allow(dead_code)] // 保留此函数，重构完成后统一清理
    fn decode_incomplete_sstv_signal(&mut self, mode: SstvMode, _vis_end_position: usize) -> Result<(SstvMode, Vec<u8>)> {
        log_info!("INCOMPLETE-SIGNAL", "开始不完整SSTV信号解码流程");
        log_info!("INCOMPLETE-SIGNAL", "由于信号不完整，将使用中途识别算法进行鲁棒解码");
        
        // 对于不完整信号，我们无法完全信任VIS码的位置
        // 使用同步脉冲周期检测作为主要识别手段，VIS码作为辅助验证
        // TODO: 未来可能需要使用 _vis_end_position 参数进行位置验证
        
        let sync_events = self.detect_sync_events();
        if let Some(stable_sync) = sync_events.into_iter().find(|e| matches!(e, SignalEvent::StableSyncDetected { .. })) {
            if let SignalEvent::StableSyncDetected { line_duration_ms, current_sync_pos, confidence } = stable_sync {
                log_info!("INCOMPLETE-SIGNAL", "✅ 检测到稳定同步脉冲周期: {}ms (置信度: {:.3})", line_duration_ms, confidence);
                
                // 验证同步脉冲周期是否与VIS码识别的模式匹配
                let spec = mode.get_spec();
                let expected_period_ms = spec.line_time;
                let period_diff_percent = ((line_duration_ms as f64 - expected_period_ms) / expected_period_ms).abs();
                
                if period_diff_percent <= 0.15 { // 15%容差
                    log_info!("INCOMPLETE-SIGNAL", "✅ 同步周期与VIS模式匹配 (误差: {:.1}%)", period_diff_percent * 100.0);
                    
                    // 使用同步脉冲位置作为起点进行解码
                    match self.decode_from_sync(mode.clone(), current_sync_pos) {
                        Ok((decoded_mode, image_data)) => {
                            log_info!("INCOMPLETE-SIGNAL", "✅ 不完整信号解码成功!");
                            return Ok((decoded_mode, image_data));
                        },
                        Err(decode_err) => {
                            log_error!("INCOMPLETE-SIGNAL", "❌ 不完整信号解码失败: {:?}", decode_err);
                        }
                    }
                } else {
                    log_warn!("INCOMPLETE-SIGNAL", "⚠️  同步周期与VIS模式不匹配 (误差: {:.1}% > 15%)", period_diff_percent * 100.0);
                    log_info!("INCOMPLETE-SIGNAL", "🔄 尝试使用周期匹配的模式替代");
                    
                    // 尝试用周期匹配的模式
                    let identified_modes = self.identify_all_possible_modes(line_duration_ms);
                    for (candidate_mode, _mode_confidence, _) in &identified_modes {
                        if SstvMode::all_modes().contains(candidate_mode) {
                            log_info!("INCOMPLETE-SIGNAL", "🎯 尝试周期匹配模式: {:?} (置信度: {:.3})", candidate_mode, _mode_confidence);
                            
                            match self.decode_from_sync(candidate_mode.clone(), current_sync_pos) {
                                Ok((decoded_mode, image_data)) => {
                                    log_info!("INCOMPLETE-SIGNAL", "✅ 周期匹配模式解码成功!");
                                    return Ok((decoded_mode, image_data));
                                },
                                Err(_) => continue,
                            }
                        }
                    }
                }
            }
        }
        
        log_error!("INCOMPLETE-SIGNAL", "❌ 所有不完整信号解码策略均失败");
        Err(SstvError::DecodingError("不完整SSTV信号解码失败".into()))
    }

    /// 【新增】并行检测VIS和同步事件
    pub fn detect_parallel(&mut self) -> Result<ParallelDetectionResults> {
        log_info!("PARALLEL", "🚀 启动并行检测系统");
        
        let total_start = Instant::now();
        
        // 准备共享数据（只读访问）
        let samples_arc = Arc::new(self.samples);
        let sample_rate = self.sample_rate;
        
        // 使用rayon并行执行VIS和同步检测
        let (vis_result, sync_result): (Result<Vec<SignalEvent>>, Vec<SignalEvent>) = rayon::join(
            || {
                // VIS检测线程
                let start = Instant::now();
                log_info!("PARALLEL-VIS", "🔍 开始VIS码检测...");
                
                let mut vis_detector = VisDetector::new(sample_rate as u32);
                let result = vis_detector.detect_all_vis_events(&samples_arc);
                
                let duration = start.elapsed().as_secs_f64() * 1000.0;
                log_info!("PARALLEL-VIS", "✅ VIS检测完成，耗时: {:.2}ms", duration);
                
                result
            },
            || {
                // 同步检测线程
                let start = Instant::now();
                log_info!("PARALLEL-SYNC", "🔍 开始同步脉冲检测...");
                
                let mut sync_detector = SyncDetector::new(sample_rate as u32);
                let result = sync_detector.process_chunk(&samples_arc, 0);
                
                let duration = start.elapsed().as_secs_f64() * 1000.0;
                log_info!("PARALLEL-SYNC", "✅ 同步检测完成，耗时: {:.2}ms", duration);
                
                result
            }
        );
        
        let total_time = total_start.elapsed().as_secs_f64() * 1000.0;
        
        // 处理检测结果
        let vis_events = vis_result.unwrap_or_else(|e| {
            log_error!("PARALLEL-VIS", "❌ VIS检测失败: {:?}", e);
            Vec::new()
        });
        
        let sync_events = sync_result;
        
        // 计算并行效率（理论时间 vs 实际时间）
        let theoretical_serial_time = 
            self.performance_stats.vis_detection_time_ms + self.performance_stats.sync_detection_time_ms;
        let parallel_efficiency = if total_time > 0.0 {
            (theoretical_serial_time / total_time).min(2.0) // 最大2倍加速
        } else {
            1.0
        };
        
        log_info!("PARALLEL", "📊 并行检测性能报告:");
        log_info!("PARALLEL", "   - 总耗时: {:.2}ms", total_time);
        log_info!("PARALLEL", "   - VIS事件数: {}", vis_events.len());
        log_info!("PARALLEL", "   - 同步事件数: {}", sync_events.len());
        log_info!("PARALLEL", "   - 并行效率: {:.2}x", parallel_efficiency);
        
        Ok(ParallelDetectionResults {
            vis_events,
            sync_events,
            vis_detection_time: self.performance_stats.vis_detection_time_ms,
            sync_detection_time: self.performance_stats.sync_detection_time_ms,
            parallel_efficiency,
        })
    }

    /// 【重构】智能事件融合和优先级决策
    pub fn fuse_detection_results(&self, results: &ParallelDetectionResults) -> Vec<SignalEvent> {
        log_info!("FUSION", "🧠 开始智能事件融合");
        
        let mut fused_events = Vec::new();
        
        // 第一优先级：完整VIS信号
        let complete_vis_events: Vec<_> = results.vis_events.iter()
            .filter(|e| matches!(e, SignalEvent::CompleteVisCodeDetected { .. }))
            .collect();
            
        if !complete_vis_events.is_empty() {
            log_info!("FUSION", "✅ 发现 {} 个完整VIS信号，最高优先级", complete_vis_events.len());
            fused_events.extend(complete_vis_events.into_iter().cloned());
            return fused_events;
        }
        
        // 第二优先级：不完整VIS信号 + 同步验证
        let incomplete_vis_events: Vec<_> = results.vis_events.iter()
            .filter(|e| matches!(e, SignalEvent::IncompleteVisCodeDetected { .. }))
            .collect();
            
        if !incomplete_vis_events.is_empty() && !results.sync_events.is_empty() {
            log_info!("FUSION", "🔍 发现不完整VIS信号，进行同步验证");
            
            for vis_event in &incomplete_vis_events {
                if let SignalEvent::IncompleteVisCodeDetected { mode, end_position, confidence } = vis_event {
                    // 验证同步脉冲周期是否与VIS模式匹配
                    for sync_event in &results.sync_events {
                        if let SignalEvent::StableSyncDetected { line_duration_ms, confidence: sync_confidence, .. } = sync_event {
                            let spec = mode.get_spec();
                            let expected_period = spec.line_time;
                            let period_error = ((*line_duration_ms as f64 - expected_period) / expected_period).abs();
                            
                            if period_error <= 0.15 { // 15%容差
                                let combined_confidence = (confidence + sync_confidence) / 2.0;
                                log_info!("FUSION", "✅ VIS-同步验证通过: {:?}, 周期误差: {:.1}%, 综合置信度: {:.3}", 
                                         mode, period_error * 100.0, combined_confidence);
                                
                                // 创建验证后的事件
                                fused_events.push(SignalEvent::IncompleteVisCodeDetected {
                                    mode: *mode,
                                    end_position: *end_position,
                                    confidence: combined_confidence,
                                });
                                return fused_events;
                            }
                        }
                    }
                }
            }
            
            // 如果验证失败，仍然使用不完整VIS信号（降级处理）
            log_warn!("FUSION", "⚠️  VIS-同步验证失败，使用降级VIS信号");
            fused_events.extend(incomplete_vis_events.into_iter().cloned());
            return fused_events;
        }
        
        // 第三优先级：仅同步信号（中途识别）
        if !results.sync_events.is_empty() {
            log_info!("FUSION", "🎯 使用同步信号进行中途识别");
            fused_events.extend(results.sync_events.iter().cloned());
        }
        
        log_info!("FUSION", "📊 融合结果: {} 个优先事件", fused_events.len());
        fused_events
    }

    /// 【重构】基于并行检测的自动解码
    pub fn decode_auto_parallel(&mut self) -> Result<(SstvMode, Vec<u8>)> {
        if let HubState::Listening = self.state {
            log_info!("HUB-PARALLEL", "状态: Listening. 开始并行情报搜集...");
            
            // 步骤1：并行检测
            let detection_results = self.detect_parallel()?;
            
            // 步骤2：智能融合
            let fused_events = self.fuse_detection_results(&detection_results);
            
            // 步骤3：基于融合结果执行解码决策
            for event in fused_events {
                match event {
                    SignalEvent::CompleteVisCodeDetected { mode, end_position, .. } => {
                        log_info!("HUB-PARALLEL", "决策: 完整VIS信号解码");
                        return self.decode_complete_sstv_signal(mode, end_position);
                    },
                    SignalEvent::IncompleteVisCodeDetected { mode, end_position, .. } => {
                        log_info!("HUB-PARALLEL", "决策: 不完整VIS信号解码");
                        return self.decode_incomplete_sstv_signal(mode, end_position);
                    },
                    SignalEvent::StableSyncDetected { line_duration_ms, current_sync_pos, confidence } => {
                        log_info!("HUB-PARALLEL", "决策: 中途识别解码");
                        return self.execute_mid_stream_recognition(line_duration_ms, current_sync_pos, confidence);
                    },
                    _ => continue,
                }
            }
        }
        
        Err(SstvError::VisCodeError("并行检测：所有信号识别策略均失败".to_string()))
    }

    /// 【辅助函数】执行中途识别逻辑
    fn execute_mid_stream_recognition(&mut self, line_duration_ms: usize, current_sync_pos: usize, confidence: f32) -> Result<(SstvMode, Vec<u8>)> {
        log_info!("MID-STREAM-PARALLEL", "✅ 检测到稳定的同步脉冲周期:");
        log_info!("MID-STREAM-PARALLEL", "   - 周期: {}ms", line_duration_ms);
        log_info!("MID-STREAM-PARALLEL", "   - 置信度: {:.3}", confidence);
        log_info!("MID-STREAM-PARALLEL", "   - 当前同步位置: {} 样本", current_sync_pos);
        
        // 识别可能的SSTV模式
        let identified_modes = self.identify_all_possible_modes(line_duration_ms);
        
        if identified_modes.is_empty() {
            return Err(SstvError::VisCodeError("周期识别失败：无法匹配任何已知SSTV模式".to_string()));
        }
        
        // 尝试解码支持的模式
        let supported_modes = SstvMode::all_modes();
        for (mode, _mode_confidence, _) in &identified_modes {
            if supported_modes.contains(mode) {
                log_info!("MID-STREAM-PARALLEL", "🎯 尝试解码模式: {:?}", mode);
                
                match self.decode_from_sync(mode.clone(), current_sync_pos) {
                    Ok((decoded_mode, image_data)) => {
                        log_info!("MID-STREAM-PARALLEL", "✅ 并行中途识别解码成功!");
                        return Ok((decoded_mode, image_data));
                    },
                    Err(_) => continue,
                }
            }
        }
        
        Err(SstvError::DecodingError("并行中途识别：所有模式解码均失败".to_string()))
    }

    /// 【新增】获取性能统计
    pub fn get_performance_stats(&self) -> &PerformanceStats {
        &self.performance_stats
    }

    /// 生成详细的解码报告
    pub fn generate_decoding_report(&self, decode_result: &Result<(SstvMode, Vec<u8>)>) -> DecodingReport {
        log_info!("REPORT", "开始生成解码报告");

        let mut report = DecodingReport {
            mode: decode_result.as_ref().ok().map(|(mode, _)| *mode),
            signal_integrity: SignalIntegrity::Unknown,
            vis_detection: self.generate_vis_report(),
            sync_analysis: self.generate_sync_report(),
            decoding_performance: self.generate_performance_report(),
            signal_quality: self.generate_signal_quality_report(),
            recommendations: Vec::new(),
            warnings: Vec::new(),
            errors: Vec::new(),
        };

        // 分析结果并生成建议
        self.analyze_and_generate_recommendations(&mut report, decode_result);

        log_info!("REPORT", "解码报告生成完成");
        report
    }

    /// 生成VIS检测报告
    fn generate_vis_report(&self) -> VisDetectionReport {
        // 基于当前VIS检测状态生成报告
        VisDetectionReport {
            detected: false, // TODO: 从实际状态获取
            vis_code: None,
            confidence: 0.0,
            start_position: None,
            end_position: None,
            parity_check: false,
            stop_bit_detected: false,
        }
    }

    /// 生成同步分析报告
    fn generate_sync_report(&self) -> SyncAnalysisReport {
        SyncAnalysisReport {
            stable_period_detected: false, // TODO: 从实际状态获取
            period_ms: None,
            confidence: 0.0,
            sync_points_found: 0,
            flywheel_corrections: 0,
            flywheel_accuracy: 0.0,
        }
    }

    /// 生成性能报告
    fn generate_performance_report(&self) -> PerformanceReport {
        PerformanceReport {
            total_time_ms: self.performance_stats.total_detection_time_ms,
            vis_detection_time_ms: self.performance_stats.vis_detection_time_ms,
            sync_detection_time_ms: self.performance_stats.sync_detection_time_ms,
            decoding_time_ms: 0.0, // TODO: 添加解码时间统计
            memory_usage_mb: self.performance_stats.memory_usage_mb,
            parallel_efficiency: Some(self.performance_stats.parallel_efficiency),
        }
    }

    /// 生成信号质量报告
    fn generate_signal_quality_report(&self) -> SignalQualityReport {
        log_debug!("REPORT", "分析信号质量");

        // 简单的信号质量估算
        let estimated_snr = self.estimate_signal_to_noise_ratio();
        let sync_strength = self.analyze_sync_pulse_strength();
        let noise_level = self.estimate_noise_level();
        
        let quality_score = self.calculate_overall_quality_score(estimated_snr, sync_strength, noise_level);

        SignalQualityReport {
            estimated_snr_db: estimated_snr,
            sync_pulse_strength: sync_strength,
            frequency_stability: 0.8, // TODO: 实现频率稳定性分析
            noise_level,
            quality_score,
        }
    }

    /// 分析结果并生成建议
    fn analyze_and_generate_recommendations(&self, report: &mut DecodingReport, decode_result: &Result<(SstvMode, Vec<u8>)>) {
        match decode_result {
            Ok((mode, _)) => {
                report.recommendations.push(format!("✅ 解码成功: {:?} 模式", mode));
                
                if report.signal_quality.quality_score < 0.5 {
                    report.warnings.push(" ⚠️  信号质量较低，图像可能存在噪声".to_string());
                    report.recommendations.push(" 💡 建议: 提高信号源质量或使用滤波器".to_string());
                }
                
                if report.decoding_performance.total_time_ms > 2000.0 {
                    report.warnings.push(" ⚠️  解码耗时较长".to_string());
                    report.recommendations.push(" 💡 建议: 考虑使用16kHz采样率优化版本".to_string());
                }
            },
            Err(e) => {
                report.errors.push(format!(" ❌ 解码失败: {}", e));
                
                // 根据错误类型生成具体建议
                match e {
                    SstvError::VisCodeError(_) => {
                        report.recommendations.push(" 💡 建议: 检查音频文件是否包含完整的VIS码序列".to_string());
                        report.recommendations.push(" 💡 建议: 尝试调整音频增益或降噪".to_string());
                    },
                    SstvError::InsufficientSignalQuality { snr, min_snr } => {
                        report.recommendations.push(format!(" 💡 建议: 信噪比需要提升到{}dB以上 (当前: {}dB)", min_snr, snr));
                    },
                    SstvError::SyncPulseQualityIssue { issue, confidence, .. } => {
                        report.recommendations.push(format!(" 💡 建议: 同步脉冲问题 - {}, 置信度: {:.3}", issue, confidence));
                    },
                    _ => {
                        report.recommendations.push(" 💡 建议: 检查音频文件格式和采样率是否正确".to_string());
                    }
                }
            }
        }
    }

    /// 估算信噪比
    fn estimate_signal_to_noise_ratio(&self) -> Option<f32> {
        if self.samples.len() < 1000 {
            return None;
        }

        // 简单的SNR估算：计算信号功率和噪声功率的比值
        let signal_power: f32 = self.samples.iter()
            .map(|&s| s * s)
            .sum::<f32>() / self.samples.len() as f32;

        let noise_power = self.estimate_noise_power();
        
        if noise_power > 0.0 && signal_power > noise_power {
            Some(10.0 * (signal_power / noise_power).log10())
        } else {
            None
        }
    }

    /// 估算噪声功率
    fn estimate_noise_power(&self) -> f32 {
        // 使用信号的最小5%作为噪声估算
        let mut sorted_samples: Vec<f32> = self.samples.iter()
            .map(|&s| s.abs())
            .collect();
        sorted_samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        
        let noise_samples_count = (sorted_samples.len() * 5 / 100).max(1);
        sorted_samples.iter()
            .take(noise_samples_count)
            .map(|&s| s * s)
            .sum::<f32>() / noise_samples_count as f32
    }

    /// 估算噪声水平
    fn estimate_noise_level(&self) -> f32 {
        self.estimate_noise_power().sqrt()
    }

    /// 分析同步脉冲强度
    fn analyze_sync_pulse_strength(&self) -> f32 {
        // TODO: 实现基于Goertzel算法的1200Hz信号强度分析
        0.7 // 占位符
    }

    /// 计算综合质量评分
    fn calculate_overall_quality_score(&self, snr: Option<f32>, sync_strength: f32, noise_level: f32) -> f32 {
        let snr_score = snr.map(|s| (s / 20.0).min(1.0).max(0.0)).unwrap_or(0.5);
        let sync_score = sync_strength;
        let noise_score = (1.0 - noise_level).max(0.0);
        
        (snr_score + sync_score + noise_score) / 3.0
    }

    /// 打印格式化的解码报告
    pub fn print_decoding_report(&self, report: &DecodingReport) {
        log_info!("REPORT", "==================== 解码报告 ====================");
        
        // 基本信息
        if let Some(mode) = report.mode {
            log_info!("REPORT", "解码模式: {:?}", mode);
        }
        log_info!("REPORT", "信号完整性: {:?}", report.signal_integrity);
        
        // VIS检测结果
        log_info!("REPORT", "VIS检测: {}", if report.vis_detection.detected { "成功" } else { "失败" });
        if let Some(vis_code) = report.vis_detection.vis_code {
            log_info!("REPORT", "VIS码: {}", vis_code);
        }
        
        // 性能信息
        log_info!("REPORT", "总耗时: {:.3}s", report.decoding_performance.total_time_ms / 1000.0);
        log_info!("REPORT", "内存使用: {:.2}MB", report.decoding_performance.memory_usage_mb);
        
        // 信号质量
        log_info!("REPORT", "信号质量评分: {:.2}/1.0", report.signal_quality.quality_score);
        if let Some(snr) = report.signal_quality.estimated_snr_db {
            log_info!("REPORT", "估算信噪比: {:.1}dB", snr);
        }
        
        // 警告信息
        for warning in &report.warnings {
            log_warn!("REPORT", "{}", warning);
        }
        
        // 错误信息
        for error in &report.errors {
            log_error!("REPORT", "{}", error);
        }
        
        // 建议
        if !report.recommendations.is_empty() {
            log_info!("REPORT", "优化建议:");
            for recommendation in &report.recommendations {
                log_info!("REPORT", "  {}", recommendation);
            }
        }
        
        log_info!("REPORT", "==================================================");
    }

    /// 【新增】用于计算截距的线性回归辅助函数
    fn linear_regression_from_inliers(&self, points: &[(f64, f64)]) -> (f64, f64) {
        if points.is_empty() {
            return (0.0, 0.0);
        }
        let n = points.len() as f64;
        let (sum_x, sum_y, sum_xy, sum_x2) = points
            .iter()
            .fold((0.0, 0.0, 0.0, 0.0), |acc, &(x, y)| {
                (acc.0 + x, acc.1 + y, acc.2 + x * y, acc.3 + x * x)
            });

        let denominator = n * sum_x2 - sum_x * sum_x;
        if denominator.abs() < 1e-9 {
            return (0.0, 0.0); // 避免除以零
        }

        let slope = (n * sum_xy - sum_x * sum_y) / denominator;
        let intercept = (sum_y - slope * sum_x) / n;
        (slope, intercept)
    }
}

#[allow(dead_code)]
pub fn decode_sstv_wav_to_png<P1: AsRef<Path>, P2: AsRef<Path>>(wav_path: P1, _png_path: P2) -> Result<SstvMode> {
    let (samples, sample_rate) = load_wav_file(wav_path)?;
    let mut decoder = UnifiedSstvDecoder::from_samples(&samples, sample_rate)?;
    let (mode, _rgb_data) = decoder.decode_auto()?;
    // 保存图像的逻辑需要重新实现或从旧代码中恢复
    Ok(mode)
}