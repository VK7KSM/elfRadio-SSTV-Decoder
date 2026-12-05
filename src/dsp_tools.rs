//! 包含SSTV解码所需的核心DSP算法，如Goertzel和锁相环（PLL）。


/// Goertzel算法检测器，用于高效检测单个频率的能量
pub struct Goertzel {
    cosine: f64,
    s1: f64,
    s2: f64,
    n: usize,
    count: usize,
}

impl Goertzel {
    /// 创建一个新的Goertzel实例
    pub fn new(sample_rate: f64, target_freq: f64, block_size: usize) -> Self {
        let k = ((block_size as f64 * target_freq) / sample_rate).round();
        let omega = (2.0 * std::f64::consts::PI * k) / block_size as f64;
        Self {
            cosine: 2.0 * omega.cos(),
            s1: 0.0,
            s2: 0.0,
            n: block_size,
            count: 0,
        }
    }

    /// 重置检测器状态，以便重用
    pub fn reset(&mut self) {
        self.s1 = 0.0;
        self.s2 = 0.0;
        self.count = 0;
    }

    /// 处理单个音频样本
    pub fn process_sample(&mut self, sample: f32) {
        if self.count >= self.n { return; }
        let s0 = sample as f64 + self.cosine * self.s1 - self.s2;
        self.s2 = self.s1;
        self.s1 = s0;
        self.count += 1;
    }

    /// 计算并返回当前块中目标频率的能量（幅度的平方）
    pub fn get_magnitude_squared(&self) -> f64 {
        if self.count < self.n { return 0.0; }
        self.s1 * self.s1 + self.s2 * self.s2 - self.cosine * self.s1 * self.s2
    }

    pub fn window_size(&self) -> usize {
        self.n
    }
}

/// 一个完整的、用于FM解调的二阶自适应锁相环（PLL）
pub struct Pll {
    // State variables
    phase_error: f64,
    integrator: f64,
    vco_phase: f64,
    pub vco_freq: f64,
    bandwidth_scale_state: f64,
    lpf_i: f64,
    lpf_q: f64,

    // Parameters
    center_freq: f64,
    sample_rate: f64,
    zeta: f64,
    omega_n_max: f64,
    // --- 新增控制字段 ---
    gain_correction_enabled: bool,
    integrator_min: f64,
    integrator_max: f64,
}

impl Pll {
    /// 创建一个新的PLL实例 (最终模式感知版)
    pub fn new(sample_rate: f64, spec: &crate::sstv::ModeSpec) -> Self { // <-- 签名改变
        let center_freq = 1900.0;
        let zeta = 0.9;
        let bandwidth_factor = spec.pll_bandwidth_factor; // 从spec获取
        
        let pixel_rate = 1.0 / (spec.pixel_time / 1000.0);
        let bandwidth = pixel_rate * bandwidth_factor;
        let omega_n_max = bandwidth * 2.0 * std::f64::consts::PI;

        // 根据spec设置积分器限幅
        let (integrator_min, integrator_max) = match spec.pll_integrator_limit_hz {
            Some(limit_hz) => {
                let limit_rad_s = 2.0 * std::f64::consts::PI * limit_hz;
                (-limit_rad_s, limit_rad_s)
            },
            None => (f64::NEG_INFINITY, f64::INFINITY), // 不限幅
        };

        println!("[PLL] New instance created (Adaptive):");
        println!("[PLL]   - Sample Rate: {:.1} Hz", sample_rate);
        println!("[PLL]   - Center Freq: {:.1} Hz", center_freq);
        println!("[PLL]   - Pixel Time: {:.4} ms", spec.pixel_time);
        println!("[PLL]   - Bandwidth Factor: {:.4}", bandwidth_factor);
        println!("[PLL]   - Max Omega_n: {:.3}", omega_n_max);
        println!("[PLL]   - Integrator Limit: {:.1} Hz", spec.pll_integrator_limit_hz.unwrap_or(0.0));
        println!("[PLL]   - Gain Correction: {}", spec.pll_gain_correction);


        Self {
            phase_error: 0.0,
            integrator: 0.0,
            vco_phase: 0.0,
            vco_freq: center_freq,
            center_freq,
            sample_rate,
            zeta,
            omega_n_max,
            bandwidth_scale_state: 1.0,
            lpf_i: 0.0,
            lpf_q: 0.0,
            gain_correction_enabled: spec.pll_gain_correction,
            integrator_min,
            integrator_max,
        }
    }

    /// 重置PLL的内部状态
    pub fn reset(&mut self) {
        println!("[PLL] State reset.");
        self.phase_error = 0.0;
        self.integrator = 0.0;
        self.vco_phase = 0.0;
        self.vco_freq = self.center_freq;
        self.bandwidth_scale_state = 1.0;
        self.lpf_i = 0.0;
        self.lpf_q = 0.0;
    }

    /// 处理单个音频样本并返回瞬时频率
    pub fn process_sample(&mut self, sample: f32) -> f64 {
        let vco_i = self.vco_phase.cos();
        let vco_q = -self.vco_phase.sin();

        let mixed_i = (sample as f64) * vco_i;
        let mixed_q = (sample as f64) * vco_q;

        let alpha_lpf = 0.1;
        self.lpf_i = alpha_lpf * mixed_i + (1.0 - alpha_lpf) * self.lpf_i;
        self.lpf_q = alpha_lpf * mixed_q + (1.0 - alpha_lpf) * self.lpf_q;

        self.phase_error = self.lpf_q.atan2(self.lpf_i);

        let error_abs = self.phase_error.abs();
        let lock_threshold = 0.4;
        let min_bw_factor = 0.1;

        let target_bw_scale_factor = if error_abs > lock_threshold {
            1.0
        } else {
            min_bw_factor + (error_abs / lock_threshold).powf(0.5) * (1.0 - min_bw_factor)
        };

        let alpha_bw_smooth = 0.0002;
        self.bandwidth_scale_state = alpha_bw_smooth * target_bw_scale_factor + (1.0 - alpha_bw_smooth) * self.bandwidth_scale_state;

        let current_omega_n = self.omega_n_max * self.bandwidth_scale_state;
        let current_kp = 2.0 * self.zeta * current_omega_n;
        let current_ki = current_omega_n * current_omega_n;

        let leaky_factor = 0.9999;
        let proportional_rad_s = current_kp * self.phase_error;
        self.integrator = self.integrator * leaky_factor + (current_ki * self.phase_error / self.sample_rate);
        
        // 应用积分器限幅 (现在它对所有模式都适用，但慢速模式的边界是无穷大)
        self.integrator = self.integrator.clamp(self.integrator_min, self.integrator_max);
        
        // --- START OF THE FINAL, MODE-AWARE CORRECTION ---
        if self.gain_correction_enabled {
            // **修正路径 (用于Robot等高速模式):**
            // 将P和I分量之和，从 rad/s 统一转换到 Hz
            let total_correction_hz = (proportional_rad_s + self.integrator) / (2.0 * std::f64::consts::PI);
            self.vco_freq = self.center_freq + total_correction_hz;
        } else {
            // **原始路径 (用于Martin等慢速模式):**
            // 保持您原来完美工作的、但单位不匹配的逻辑
            self.vco_freq = self.center_freq + proportional_rad_s + self.integrator;
        }
        // --- END OF THE FINAL, MODE-AWARE CORRECTION ---

        self.vco_phase += 2.0 * std::f64::consts::PI * self.vco_freq / self.sample_rate;

        if self.vco_phase > std::f64::consts::PI {
            self.vco_phase -= 2.0 * std::f64::consts::PI;
        } else if self.vco_phase < -std::f64::consts::PI {
            self.vco_phase += 2.0 * std::f64::consts::PI;
        }

        self.vco_freq
    }
}
use std::collections::HashMap;

pub struct PeriodHistogram {
    counts: HashMap<usize, usize>, // Key: 周期(ms), Value: 出现次数
    last_pulse_position: Option<usize>,
    sample_rate: f64,
}

impl PeriodHistogram {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            counts: HashMap::new(),
            last_pulse_position: None,
            sample_rate,
        }
    }

    pub fn add_pulse(&mut self, pulse_position: usize) {
        if let Some(last_pos) = self.last_pulse_position {
            let sample_interval = pulse_position - last_pos;
            let period_ms = (sample_interval as f64 / self.sample_rate * 1000.0).round() as usize;
            
            // 将相近的周期合并，例如合并±2ms的抖动
            let mut merged = false;
            for i in -2..=2 {
                // 关键修复：在转换为usize之前，检查是否为负数
                let key_to_check_i32 = period_ms as i32 + i;
                if key_to_check_i32 < 0 {
                    continue;
                }
                let key_to_check = key_to_check_i32 as usize;

                if self.counts.contains_key(&key_to_check) {
                    *self.counts.get_mut(&key_to_check).unwrap() += 1;
                    merged = true;
                    break;
                }
            }
            if !merged {
                *self.counts.entry(period_ms).or_insert(0) += 1;
            }
        }
        self.last_pulse_position = Some(pulse_position);
    }

    pub fn analyze(&self) -> Option<(usize, f32)> {
        let total_votes: usize = self.counts.values().sum();
        
        // 【增强】降低最小样本要求，但增加质量检查
        if total_votes < 8 { 
            return None; 
        }

        // 找到最高票数的周期
        if let Some((&best_period, &max_votes)) = self.counts.iter().max_by_key(|&(_, count)| count) {
            let confidence = max_votes as f32 / total_votes as f32;
            
            // 【增强】检查数据质量：排除明显异常的单一样本
            let num_unique_periods = self.counts.len();
            let average_votes = total_votes as f32 / num_unique_periods as f32;
            
            // 如果最高票数远超平均值，说明数据集中度高（好现象）
            let concentration_factor = max_votes as f32 / average_votes;
            
            // 动态调整置信度要求
            let min_confidence = if concentration_factor > 3.0 {
                0.5  // 数据集中度高时，降低置信度要求
            } else {
                0.65 // 数据分散时，提高置信度要求
            };
            
            println!("[PERIOD-HISTOGRAM] 周期分析:");
            println!("[PERIOD-HISTOGRAM]   - 总票数: {}", total_votes);
            println!("[PERIOD-HISTOGRAM]   - 唯一周期数: {}", num_unique_periods);
            println!("[PERIOD-HISTOGRAM]   - 最佳周期: {}ms (票数: {})", best_period, max_votes);
            println!("[PERIOD-HISTOGRAM]   - 集中度因子: {:.2}", concentration_factor);
            println!("[PERIOD-HISTOGRAM]   - 置信度: {:.3} (需要: > {:.2})", confidence, min_confidence);
            
            if confidence > min_confidence {
                return Some((best_period, confidence));
            }
        }
        
        None
    }
}