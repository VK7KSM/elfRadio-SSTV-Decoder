//! SSTV模式解码引擎
//!
//! 采用流式飞轮同步模型，以行为单位进行解码，支持多种SSTV模式。

use crate::error::{Result, SstvError};
use crate::sstv::{SstvMode, ModeSpec, ColorFormat};
use crate::dsp_tools::{Goertzel, Pll};

// --- START: PASTE MemoryPool HERE ---
/// 内存池 - 减少频繁分配开销
struct MemoryPool {
    lum_buffers: Vec<Vec<u8>>, // 亮度缓冲区池
}

impl MemoryPool {
    fn new() -> Self {
        Self {
            lum_buffers: Vec::new(),
        }
    }
    
    /// 获取或创建亮度缓冲区
    fn get_lum_buffer(&mut self, size: usize) -> Vec<u8> {
        if let Some(pos) = self.lum_buffers.iter().position(|buf| buf.len() >= size) {
            let mut buffer = self.lum_buffers.swap_remove(pos);
            buffer.resize(size, 0);
            buffer.fill(0);
            buffer
        } else {
            vec![0u8; size]
        }
    }
    
    /// 归还亮度缓冲区到池中
    fn return_lum_buffer(&mut self, buffer: Vec<u8>) {
        if buffer.len() <= 1024 * 1024 {
            self.lum_buffers.push(buffer);
        }
    }
}
// --- END: PASTE MemoryPool HERE ---

/// A point in the pixel grid, mapping a pixel coordinate to a sample time.
#[derive(Debug, Clone)]
struct PixelPoint {
    x: usize,
    y: usize,
    sample_time: usize, // Time in samples from the start of image data
    channel: usize,     // Target channel in the image buffer (0, 1, 2 for R,G,B or Y,U,V)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Parity {
    Even,
    Odd,
    Unknown,
}

/// `ModeDecoder::process_line` 的返回类型，用于向调用者传递更丰富的状态信息
pub enum LineProcessingResult {
    Success { start_pos: usize },
    DataInsufficient,
    CatastrophicFailure { failed_line: usize, phase_error: usize },
    FatalError(SstvError),
}

/// 解码器状态机
#[derive(Debug, Clone, PartialEq)]
pub enum DecoderState {
    /// 正在根据理论起点解码，并为飞轮设置初始锚点
    InitialDecoding {
        sync_position: usize,
        start_line: usize,
    },
}

/// 飞轮同步器，用于在信号丢失时预测同步位置
#[derive(Debug, Clone)]
pub(crate) struct Flywheel {
    /// The smoothed, self-adjusting line duration in samples.
    pub adaptive_line_duration_samples: f64,
    /// The last known *smoothed* position of the sync pulse. Now stored as f64 for precision.
    pub(crate) last_smoothed_position: f64,
    
    // --- [REPLACED] 替换旧字段，实现"长期记忆" ---
    /// The absolute sample position of the last TRUSTED raw sync pulse.
    pub(crate) last_trusted_raw_position: Option<f64>,
    /// The line number corresponding to the last TRUSTED sync pulse.
    pub(crate) last_trusted_line_number: Option<usize>,

    /// The exponential moving average factor for speed correction.
    speed_ema_alpha: f64,
    /// Tracks consecutive trusted sync pulses to determine confidence.
    confidence_counter: usize,
    /// Accumulates small, consistent phase errors to detect and correct long-term bias.
    pub phase_error_accumulator: f64,
}

impl Flywheel {
    /// 预测下一行同步脉冲的位置，返回高精度的 f64
    fn predict_next_sync(&self) -> f64 {
        self.last_smoothed_position + self.adaptive_line_duration_samples
    }

    /// 【核心重构】使用新的测量值更新飞轮状态，内置鲁棒的速度控制逻辑
    fn update(&mut self, smoothed_pos: f64, raw_pos_info: Option<(f64, usize)>) {
        if raw_pos_info.is_some() {
            // 成功锁定，增加置信度
            self.confidence_counter += 1;
        } else {
            // 锁定失败，置信度清零，立即进入恢复模式
            self.confidence_counter = 0;
            println!("[FLYWHEEL-MODE] 锁定失败，置信度清零 -> 进入恢复模式");
        }
        
        self.last_smoothed_position = smoothed_pos;

        // 仅当提供了可信的原始位置信息时，才尝试更新速度和记忆
        if let Some((raw_pos, line_num)) = raw_pos_info {
            // --- 健壮的EMA速度控制 ---
            // 只有在流模式下，且存在上一个可信点时，才进行计算
            if self.speed_ema_alpha > 0.0 {
                if let (Some(last_trusted_pos), Some(last_trusted_line)) = (self.last_trusted_raw_position, self.last_trusted_line_number) {
                    
                    let line_delta = (line_num - last_trusted_line) as f64;
                    // 确保时间是前进的，且我们至少跨越了一行
                    if line_delta > 0.0 {
                        // 计算这个长区间的平均行长
                        let measured_duration = (raw_pos - last_trusted_pos) / line_delta;
                        
                        // 允许更大的偏差（15%），因为这是长期平均值
                        let max_deviation = self.adaptive_line_duration_samples * 0.15;

                        if (measured_duration - self.adaptive_line_duration_samples).abs() < max_deviation {
                            // 使用EMA平滑地更新行长
                            self.adaptive_line_duration_samples = self.adaptive_line_duration_samples * (1.0 - self.speed_ema_alpha) + measured_duration * self.speed_ema_alpha;
                            println!("[FLYWHEEL-SPEED] ✅ 速度已校正 (跨越 {} 行). 新周期: {:.2} 样本", line_delta, self.adaptive_line_duration_samples);
                        } else {
                            println!("[FLYWHEEL-SPEED] ⚠️ 速度测量值 {:.2} (跨 {} 行) 与预期 {:.2} 偏差过大，已忽略.", measured_duration, line_delta, self.adaptive_line_duration_samples);
                        }
                    }
                }
            }

            // --- 更新长期记忆 ---
            self.last_trusted_raw_position = Some(raw_pos);
            self.last_trusted_line_number = Some(line_num);
        }
    }
}

/// SSTV模式解码器
pub struct ModeDecoder {
    sample_rate: f64,
    spec: ModeSpec,
    memory_pool: MemoryPool,
    
    // --- 流式处理状态字段 ---
    state: DecoderState,
    pub(crate) flywheel: Option<Flywheel>,
    image_buffer: Vec<u8>,
    pll: Option<Pll>,
    chroma_buffer: Vec<[u8; 2]>, // 新增: YUV模式的色度缓冲区 [U, V]
    robot36_parity: Parity, // 新增：Robot36奇偶行状态

    // --- [全局校正] 新增字段 ---
    /// 标记是否为流式解码，用于启用自适应飞轮和最终校正
    pub is_streaming_mode: bool,
}

impl ModeDecoder {
    /// 创建新的流式解码器
    pub fn new(sample_rate: f64, mode: SstvMode) -> Self {
        let spec = mode.get_spec();
        let width = spec.img_width as usize;
        let height = spec.num_lines as usize;
        Self {
            sample_rate,
            spec: spec.clone(), // 克隆spec因为Pll::new会借用它
            memory_pool: MemoryPool::new(),
            state: DecoderState::InitialDecoding { sync_position: 0, start_line: 0 },
            flywheel: None,
            image_buffer: vec![0; width * height * 3],
            // 【关键修复】在构造时就初始化PLL，确保解码器始终可以解调
            pll: Some(Pll::new(sample_rate, &spec)),
            chroma_buffer: vec![[128; 2]; width * height], // 使用中性色度值初始化
            robot36_parity: Parity::Unknown, // 初始化奇偶状态

            // 初始化新字段
            is_streaming_mode: false,
        }
    }

    /// 根据当前SSTV模式，获取专属的三模式飞轮参数集
    fn get_mode_specific_flywheel_params(&self) -> ((f64, f64, f64, f64), (f64, f64, f64, f64), (f64, f64, f64, f64)) {
        // 返回元组结构: ((恢复模式参数), (稳定模式参数), (巡航模式参数))
        // 每个模式的参数结构: (死区系数, 软校正因子, 抖动容差系数, 搜索窗口系数)
        match self.spec.mode {
            SstvMode::Robot36 => {
                // R36: 快速模式，恢复时需要较大修正，巡航时死区要大以保证平滑。
                let recovery = (0.010, 0.20, 0.08, 0.15); // 小死区, 较强软校正
                let settling = (0.015, 0.15, 0.06, 0.15);
                let cruise   = (0.020, 0.10, 0.05, 0.15); // 较大死区, 极弱软校正
                (recovery, settling, cruise)
            }
            SstvMode::Robot72 => {
                // R72: 速度适中，比R36更平滑。
                let recovery = (0.010, 0.15, 0.08, 0.09);
                let settling = (0.010, 0.10, 0.06, 0.08);
                let cruise   = (0.010, 0.70, 0.05, 0.08); // 巡航时校正非常微弱
                (recovery, settling, cruise)
            }
            SstvMode::ScottieS1 => {
                // S1: 慢速稳定模式，可以有较大的死区来吸收微小抖动。
                let recovery = (0.015, 0.15, 0.10, 0.15); 
                let settling = (0.020, 0.10, 0.07, 0.12);
                let cruise   = (0.025, 0.05, 0.06, 0.10); // 巡航死区大，绝对稳定
                (recovery, settling, cruise)
            }
            SstvMode::ScottieS2 => {
                // S2: 速度是S1约1.5倍。
                let recovery = (0.010, 0.20, 0.09, 0.15); 
                let settling = (0.015, 0.15, 0.07, 0.12);
                let cruise   = (0.020, 0.10, 0.06, 0.10);
                (recovery, settling, cruise)
            }
            SstvMode::ScottieDx => {
                // DX: 极慢速模式。稳定性压倒一切，使用最大的死区。
                let recovery = (0.020, 0.10, 0.12, 0.20); 
                let settling = (0.025, 0.08, 0.08, 0.15);
                let cruise   = (0.030, 0.05, 0.05, 0.10); // 3%的死区
                (recovery, settling, cruise)
            }
            SstvMode::MartinM1 => {
                // M1: 特性类似 Scottie S1。
                let recovery = (0.015, 0.15, 0.10, 0.15);
                let settling = (0.020, 0.10, 0.07, 0.12);
                let cruise   = (0.025, 0.05, 0.06, 0.10);
                (recovery, settling, cruise)
            }
            SstvMode::MartinM2 => {
                // M2: M1的两倍速，特性类似 Scottie S2。
                let recovery = (0.010, 0.20, 0.09, 0.15);
                let settling = (0.015, 0.15, 0.07, 0.12);
                let cruise   = (0.020, 0.10, 0.06, 0.10);
                (recovery, settling, cruise)
            }
            SstvMode::Pd120 => {
                // PD120: 像素时间极快，对精度要求高，死区要小。
                let recovery = (0.008, 0.25, 0.07, 0.15); // 极小死区，较强软校正
                let settling = (0.012, 0.15, 0.05, 0.10);
                let cruise   = (0.015, 0.10, 0.03, 0.08); // 巡航容差非常严格
                (recovery, settling, cruise)
            }
            // 为其他未明确支持解码的模式提供一个通用的、相对平衡的默认值
            _ => {
                let recovery = (0.010, 0.20, 0.08, 0.15);
                let settling = (0.015, 0.15, 0.05, 0.10);
                let cruise   = (0.020, 0.10, 0.03, 0.08);
                (recovery, settling, cruise)
            }
        }
    }

    pub fn get_image_buffer(&self) -> &Vec<u8> {
        &self.image_buffer
    }

    pub fn initialize_flywheel(&mut self, initial_sync_position: usize, precise_line_duration: f64, start_line: usize) {
        self.flywheel = Some(Flywheel {
            adaptive_line_duration_samples: precise_line_duration,
            last_smoothed_position: initial_sync_position as f64,
            
            // 【核心修改】将初始同步点作为第一个"可信的记忆"
            last_trusted_raw_position: Some(initial_sync_position as f64),
            last_trusted_line_number: Some(start_line),

            // 【参数优化】保持0.1的较快学习率，以快速适应信号
            speed_ema_alpha: if self.is_streaming_mode { 0.1 } else { 0.0 },
            confidence_counter: 0,
            // 【新增】初始化相位偏差累加器
            phase_error_accumulator: 0.0,
        });
        
        // 【关键修复】移除此处的PLL初始化，因为它已在 `new()` 中完成
        
        // 关键修复：用可靠的起点和行号更新状态机
        self.state = DecoderState::InitialDecoding {
            sync_position: initial_sync_position,
            start_line,
        };
        
        println!("[FLYWHEEL] 飞轮已初始化. 模式: {:?}, 起始行: {}, 起始位置: {}, 精确行长: {:.2}", self.spec.mode, start_line, initial_sync_position, precise_line_duration);
    }

    /// 根据飞轮状态执行完整的解码流程 (用于完整信号)
    pub fn decode_from_flywheel(&mut self, samples: &[f32]) -> Result<()> {
        let flywheel = self.flywheel.as_ref().ok_or_else(|| SstvError::DecodingError("Flywheel not initialized".to_string()))?;
        let initial_sync_pos = flywheel.last_smoothed_position;

        // 步骤 1: 锚定 - 使用飞轮的初始位置直接解码第0行
        println!("[FLYWHEEL] 开始处理第 0 行 (初始锚定)");
        // 【核心修复】将 f64 类型的 initial_sync_pos 转换为 usize 以匹配函数签名
        match self.process_line(samples, 0, Some(initial_sync_pos.round() as usize)) {
            LineProcessingResult::Success { .. } => {},
            LineProcessingResult::DataInsufficient => return Err(SstvError::EndOfFile),
            LineProcessingResult::CatastrophicFailure { failed_line, .. } => return Err(SstvError::DecodingError(format!("Catastrophic failure at line {}", failed_line))),
            LineProcessingResult::FatalError(e) => return Err(e),
        }

        // 步骤 2: 预测-校正 - 从第1行开始循环
        for line_num in 1..self.spec.num_lines as usize {
            match self.process_line(samples, line_num, None) {
                LineProcessingResult::Success { .. } => continue, // 成功处理，继续下一行
                LineProcessingResult::DataInsufficient => {
                    println!("[FLYWHEEL] 检测到音频文件末尾，开始填充剩余图像 (从第 {} 行开始)", line_num);
                    self.fill_buffer_with_black(line_num, self.spec.num_lines as usize);
                    return Ok(()); // 填充完成，成功退出
                },
                LineProcessingResult::CatastrophicFailure { failed_line, .. } => {
                    let e = SstvError::DecodingError(format!("Catastrophic failure at line {}", failed_line));
                    // 其他类型的错误，是真正的解码失败
                    println!("[FLYWHEEL] 在处理第 {} 行时遇到不可恢复的错误: {:?}", line_num, e);
                    return Err(e);
                }
                LineProcessingResult::FatalError(e) => {
                    // 其他类型的错误，是真正的解码失败
                    println!("[FLYWHEEL] 在处理第 {} 行时遇到不可恢复的错误: {:?}", line_num, e);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// 【新增】执行中途解码流程
    pub fn decode_mid_stream(&mut self, samples: &[f32], start_line: usize, start_pos: usize, precise_duration: f64) -> Result<()> {
        // 1. 初始化飞轮，并记录起始行号
        self.initialize_flywheel(start_pos, precise_duration, start_line);
    
        // 2. 用黑色填充所有在"真实行号"之前的缺失行
        if start_line > 0 {
            self.fill_buffer_with_black(0, start_line);
        }
    
        // 3. 解码第一个有效行以锚定飞轮
        match self.process_line(samples, start_line, Some(start_pos)) {
            LineProcessingResult::Success { .. } => {},
            LineProcessingResult::DataInsufficient => {
                // 如果第一个有效行就超出文件，说明文件太短
                println!("[FLYWHEEL] 音频在第一个有效行之前结束，填充整个图像");
                self.fill_buffer_with_black(start_line, self.spec.num_lines as usize);
                return Ok(());
            },
            LineProcessingResult::CatastrophicFailure { failed_line, .. } => return Err(SstvError::DecodingError(format!("Catastrophic failure at line {}", failed_line))),
            LineProcessingResult::FatalError(e) => return Err(e),
        }
    
        // 4. 解码后续行
        for line_num in (start_line + 1)..self.spec.num_lines as usize {
            match self.process_line(samples, line_num, None) {
                LineProcessingResult::Success { .. } => continue,
                LineProcessingResult::DataInsufficient => {
                    println!("[FLYWHEEL] 检测到音频文件末尾，开始填充剩余图像 (从第 {} 行开始)", line_num);
                    self.fill_buffer_with_black(line_num, self.spec.num_lines as usize);
                    return Ok(());
                },
                LineProcessingResult::CatastrophicFailure { failed_line, .. } => {
                    let e = SstvError::DecodingError(format!("Catastrophic failure at line {}", failed_line));
                    println!("[FLYWHEEL] 在处理第 {} 行时遇到不可恢复的错误: {:?}", line_num, e);
                    return Err(e);
                }
                LineProcessingResult::FatalError(e) => {
                    println!("[FLYWHEEL] 在处理第 {} 行时遇到不可恢复的错误: {:?}", line_num, e);
                    return Err(e);
                }
            }
        }
    
        Ok(())
    }

    /// 单独处理第0行，并为飞轮设置初始锚点
    #[allow(dead_code)]
    fn process_initial_line(&mut self, samples: &[f32], initial_data_start_point: usize) -> Result<()> {
        let line_num = 0;
        println!("[FLYWHEEL] 开始处理第 {} 行 (初始锚定)", line_num);

        // PD120模式的初始校正策略
        let precise_line_duration = self.flywheel.as_ref().unwrap().adaptive_line_duration_samples;
        let pulse_duration_samples = (self.spec.sync_time / 1000.0 * self.sample_rate).round() as usize;
        let search_window = (precise_line_duration * 0.15) as usize;
        let search_center = initial_data_start_point.saturating_sub(pulse_duration_samples);
        let search_start = search_center.saturating_sub(search_window / 2);
        let search_end = (search_center + search_window / 2).min(samples.len());
    
        let decoding_start_pos = match self.find_sync_pulse(samples, search_start..search_end, pulse_duration_samples) {
            Ok(actual_pulse_start) => {
                let actual_data_start = actual_pulse_start + pulse_duration_samples;
                let offset_samples = actual_data_start as i32 - initial_data_start_point as i32;
                
                if offset_samples.abs() > 50 {
                    println!("[PD120-CORRECTION] 检测到大偏差 {}样本，使用实际测量值", offset_samples);
                    actual_data_start
                } else {
                    (initial_data_start_point as f64 * 0.3 + actual_data_start as f64 * 0.7).round() as usize
                }
            },
            Err(_) => {
                println!("[PD120-CORRECTION] 初始校正失败，使用理论值");
                initial_data_start_point
            }
        };
    
        // 更新飞轮状态
        if let Some(flywheel) = self.flywheel.as_mut() {
            flywheel.update(decoding_start_pos as f64, Some((decoding_start_pos as f64, 0)));
        }
    
        // 使用统一的解码流程 - 删除PD120的特殊分支
        let line_channels = self.decode_single_line(samples, 0, decoding_start_pos)?;
        self.write_line_to_buffer(0, &line_channels)?;
    
        Ok(())
    }

    /// 处理单行解码的逻辑，严格遵循"预测-校正"模型
    pub fn process_line(&mut self, samples: &[f32], line_num: usize, fixed_start_pos: Option<usize>) -> LineProcessingResult {
        // PD120模式：只处理偶数行，奇数行会在像素网格中自动处理
        if self.spec.mode == SstvMode::Pd120 && line_num % 2 != 0 {
            // 修复：对于跳过的奇数行，不应更新飞轮。飞轮只在成功处理偶数行后更新一次。
            // 错误地更新飞轮会导致其前进速度加倍，从而使图像被垂直压缩。
            return LineProcessingResult::Success { start_pos: 0 };
        }

        let decoding_start_pos;
        if let Some(fixed_pos) = fixed_start_pos {
            // 这是锚定解码（例如第0行）
            decoding_start_pos = fixed_pos;
            if let Some(flywheel) = self.flywheel.as_mut() {
                // 【核心修改】使用 f64 更新飞轮位置
                let fixed_pos_f64 = fixed_pos as f64;
                flywheel.update(fixed_pos_f64, Some((fixed_pos_f64, line_num)));
            }
        } else {
            // --- [REFACTOR START] 重构预测-校正逻辑以支持高精度浮点坐标 ---
            
            // 步骤 1: 读取当前飞轮状态 (预测位置现在是 f64)
            // 【代码清理】移除不再需要的局部变量 `last_raw_pos_f64` 和 `alpha`，解决编译器警告。
            let (predicted_pos_f64, adaptive_duration) = {
                let flywheel_ref = self.flywheel.as_ref().ok_or_else(|| SstvError::DecodingError("Flywheel not initialized".to_string()));
                // 【错误处理改造】如果飞轮未初始化，返回FatalError
                let flywheel_ref = match flywheel_ref {
                    Ok(f) => f,
                    Err(e) => return LineProcessingResult::FatalError(e),
                };
                
                // 关键修复：在尝试任何解码前，检查是否已到达文件末尾
                let predicted_line_end = (flywheel_ref.predict_next_sync() + flywheel_ref.adaptive_line_duration_samples).round() as usize;
                if predicted_line_end > samples.len() {
                    return LineProcessingResult::DataInsufficient; // 发送文件结束信号
                }

                (
                    flywheel_ref.predict_next_sync(),
                    flywheel_ref.adaptive_line_duration_samples,
                )
            };
            
            let predicted_pos = predicted_pos_f64.round() as usize;
            println!("[FLYWHEEL] 行 {} 解码基准 (预测值): {}", line_num, predicted_pos);

            const SETTLING_CONFIDENCE_THRESHOLD: usize = 3;
            const CRUISE_CONFIDENCE_THRESHOLD: usize = 5;

            // 获取当前模式专属的参数集
            let (recovery_params, settling_params, cruise_params) = self.get_mode_specific_flywheel_params();

            // --- [REFACTOR] 从三元组改为四元组，引入"死区"和"软校正"因子 ---
            let (dead_zone_factor, soft_correction_factor, jitter_tolerance_factor, search_window_factor) = {
                let flywheel_ref = self.flywheel.as_ref().unwrap(); // We know it exists here
                if flywheel_ref.confidence_counter >= CRUISE_CONFIDENCE_THRESHOLD {
                    // --- 巡航模式 (Cruise Mode) ---
                    println!("[FLYWHEEL-MODE] 置信度 {} >= {} -> 巡航模式", flywheel_ref.confidence_counter, CRUISE_CONFIDENCE_THRESHOLD);
                    cruise_params
                } else if flywheel_ref.confidence_counter >= SETTLING_CONFIDENCE_THRESHOLD {
                    // --- 稳定模式 (Settling Mode) ---
                    println!("[FLYWHEEL-MODE] 置信度 {} in [{}..{}] -> 稳定模式", flywheel_ref.confidence_counter, SETTLING_CONFIDENCE_THRESHOLD, CRUISE_CONFIDENCE_THRESHOLD);
                    settling_params
                } else {
                    // --- 恢复模式 (Recovery Mode) ---
                    println!("[FLYWHEEL-MODE] 置信度 {} < {} -> 恢复模式", flywheel_ref.confidence_counter, SETTLING_CONFIDENCE_THRESHOLD);
                    recovery_params
                }
            };

            // 步骤 2: 计算搜索参数并寻找实际同步点
            let pulse_duration_samples = (self.spec.sync_time / 1000.0 * self.sample_rate).round() as usize;
            
            // 标记为死代码：旧的、硬编码的参数定义逻辑
            /*
            let (search_window, correction_factor) = if self.is_streaming_mode {
                // 流式模式下使用更大的搜索窗口和更强的校正因子
                let window = (adaptive_duration * 0.15) as usize; // 15% 窗口
                let factor = 0.35; // 0.35 因子
                (window, factor)
            } else if self.spec.mode == SstvMode::Pd120 {
                let window = (adaptive_duration * 0.08) as usize;
                let factor = 0.2;
                (window, factor)
            } else if self.spec.mode == SstvMode::Robot72 {
                let window = (adaptive_duration * 0.08) as usize;
                let factor = 0.25;
                (window, factor)
            } else if self.spec.mode == SstvMode::ScottieS2 {
                let window = (adaptive_duration * 0.15) as usize;
                let factor = 0.25;
                (window, factor)
            } else {
                let window = (adaptive_duration * 0.05) as usize;
                let factor = 0.25;
                (window, factor)
            };
            */
            let search_window = (adaptive_duration * search_window_factor).round() as usize;
            
            let search_center = predicted_pos.saturating_sub(pulse_duration_samples);
            let search_start = search_center.saturating_sub(search_window / 2);
            let search_end = (search_center + search_window / 2).min(samples.len());
        
            // 步骤 3 & 4: 根据同步结果计算解码位置并原子化地更新飞轮状态
            match self.find_sync_pulse(samples, search_start..search_end, pulse_duration_samples) {
                Ok(actual_pulse_start) => {
                    let actual_data_start = actual_pulse_start + pulse_duration_samples;
                    let actual_data_start_f64 = actual_data_start as f64;

                    // --- [REFACTOR] 移除旧的 "信任预测" 概念，采用新的 "死区" 控制论 ---
                    let phase_error = (actual_data_start as isize - predicted_pos as isize).abs() as usize;
                    let jitter_tolerance = (adaptive_duration * jitter_tolerance_factor).round() as usize;

                    if phase_error <= jitter_tolerance {
                        // --- 可信同步点 (TRUSTED) ---
                        let dead_zone_samples = (adaptive_duration * dead_zone_factor).round() as usize;
                        let smoothed_pos_f64;
                        let applied_correction_factor;

                        // 【新增】在所有修正前，计算带符号的相位误差，用于偏差累加
                        let signed_phase_error = actual_data_start_f64 - predicted_pos_f64;

                        if phase_error < dead_zone_samples {
                            // --- 在死区内: 完全信任飞轮的预测，不进行任何相位修正，实现绝对平滑 ---
                            println!("[FLYWHEEL-DEADZONE] 行 {} 相位误差 {} 在死区 {} 内，忽略修正，保持绝对平滑。", line_num, phase_error, dead_zone_samples);
                            smoothed_pos_f64 = predicted_pos_f64;
                            applied_correction_factor = 0.0;
                        } else {
                            // --- 在死区外: 执行非常微弱的软校正，将大部分修正任务交给长期速度控制器 ---
                            println!("[FLYWHEEL-SOFT-CORRECT] 行 {} 相位误差 {} 超出死区 {}，执行微调。", line_num, phase_error, dead_zone_samples);
                            smoothed_pos_f64 = predicted_pos_f64 * (1.0 - soft_correction_factor) + actual_data_start_f64 * soft_correction_factor;
                            applied_correction_factor = soft_correction_factor;
                        }

                        decoding_start_pos = smoothed_pos_f64.round() as usize;
                        
                        println!("[FLYWHEEL] 行 {} 状态更新. 实际测量: {}, 平滑后状态: {} (校正因子: {:.2})",
                                 line_num, actual_data_start, smoothed_pos_f64.round() as usize, applied_correction_factor);

                        // --- [最终架构] 观测器-控制器模型 ---
                        if let Some(flywheel) = self.flywheel.as_mut() {
                            // 1. 速度控制器（长期观测器）照常工作，不受影响
                            flywheel.update(smoothed_pos_f64, Some((actual_data_start_f64, line_num)));

                            // 2. 【新增】相位偏差补偿器（极长期控制器）
                            flywheel.phase_error_accumulator += signed_phase_error;
                            let compensation_threshold = dead_zone_samples as f64;
                            
                            if flywheel.phase_error_accumulator.abs() >= compensation_threshold {
                                println!(
                                    "[FLYWHEEL-BIAS] 检测到持续相位偏差 ({:.2} 样本)，执行一次性补偿...",
                                    flywheel.phase_error_accumulator
                                );
                                // 执行一次极其微小的、肉眼无法察觉的基线校正
                                let bias_correction = flywheel.phase_error_accumulator * 0.05; // 仅修正累积误差的5%
                                flywheel.last_smoothed_position += bias_correction;
                                // 校正后立即清零累加器，开始新的观察周期
                                flywheel.phase_error_accumulator = 0.0;
                            }
                        }
                    } else {
                        // --- 不可信同步点 (REJECT) ---
                        
                        // 【需求4.2】新增灾难性冲击检测
                        let catastrophic_threshold = jitter_tolerance as f64 * 2.5;
                        if phase_error as f64 > catastrophic_threshold {
                            println!("[FLYWHEEL-CATASTROPHE] 灾难性同步失败！行 {} 相位误差 {} 远超容差 {} (阈值: {:.0})", line_num, phase_error, jitter_tolerance, catastrophic_threshold);
                            return LineProcessingResult::CatastrophicFailure { failed_line: line_num, phase_error };
                        }

                        println!("[FLYWHEEL-REJECT] 行 {} 相位误差 {} 超出容差 {}，忽略测量，保持飞轮预测。", line_num, phase_error, jitter_tolerance);
                        
                        // 【核心修改】信任预测原则：使用飞轮的平滑预测值来渲染图像，从物理上消除抖动。
                        decoding_start_pos = predicted_pos;

                        if let Some(flywheel) = self.flywheel.as_mut() {
                            // 任何不可信的事件都会重置长期偏差观测
                            flywheel.phase_error_accumulator = 0.0;
                            flywheel.update(predicted_pos_f64, None);
                        }
                    }
                },
                Err(_) => {
                    // --- 未找到同步点 ---
                    println!("[FLYWHEEL] 行 {} 状态更新失败, 保持预测", line_num);
                    decoding_start_pos = predicted_pos; // 只能使用预测位置解码

                    if let Some(flywheel) = self.flywheel.as_mut() {
                        // 任何同步丢失都会重置长期偏差观测
                        flywheel.phase_error_accumulator = 0.0;
                        flywheel.update(predicted_pos_f64, None);
                    }
                }
            };
        }
        
        // 3. 使用统一的解码流程
        let line_channels = match self.decode_single_line(samples, line_num, decoding_start_pos) {
            Ok(ch) => ch,
            Err(SstvError::InvalidData(_)) | Err(SstvError::EndOfFile) => return LineProcessingResult::DataInsufficient,
            Err(e) => return LineProcessingResult::FatalError(e),
        };
        if let Err(e) = self.write_line_to_buffer(line_num, &line_channels) {
            return LineProcessingResult::FatalError(e);
        }
    
        LineProcessingResult::Success { start_pos: decoding_start_pos }
    }

    /// 用黑色填充图像的指定行范围
    pub fn fill_buffer_with_black(&mut self, start_line: usize, end_line: usize) {
        let width = self.spec.img_width as usize;
        let black_pixel = [0, 0, 0]; // R, G, B

        for y in start_line..end_line {
            if y >= self.spec.num_lines as usize { continue; }
            for x in 0..width {
                let index = (y * width + x) * 3;
                if index + 2 < self.image_buffer.len() {
                    self.image_buffer[index..index + 3].copy_from_slice(&black_pixel);
                }
            }
        }
    }

    /// 公共方法，用于在调用者消耗音频样本后，调整飞轮的内部位置
    pub fn adjust_flywheel_position(&mut self, samples_removed: usize) {
        if let Some(flywheel) = self.flywheel.as_mut() {
            // 【核心修复】使用浮点数减法，并用 .max(0.0) 替代 saturating_sub 以保证结果非负
            flywheel.last_smoothed_position = (flywheel.last_smoothed_position - samples_removed as f64).max(0.0);
        }
    }

    /// 解码单行数据
    pub fn decode_single_line(&mut self, samples: &[f32], line_num: usize, line_data_start_sample: usize) -> Result<Vec<Vec<u8>>> {
        if self.spec.mode == SstvMode::Robot36 {
            self.detect_robot36_parity(samples, line_data_start_sample, line_num);
        }

        let spec_clone = self.spec.clone();
        
        let stored_lum = self.demodulate_to_lum(samples, line_data_start_sample, &spec_clone)?;
        if stored_lum.is_empty() {
            // 对于PD120，返回4通道数据；其他模式返回3通道
            let channel_count = if self.spec.mode == SstvMode::Pd120 { 4 } else { 3 };
            return Ok(vec![vec![0; channel_count]; spec_clone.img_width as usize]);
        }
        
        let (chan_start, chan_len, num_chans) = self.get_channel_params(&spec_clone);
        
        // --- 关键修复：根据模式动态计算解调缓冲区的起始采样点 ---
        let porch_samples = (spec_clone.porch_time / 1000.0 * self.sample_rate).round() as usize;
        let demod_buffer_start_sample = match spec_clone.mode {
            SstvMode::ScottieS1 | SstvMode::ScottieS2 | SstvMode::ScottieDx => {
                // Scottie模式：缓冲区起点必须在Green通道开始之前。
                // 我们从Green通道的理论起点再回溯一个porch的时间作为"软着陆区"。
                let green_scan_start_sample = (line_data_start_sample as f64 + (chan_start[0] / 1000.0 * self.sample_rate)).round() as usize;
                green_scan_start_sample.saturating_sub(porch_samples)
            },
            _ => {
                // 其他模式（如Martin）：缓冲区起点在同步点之前的一个porch。
                line_data_start_sample.saturating_sub(porch_samples)
            }
        };

        let pixel_grid = self.create_pixel_grid_for_line(
            &spec_clone,
            &chan_start,
            &chan_len,
            num_chans,
            line_num,
            line_data_start_sample,
        )?;

        let width = spec_clone.img_width as usize;
        // 关键修改：根据模式决定通道数量
        let channel_count = if self.spec.mode == SstvMode::Pd120 { 4 } else { 3 };
        let mut line_channels = vec![vec![0u8; channel_count]; width];

        for pixel in &pixel_grid {
            if self.spec.mode != SstvMode::Pd120 {
                debug_assert_eq!(pixel.y, line_num, "Pixel Y coordinate mismatch");
            }
            
            let lum_idx = pixel.sample_time.saturating_sub(demod_buffer_start_sample);
            
            // 关键修改：支持4通道数据
            if lum_idx < stored_lum.len() && pixel.x < width && pixel.channel < channel_count {
                line_channels[pixel.x][pixel.channel] = stored_lum[lum_idx];
            }
        }
        
        Ok(line_channels)
    }

    /// 将解码后的单行数据写入主图像缓冲区
    pub fn write_line_to_buffer(&mut self, line_num: usize, line_channels: &[Vec<u8>]) -> Result<()> {
        let width = self.spec.img_width as usize;
        let height = self.spec.num_lines as usize;

        if line_num >= height {
            return Err(SstvError::InvalidData("行号超出图像高度".to_string()));
        }

        for x in 0..width {
            let pixel_idx = (line_num * width + x) * 3;
            if pixel_idx + 2 >= self.image_buffer.len() { continue; }

            let (r, g, b) = match self.spec.color_format {
                // 修正GBR格式：数据按G-B-R顺序传入，需映射为R,G,B
                // R = channel[2], G = channel[0], B = channel[1]
                ColorFormat::GBR => (line_channels[x][2], line_channels[x][0], line_channels[x][1]),
                
                // 新增RGB格式处理：数据按R-G-B顺序传入，直接映射
                ColorFormat::RGB => (line_channels[x][0], line_channels[x][1], line_channels[x][2]),
                
                ColorFormat::YUV if self.spec.mode == SstvMode::Robot72 => {
                    let y_f = line_channels[x][0] as f64; // Y
                    let v_f = line_channels[x][1] as f64 - 128.0; // R-Y -> V
                    let u_f = line_channels[x][2] as f64 - 128.0; // B-Y -> U
                    Self::yuv_to_rgb_bt601(y_f, u_f, v_f)
                },
                ColorFormat::YUV if self.spec.mode == SstvMode::Robot36 => {
                    let y_val = line_channels[x][0];
                    let chroma_val = line_channels[x][1];
                    let chroma_idx = line_num * width + x;

                    let DecoderState::InitialDecoding { start_line, .. } = self.state;
                    let is_first_line_of_stream = line_num == start_line;

                    match self.robot36_parity {
                        Parity::Even => {
                            self.chroma_buffer[chroma_idx][1] = chroma_val; // V (R-Y)
                            if is_first_line_of_stream {
                                self.chroma_buffer[chroma_idx][0] = 128; // Neutral U
                            } else {
                                self.chroma_buffer[chroma_idx][0] = self.chroma_buffer[(line_num - 1) * width + x][0];
                            }
                        },
                        Parity::Odd => {
                            self.chroma_buffer[chroma_idx][0] = chroma_val; // U (B-Y)
                            if is_first_line_of_stream {
                                self.chroma_buffer[chroma_idx][1] = 128; // Neutral V
                            } else {
                                self.chroma_buffer[chroma_idx][1] = self.chroma_buffer[(line_num - 1) * width + x][1];
                            }
                        },
                        Parity::Unknown => {
                            // 如果无法确定奇偶性，使用中性色
                            self.chroma_buffer[chroma_idx][0] = 128;
                            self.chroma_buffer[chroma_idx][1] = 128;
                        }
                    }

                    let y_f = y_val as f64;
                    let u_f = self.chroma_buffer[chroma_idx][0] as f64 - 128.0;
                    let v_f = self.chroma_buffer[chroma_idx][1] as f64 - 128.0;

                    Self::yuv_to_rgb_bt601(y_f, u_f, v_f)
                },
                ColorFormat::YUV if self.spec.mode == SstvMode::Pd120 => {
                    // PD120双行处理：对于偶数行，同时写入当前行和下一个奇数行
                    if line_num % 2 == 0 {
                        // 当前偶数行：使用Y0 + 色度
                        let y0_f = line_channels[x][0] as f64; // Y0
                        let u_f = line_channels[x][2] as f64 - 128.0; // B-Y → U
                        let v_f = line_channels[x][1] as f64 - 128.0; // R-Y → V
                        
                        let (r0, g0, b0) = Self::yuv_to_rgb_bt601(y0_f, u_f, v_f);
                        
                        // 写入下一个奇数行：使用Y1 + 相同色度
                        if line_num + 1 < height {
                            let next_pixel_idx = ((line_num + 1) * width + x) * 3;
                            if next_pixel_idx + 2 < self.image_buffer.len() && line_channels[x].len() > 3 {
                                let y1_f = line_channels[x][3] as f64; // Y1
                                let (r1, g1, b1) = Self::yuv_to_rgb_bt601(y1_f, u_f, v_f);
                                
                                self.image_buffer[next_pixel_idx] = r1;
                                self.image_buffer[next_pixel_idx + 1] = g1;
                                self.image_buffer[next_pixel_idx + 2] = b1;
                            }
                        }
                        
                        (r0, g0, b0) // 返回当前偶数行的颜色
                    } else {
                        // 奇数行（理论上不会到达这里，因为PD120跳过奇数行处理）
                        (0, 0, 0)
                    }
                },
                ColorFormat::YUV => {
                    let y_f = line_channels[x][0] as f64;
                    let u_f = line_channels[x][1] as f64 - 128.0;
                    let v_f = line_channels[x][2] as f64 - 128.0;

                    Self::yuv_to_rgb_bt601(y_f, u_f, v_f)
                },
                _ => (line_channels[x][0], line_channels[x][1], line_channels[x][2]),
            };

            self.image_buffer[pixel_idx] = r;
            self.image_buffer[pixel_idx + 1] = g;
            self.image_buffer[pixel_idx + 2] = b;
        }

        Ok(())
    }

    // --- 辅助函数 (保留和适配) ---

    /// 新增：检测Robot36的奇偶行分隔符
    fn detect_robot36_parity(&mut self, samples: &[f32], line_data_start_sample: usize, line_num: usize) {
        // Robot36 时序: 9ms sync, 3ms porch, 88ms Y-scan, 4.5ms separator, 1.5ms chroma-porch, 44ms chroma-scan
        // 分隔符在 Y-scan 之后。相对于 line_data_start_sample (sync结束) 的偏移是:
        // porch_time + Y_scan_time = 3.0ms + 88.0ms = 91.0ms
        let y_scan_time_ms = self.spec.pixel_time * self.spec.img_width as f64;
        let separator_offset_ms = self.spec.porch_time + y_scan_time_ms;
        let separator_duration_ms = self.spec.septr_time; // 4.5ms
        
        let separator_start_sample = line_data_start_sample + (separator_offset_ms / 1000.0 * self.sample_rate).round() as usize;
        let separator_window_samples = (separator_duration_ms / 1000.0 * self.sample_rate).round() as usize;
        let separator_end_sample = separator_start_sample + separator_window_samples;

        if separator_end_sample > samples.len() {
            self.robot36_parity = Parity::Unknown;
            return;
        }

        let window_slice = &samples[separator_start_sample..separator_end_sample];

        const EVEN_FREQ: f64 = 1500.0; // 偶数行分隔符
        const ODD_FREQ: f64 = 2300.0;  // 奇数行分隔符

        let mut goertzel_even = Goertzel::new(self.sample_rate, EVEN_FREQ, separator_window_samples);
        let mut goertzel_odd = Goertzel::new(self.sample_rate, ODD_FREQ, separator_window_samples);

        for &s in window_slice {
            goertzel_even.process_sample(s);
            goertzel_odd.process_sample(s);
        }

        let energy_even = goertzel_even.get_magnitude_squared();
        let energy_odd = goertzel_odd.get_magnitude_squared();
        
        // 阈值判断：必须有显著能量
        let min_energy_threshold = 1e-11; // Robot36信号较弱，使用较小阈值
        if energy_even < min_energy_threshold && energy_odd < min_energy_threshold {
            self.robot36_parity = Parity::Unknown;
            println!("[ROBOT36-PARITY] 行 {} 分隔符能量过低，无法判断奇偶性", line_num);
            return;
        }

        // 核心判断：哪个频率的能量更大
        if energy_even > energy_odd {
            self.robot36_parity = Parity::Even;
        } else {
            self.robot36_parity = Parity::Odd;
        }
        println!("[ROBOT36-PARITY] 行 {} 检测到 {:?} 分隔符 (Even: {:.2e}, Odd: {:.2e})", line_num, self.robot36_parity, energy_even, energy_odd);
    }

    /// 改进的同步脉冲检测，专门为PD120优化
    fn find_sync_pulse(&mut self, samples: &[f32], search_range: std::ops::Range<usize>, pulse_duration_samples: usize) -> Result<usize> {
        if search_range.end > samples.len() || search_range.start >= search_range.end {
            return Err(SstvError::InvalidData(format!("无效的同步脉冲搜索范围: {:?}", search_range)));
        }
        let search_area = &samples[search_range.clone()];
        if search_area.len() < pulse_duration_samples {
            return Err(SstvError::InvalidData("搜索范围小于脉冲持续时间".into()));
        }

        let mut goertzel_1200 = Goertzel::new(self.sample_rate, 1200.0, pulse_duration_samples);
        let mut best_candidate_index = 0;
        let mut max_energy = 0.0;

        // PD120模式：使用更小的步长以获得更精确的检测
        let step_size = if self.spec.mode == SstvMode::Pd120 { 1 } else { 1 };

        // 使用Goertzel算法在滑动窗口中寻找能量最强的点
        for i in (0..=search_area.len() - pulse_duration_samples).step_by(step_size) {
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

        // 核心修复：为Robot36设置更合理的能量阈值
        let energy_threshold = if self.spec.mode == SstvMode::Pd120 { 
            1e-10 
        } else if self.spec.mode == SstvMode::Robot72 {
            1e-9 // 统一Robot族的阈值
        } else if self.spec.mode == SstvMode::Robot36 {
            1e-9  // 关键修复：放宽Robot36的阈值以匹配Robot72，增强鲁棒性，解决飞轮失锁
        } else { 
            1e-9 
        };
        
        if max_energy < energy_threshold {
            return Err(SstvError::DecodingError("在精细搜索中未找到足够能量的同步脉冲".into()));
        }

        let pulse_start_index = best_candidate_index;
        println!("[SYNC] Goertzel找到同步脉冲起始点 @ {}", pulse_start_index);
        
        Ok(pulse_start_index)
    }

    /// 使用锁相环（PLL）将指定信号段解调为亮度值缓冲区
    fn demodulate_to_lum(&mut self, samples: &[f32], line_data_start_sample: usize, spec: &ModeSpec) -> Result<Vec<u8>> {
        let (chan_start, chan_len, num_chans) = self.get_channel_params(spec);
        let porch_samples = (spec.porch_time / 1000.0 * self.sample_rate).round() as usize;

        // --- 关键修复：根据模式动态计算解调的起点和终点 ---
        let demod_start_sample = match spec.mode {
            SstvMode::ScottieS1 | SstvMode::ScottieS2 | SstvMode::ScottieDx => {
                let green_scan_start_sample = (line_data_start_sample as f64 + (chan_start[0] / 1000.0 * self.sample_rate)).round() as usize;
                green_scan_start_sample.saturating_sub(porch_samples)
            },
            _ => line_data_start_sample.saturating_sub(porch_samples),
        };

        let last_pixel_offset_ms = match spec.mode {
            SstvMode::ScottieS1 | SstvMode::ScottieS2 | SstvMode::ScottieDx => {
                chan_start[2] + chan_len[2] // Red通道结束
            },
            _ => { // Martin及其他模式的现有逻辑
                let last_chan_idx = if spec.mode == SstvMode::Robot36 { 1 } else { num_chans - 1 };
                chan_start[last_chan_idx] - spec.sync_time + chan_len[last_chan_idx]
            }
        };
        // 在最后一个像素结束后，同样增加一个porch作为"软着陆"缓冲区
        let demod_end_sample = (line_data_start_sample as f64 + ((last_pixel_offset_ms + spec.porch_time) / 1000.0 * self.sample_rate)).round() as usize;

        if demod_end_sample <= demod_start_sample { return Ok(Vec::new()); }

        // 关键修复：检查是否有足够的数据进行解调
        if demod_end_sample > samples.len() {
            return Err(SstvError::InvalidData(format!(
                "解码行需要 {} 个样本, 但缓冲区只有 {} 个",
                demod_end_sample, samples.len()
            )));
        }
        
        let demod_len = demod_end_sample - demod_start_sample;
        
        // 3. 执行解调
        let mut stored_lum = self.memory_pool.get_lum_buffer(demod_len);
        
        // 【关键修复】从 self.pll 中获取可变的、有状态的PLL实例，而不是每次都创建新的。
        // 这确保了PLL可以在多行之间保持其锁相状态，正确跟踪频率漂移。
        let pll = self.pll.as_mut().ok_or_else(|| {
            SstvError::InvalidDecoderState {
                current_state: "Demodulating".to_string(),
                expected_operation: "PLL should have been initialized in ModeDecoder".to_string()
            }
        })?;

        for i in 0..demod_len {
            let current_sample_index = demod_start_sample + i;
            if current_sample_index >= samples.len() { break; }
            
            let sample = samples[current_sample_index];
            let freq = pll.process_sample(sample);
            
            stored_lum[i] = Self::frequency_to_color_value(freq);
        }
        
        self.memory_pool.return_lum_buffer(stored_lum.clone());
        Ok(stored_lum)
    }
    
    /// 获取指定SSTV模式的通道时序参数
    fn get_channel_params(&self, spec: &ModeSpec) -> (Vec<f64>, Vec<f64>, usize) {
        let mut chan_start = vec![0.0; 4];
        let mut chan_len = vec![0.0; 4];
        let num_chans;
        let mode = spec.mode;

        match mode {
            SstvMode::Robot36 => {
                chan_len[0] = 88.0; // (3) Y scan
                chan_len[1] = 44.0; // (6) R-Y scan or (12) B-Y scan
                
                // 所有时间都以 sync_pulse 开始(0ms)为参考零点
                chan_start[0] = spec.sync_time + spec.porch_time; // 9.0ms + 3.0ms = 12.0ms
                
                // 色度通道在Y通道、"Even/Odd"分隔符和它自己的Porch之后开始
                // Even: 12.0(Y start) + 88.0(Y scan) + 4.5(Even separator) + 1.5(Porch) = 106.0ms
                chan_start[1] = chan_start[0] + chan_len[0] + spec.septr_time + spec.chroma_porch_time.unwrap_or(0.0);
                
                // 物理上每行只有2个通道在传输
                num_chans = 2;
            },
            SstvMode::Robot72 => {
                // Y和Chroma通道有固定的扫描时长
                chan_len[0] = 138.0; // Y channel duration is 138ms
                chan_len[1] = 69.0;  // R-Y channel duration is 69ms
                chan_len[2] = 69.0;  // B-Y channel duration is 69ms

                chan_start[0] = spec.sync_time + spec.porch_time;
                // R-Y在Y、分隔符和自己的前导之后
                chan_start[1] = chan_start[0] + chan_len[0] + spec.septr_time + spec.chroma_porch_time.unwrap_or(0.0);
                // B-Y在R-Y、分隔符和自己的前导之后
                chan_start[2] = chan_start[1] + chan_len[1] + spec.septr_time + spec.chroma_porch_time.unwrap_or(0.0);
                num_chans = 3;
            },
            SstvMode::MartinM1 | SstvMode::MartinM2 => {
                let ch_len = spec.pixel_time * spec.img_width as f64;
                chan_len.iter_mut().take(3).for_each(|l| *l = ch_len);
                // Martin M1 的正确时序: Sync -> Porch -> G -> Sep -> B -> Sep -> R
                // 注意：Martin 使用相对于同步脉冲开始的绝对时间
                chan_start[0] = spec.sync_time + spec.porch_time;                    // Green
                chan_start[1] = chan_start[0] + ch_len + spec.septr_time;           // Blue  
                chan_start[2] = chan_start[1] + ch_len + spec.septr_time;           // Red
                num_chans = 3;
            },
            SstvMode::ScottieS1 | SstvMode::ScottieS2 | SstvMode::ScottieDx => {
                let ch_len = spec.pixel_time * spec.img_width as f64;
                chan_len.iter_mut().take(3).for_each(|l| *l = ch_len);

                // Scottie模式的独特时序: G -> Sep -> B -> Sync -> Porch -> R
                // 时间零点是同步脉冲结束之后、前沿(porch)开始的瞬间 (即 line_data_start_sample)

                // (8) Red Scan (通道 2) 在前沿 (porch) 之后开始
                // 其偏移是相对于 line_data_start_sample 的正值
                chan_start[2] = spec.porch_time;

                // (5) Blue Scan (通道 1) 在同步脉冲之前结束
                // 我们从同步脉冲的开始处 (-sync_time) 向后回溯一个通道的长度
                chan_start[1] = -spec.sync_time - ch_len;

                // (3) Green Scan (通道 0) 在Blue通道和它们之间的分隔符之前
                // 我们从Blue通道的开始处进一步回溯一个分隔符和一个通道的长度
                chan_start[0] = chan_start[1] - spec.septr_time - ch_len;

                num_chans = 3;
            },
            SstvMode::Pd120 => {
                // PD120是4通道模式：Y0, R-Y, B-Y, Y1
                // 每个通道都是0.19ms*640px = 121.6ms
                // 时序：20ms sync + 2.08ms porch + Y0(121.6ms) + R-Y(121.6ms) + B-Y(121.6ms) + Y1(121.6ms)
                let ch_len = spec.pixel_time * spec.img_width as f64; // 121.6ms
                
                chan_len[0] = ch_len;  // Y0 channel
                chan_len[1] = ch_len;  // R-Y channel  
                chan_len[2] = ch_len;  // B-Y channel
                chan_len[3] = ch_len;  // Y1 channel
                
                // 所有通道连续排列，无分隔符
                chan_start[0] = spec.sync_time + spec.porch_time;           // Y0: 22.08ms
                chan_start[1] = chan_start[0] + chan_len[0];                // R-Y: 143.68ms  
                chan_start[2] = chan_start[1] + chan_len[1];                // B-Y: 265.28ms
                chan_start[3] = chan_start[2] + chan_len[2];                // Y1: 386.88ms
                
                num_chans = 4;  // PD模式使用4个通道
            },
            _ => { // Martin M1, M2 and other standard modes
                let ch_len = spec.pixel_time * spec.img_width as f64;
                chan_len.iter_mut().take(3).for_each(|l| *l = ch_len);
                chan_start[0] = spec.sync_time + spec.porch_time;
                chan_start[1] = chan_start[0] + chan_len[0] + spec.septr_time;
                chan_start[2] = chan_start[1] + chan_len[1] + spec.septr_time;
                num_chans = 3;
            }
        }
        (chan_start, chan_len, num_chans)
    }

    /// 频率到颜色值的转换
    fn frequency_to_color_value(freq: f64) -> u8 {
        let value = (freq - 1500.0) / 3.1372549;
        value.round().max(0.0).min(255.0) as u8
    }

    fn create_pixel_grid_for_line(
        &self,
        spec: &ModeSpec,
        chan_start: &[f64],
        chan_len: &[f64],
        num_chans: usize,
        line_num: usize,
        line_data_start_sample: usize,
    ) -> Result<Vec<PixelPoint>> {
        let mut pixel_grid = Vec::new();
        let rate = self.sample_rate;
        let mode = spec.mode;
        let start_offset_samples = (spec.start_offset_ms / 1000.0 * rate).round();

        // --- START OF REFACTORED PIXEL GRID LOGIC ---
        match mode {
            SstvMode::Robot36 | SstvMode::Pd120 => {
                // Keep the existing complex logic for Robot36 and PD modes here
                // This part remains unchanged...
                if mode == SstvMode::Robot36 {
                    // Robot36 logic...
                    // ... (existing Robot36 code)
                    let y_channel_start_offset_ms = spec.porch_time;
                    for x in 0..spec.img_width as usize {
                        let pixel_offset_in_channel_ms = (x as f64 + 0.75) / spec.img_width as f64 * chan_len[0];
                        let total_time_offset_ms = y_channel_start_offset_ms + pixel_offset_in_channel_ms;
                        let sample_time = line_data_start_sample as f64 + (total_time_offset_ms / 1000.0 * rate) + start_offset_samples;
                        pixel_grid.push(PixelPoint { x, y: line_num, sample_time: sample_time.round() as usize, channel: 0 });
                    }
        
                    let chroma_channel_start_offset_ms = y_channel_start_offset_ms + chan_len[0] + spec.septr_time + spec.chroma_porch_time.unwrap_or(0.0);
                    let chroma_width = spec.img_width as usize / 2;
                    for x_chroma in 0..chroma_width {
                        let pixel_offset_in_channel_ms = (x_chroma as f64 + 0.75) / chroma_width as f64 * chan_len[1];
                        let total_time_offset_ms = chroma_channel_start_offset_ms + pixel_offset_in_channel_ms;
                        let sample_time = line_data_start_sample as f64 + (total_time_offset_ms / 1000.0 * rate) + start_offset_samples;
                        
                        pixel_grid.push(PixelPoint { x: x_chroma * 2, y: line_num, sample_time: sample_time.round() as usize, channel: 1 });
                        pixel_grid.push(PixelPoint { x: x_chroma * 2 + 1, y: line_num, sample_time: sample_time.round() as usize, channel: 1 });
                    }
                    return Ok(pixel_grid);
                }
                
                if mode == SstvMode::Pd120 {
                    // PD120 logic...
                    // ... (existing PD120 code)
                    if line_num % 2 != 0 {
                        return Ok(pixel_grid);
                    }
                    for channel in 0..num_chans {
                        for x in 0..spec.img_width as usize {
                            let pixel_offset_in_channel_ms = (x as f64 + 0.75) * spec.pixel_time;
                            let channel_start_offset_from_data_start_ms = chan_start[channel] - spec.sync_time;
                            let total_time_offset_ms = channel_start_offset_from_data_start_ms + pixel_offset_in_channel_ms;
                            let sample_time = line_data_start_sample as f64 + (total_time_offset_ms / 1000.0 * rate) + start_offset_samples;
                            
                            match channel {
                                0 => {
                                    pixel_grid.push(PixelPoint { x, y: line_num, sample_time: sample_time.round() as usize, channel: 0 });
                                },
                                1 | 2 => {
                                    pixel_grid.push(PixelPoint { x, y: line_num, sample_time: sample_time.round() as usize, channel });
                                    if line_num + 1 < spec.num_lines as usize {
                                        pixel_grid.push(PixelPoint { x, y: line_num + 1, sample_time: sample_time.round() as usize, channel });
                                    }
                                },
                                3 => {
                                    if line_num + 1 < spec.num_lines as usize {
                                        pixel_grid.push(PixelPoint { x, y: line_num + 1, sample_time: sample_time.round() as usize, channel: 3 });
                                    }
                                },
                                _ => {}
                            }
                        }
                    }
                    return Ok(pixel_grid);
                }
            }
            SstvMode::Robot72 => {
                // Robot72 专用实现：每行包含完整的 Y(138ms) + R-Y(69ms) + B-Y(69ms)
                // 基于截图2的规范：
                // (3) Y scan: 138ms
                // (6) R-Y scan: 69ms  
                // (9) B-Y scan: 69ms
                
                for transmission_ch in 0..num_chans { // 应该是3个通道
                    // 每个通道内部的像素时间
                    let channel_pixel_time = chan_len[transmission_ch] / spec.img_width as f64;
                    // 通道起始时间相对于line_data_start_sample的偏移
                    let channel_start_offset_from_data_start_ms = chan_start[transmission_ch] - spec.sync_time;

                    for x in 0..spec.img_width as usize {
                        // 在通道内部的像素偏移时间（使用0.5避免边缘效应）
                        let pixel_offset_in_channel_ms = (x as f64 + 0.5) * channel_pixel_time;
                        // 总的时间偏移
                        let total_time_offset_ms = channel_start_offset_from_data_start_ms + pixel_offset_in_channel_ms;
                        
                        // 计算最终的采样时间点
                        let sample_time = line_data_start_sample as f64 
                                        + (total_time_offset_ms / 1000.0 * rate)
                                        + start_offset_samples;
                        
                        pixel_grid.push(PixelPoint {
                            x,
                            y: line_num,
                            sample_time: sample_time.round() as usize,
                            channel: transmission_ch,
                        });
                    }
                }
                return Ok(pixel_grid);
            }
            _ => {
                // 为 Martin 和 Scottie 模式分别处理
                for transmission_ch in 0..num_chans {
                    for x in 0..spec.img_width as usize {
                        let pixel_offset = match spec.mode {
                            SstvMode::ScottieDx => 0.3,  // ScottieDx 使用更小的偏移来避免重影
                            SstvMode::MartinM1 | SstvMode::MartinM2 => 0.75, // Martin 使用标准偏移
                            _ => 0.75, // 其他模式使用标准偏移
                        };
                        
                        let pixel_offset_in_channel_ms = (x as f64 + pixel_offset) * spec.pixel_time;

                        // Martin 和 Scottie 使用不同的时间基准计算
                        let total_time_offset_ms = match spec.mode {
                            SstvMode::MartinM1 | SstvMode::MartinM2 => {
                                // Martin: chan_start 是相对于同步脉冲*开始*的绝对时间。
                                // line_data_start_sample 是在同步脉冲*结束*后。
                                // 因此需要减去 sync_time 来对齐时间基准。
                                chan_start[transmission_ch] + pixel_offset_in_channel_ms - spec.sync_time
                            },
                            SstvMode::ScottieS1 | SstvMode::ScottieS2 | SstvMode::ScottieDx => {
                                // Scottie: chan_start 已经计算为相对于 line_data_start_sample 的偏移。
                                // 无需额外调整。
                                chan_start[transmission_ch] + pixel_offset_in_channel_ms
                            },
                            _ => {
                                // 其他模式（如Robot系列YUV）不在此分支处理，但为安全起见提供回退
                                chan_start[transmission_ch] + pixel_offset_in_channel_ms - spec.sync_time
                            }
                        };
                        
                        let sample_time = line_data_start_sample as f64 
                                        + (total_time_offset_ms / 1000.0 * rate) 
                                        + start_offset_samples;

                        pixel_grid.push(PixelPoint {
                            x,
                            y: line_num,
                            sample_time: sample_time.round() as usize,
                            channel: transmission_ch,
                        });
                    }
                }
            }
        }
        // --- END OF REFACTORED PIXEL GRID LOGIC ---

        Ok(pixel_grid)
    }

    /// 修复YUV到RGB转换，使用ITU-R BT.601标准系数
    fn yuv_to_rgb_bt601(y: f64, u: f64, v: f64) -> (u8, u8, u8) {
        // ITU-R BT.601标准转换矩阵
        let r = y + 1.402 * v;
        let g = y - 0.344136 * u - 0.714136 * v;  // 精确系数
        let b = y + 1.772 * u;
        
        // 限制到0-255范围
        let r = (r.clamp(0.0, 255.0)) as u8;
        let g = (g.clamp(0.0, 255.0)) as u8;
        let b = (b.clamp(0.0, 255.0)) as u8;
        
        (r, g, b)
    }

    /// 【新增】获取当前模式的规格
    pub fn get_spec(&self) -> &ModeSpec {
        &self.spec
    }
}