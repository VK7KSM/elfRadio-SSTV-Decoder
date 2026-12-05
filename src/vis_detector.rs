//! VIS码检测系统
//!
//! 实现了SSTV信号的校准头（Calibration Header）和VIS（Vertical Interval Signaling）码的检测功能。

use crate::error::{Result, SstvError};
use crate::dsp_tools::Goertzel;
use crate::sstv::SstvMode;
use crate::events::SignalEvent;

/// VIS码检测结果
#[derive(Debug, Clone)]
pub struct VisDetectionResult {
    pub mode: SstvMode,
    pub vis_code: u8,
    pub confidence: f64,
    pub start_position: usize,
    /// 新增：信号完整性标志
    /// true: 检测到完整的前导音+VIS+停止位序列（完整SSTV文件）
    /// false: 只检测到VIS码，无完整前导音序列（非完整SSTV文件）
    pub signal_integrity: bool,
}

/// VIS码检测器
pub struct VisDetector {
    sample_rate: f64,
    // --- 新增Goertzel检测器 ---
    goertzel_1900: Goertzel,
    goertzel_1200: Goertzel,
}

impl VisDetector {
    pub fn new(sample_rate: u32) -> Self {
        let sample_rate_f64 = sample_rate as f64;
        // VIS Header窗口大小为10ms
        let header_window_samples = (0.010 * sample_rate_f64).round() as usize;

        Self {
            sample_rate: sample_rate_f64,
            goertzel_1900: Goertzel::new(sample_rate_f64, 1900.0, header_window_samples),
            goertzel_1200: Goertzel::new(sample_rate_f64, 1200.0, header_window_samples),
        }
    }

    /// 新的公共函数，用于在音频流的初始部分检测所有VIS事件并返回一个列表。
    pub fn detect_all_vis_events(&mut self, samples: &[f32]) -> Result<Vec<SignalEvent>> {
        const VIS_SEARCH_DURATION_S: f64 = 15.0; // 仅搜索前15秒

        let mut events = Vec::new();
        let sample_rate_f64 = self.sample_rate;

        // 从 find_header 复制并调整逻辑
        let break_offset_s = 0.300;
        let leader_offset_s = 0.010 + break_offset_s;
        let vis_start_offset_s = 0.300 + leader_offset_s;
        let hdr_size_s = 0.030 + vis_start_offset_s;
        let hdr_window_size_s = 0.010;

        let header_size_samples = (hdr_size_s * sample_rate_f64).round() as usize;
        let window_samples = (hdr_window_size_s * sample_rate_f64).round() as usize;
        let jump_samples = (0.002 * sample_rate_f64).round() as usize;

        let leader_1_sample = 0;
        let break_sample = (break_offset_s * sample_rate_f64).round() as usize;
        let leader_2_sample = (leader_offset_s * sample_rate_f64).round() as usize;
        let vis_start_sample = (vis_start_offset_s * sample_rate_f64).round() as usize;

        if samples.len() < header_size_samples {
            return Ok(events);
        }

        let search_limit_samples = (VIS_SEARCH_DURATION_S * sample_rate_f64).round() as usize;
        let search_end_limit = (samples.len() - header_size_samples).min(search_limit_samples);
        
        let mut current_sample = 0;
        while current_sample < search_end_limit {
            let search_end = current_sample + header_size_samples;
            let search_area = &samples[current_sample..search_end];

            let leader_1_search = (leader_1_sample + window_samples).min(search_area.len());
            let break_search = (break_sample + window_samples).min(search_area.len());
            let leader_2_search = (leader_2_sample + window_samples).min(search_area.len());
            let vis_start_search = (vis_start_sample + window_samples).min(search_area.len());

            if leader_1_search <= leader_1_sample || break_search <= break_sample ||
               leader_2_search <= leader_2_sample || vis_start_search <= vis_start_sample {
                current_sample += jump_samples;
                continue;
            }

            let leader_1_area = &search_area[leader_1_sample..leader_1_search];
            let break_area = &search_area[break_sample..break_search];
            let leader_2_area = &search_area[leader_2_sample..leader_2_search];
            let vis_start_area = &search_area[vis_start_sample..vis_start_search];

            self.goertzel_1900.reset();
            for &s in leader_1_area { self.goertzel_1900.process_sample(s); }
            let p1_1900 = self.goertzel_1900.get_magnitude_squared();

            self.goertzel_1200.reset();
            for &s in leader_1_area { self.goertzel_1200.process_sample(s); }
            let p1_1200 = self.goertzel_1200.get_magnitude_squared();

            self.goertzel_1200.reset();
            for &s in break_area { self.goertzel_1200.process_sample(s); }
            let p2_1200 = self.goertzel_1200.get_magnitude_squared();

            self.goertzel_1900.reset();
            for &s in break_area { self.goertzel_1900.process_sample(s); }
            let p2_1900 = self.goertzel_1900.get_magnitude_squared();

            self.goertzel_1900.reset();
            for &s in leader_2_area { self.goertzel_1900.process_sample(s); }
            let p3_1900 = self.goertzel_1900.get_magnitude_squared();

            self.goertzel_1200.reset();
            for &s in leader_2_area { self.goertzel_1200.process_sample(s); }
            let p3_1200 = self.goertzel_1200.get_magnitude_squared();

            self.goertzel_1200.reset();
            for &s in vis_start_area { self.goertzel_1200.process_sample(s); }
            let p4_1200 = self.goertzel_1200.get_magnitude_squared();

            self.goertzel_1900.reset();
            for &s in vis_start_area { self.goertzel_1900.process_sample(s); }
            let p4_1900 = self.goertzel_1900.get_magnitude_squared();

            let energy_ratio_threshold = 2.0;
            // 【核心修复】将能量阈值从 0.01 (1e-2) 降低到 1e-5。
            // 这个值比最初的 1e-6 高10倍，足以过滤纯噪声，但比 0.01 低1000倍，
            // 确保能灵敏地捕捉到中等音量的真实信号。
            let min_energy_threshold = 1e-4;

            if p1_1900 > energy_ratio_threshold * p1_1200 && p1_1900 > min_energy_threshold &&
               p2_1200 > energy_ratio_threshold * p2_1900 && p2_1200 > min_energy_threshold &&
               p3_1900 > energy_ratio_threshold * p3_1200 && p3_1900 > min_energy_threshold &&
               p4_1200 > energy_ratio_threshold * p4_1900 && p4_1200 > min_energy_threshold {
                
                // 为了便于调试，增加一条日志，确认VIS头的结构和能量均已通过验证
                println!("[VIS日志] ✅ VIS头结构在样本 {} 处匹配成功，能量 {:.2e} > 阈值 {:.2e}. 开始解码数据位...", current_sample, p1_1900, min_energy_threshold);
                let header_end_sample = current_sample + header_size_samples;

                // --- 【核心修复】为流式解码增加数据完整性预检查 ---
                // 在尝试解码数据位之前，先确认所需的所有数据是否都已在缓冲区中。
                // 1个VIS码包含 7个数据位 + 1个奇偶校验位 + 1个停止位 = 9个位。
                let bit_duration_s = 0.030;
                let num_bits_required = 9;
                let bit_samples = (bit_duration_s * self.sample_rate).round() as usize;
                let samples_required_for_bits = num_bits_required * bit_samples;

                if header_end_sample + samples_required_for_bits > samples.len() {
                    // 这是流式解码中的正常情况：找到了头，但数据还没传完。
                    // 我们不应将其视为错误，而是记录并等待更多数据。
                    println!("[VIS日志] 找到VIS头，但数据位不完整 (需要 {} 样本，实际可用 {}). 等待下一音频块...",
                             samples_required_for_bits, samples.len().saturating_sub(header_end_sample));
                    
                    // 继续在缓冲区中搜索下一个可能的（更早出现的）VIS头，而不是在这里卡住。
                    current_sample += jump_samples;
                    continue;
                }
                // --- 修复结束 ---
                
                // 【核心修复】正确处理解码结果，即使失败也继续搜索下一个可能的VIS码
                match self.decode_vis_bits(samples, header_end_sample) {
                    Ok(Some(detection_result)) => {
                        let event = if detection_result.signal_integrity {
                            // 完整信号：检测到前导音+VIS+停止位
                            SignalEvent::CompleteVisCodeDetected {
                                mode: detection_result.mode,
                                end_position: detection_result.start_position,
                                confidence: detection_result.confidence as f32,
                            }
                        } else {
                            // 不完整信号：只检测到VIS码
                            SignalEvent::IncompleteVisCodeDetected {
                                mode: detection_result.mode,
                                end_position: detection_result.start_position,
                                confidence: detection_result.confidence as f32,
                            }
                        };
                        events.push(event);
                        // 找到一个就返回，因为流式信号通常只有一个VIS码
                        return Ok(events);
                    }
                    Ok(None) => {
                        // decode_vis_bits 内部逻辑没有返回 Ok(None) 的情况，但作为健壮性处理
                    }
                    Err(e) => {
                        // 如果解码失败（例如奇偶校验错误），记录日志并继续搜索，而不是立即返回错误
                        println!("[VIS日志] 在样本 {} 处解码VIS位失败: {:?}. 将继续搜索...", current_sample, e);
                    }
                }
            }
            current_sample += jump_samples;
        }
        Ok(events)
    }

    /// 解码8个VIS数据位 + PARITY位 + 停止位
    fn decode_vis_bits(&mut self, samples: &[f32], vis_start_sample: usize) -> Result<Option<VisDetectionResult>> {
        println!("[VIS日志] 开始从样本 {} 解码VIS数据位...", vis_start_sample);
        
        // VIS位持续时间为30ms
        let bit_samples = (0.030 * self.sample_rate).round() as usize;
        let mut vis_bits = Vec::new();
        
        println!("[VIS日志] VIS位长度: {} 样本 (30ms)", bit_samples);

        // 解码7个VIS数据位
        for bit_idx in 0..7 {
            let bit_offset = vis_start_sample + bit_idx * bit_samples;
            
            if bit_offset + bit_samples > samples.len() {
                println!("[VIS日志] ❌ VIS位 {} 超出音频范围", bit_idx);
                return Err(SstvError::VisCodeError("VIS解码时音频数据不足".into()));
            }
            
            let bit_slice = &samples[bit_offset..bit_offset + bit_samples];
            
            // 动态创建Goertzel实例以确保状态纯净
            let mut goertzel_1100 = Goertzel::new(self.sample_rate, 1100.0, bit_slice.len());
            let mut goertzel_1300 = Goertzel::new(self.sample_rate, 1300.0, bit_slice.len());

            for &s in bit_slice {
                goertzel_1100.process_sample(s);
                goertzel_1300.process_sample(s);
            }
            let p_1100 = goertzel_1100.get_magnitude_squared();
            let p_1300 = goertzel_1300.get_magnitude_squared();

            // 比较能量来确定bit值
            // 1100Hz = 1, 1300Hz = 0
            let bit = if p_1100 > p_1300 { 1 } else { 0 };
            vis_bits.push(bit);
            
            println!("[VIS日志]   VIS位 {}: 能量 1100Hz={:.2e}, 1300Hz={:.2e} => {} (样本{}-{})",
                     bit_idx, p_1100, p_1300, bit, bit_offset, bit_offset + bit_samples);
        }

        // 解码PARITY位（第8位）
        let parity_bit_offset = vis_start_sample + 7 * bit_samples;
        if parity_bit_offset + bit_samples > samples.len() {
            println!("[VIS日志] ❌ PARITY位超出音频范围");
            return Err(SstvError::VisCodeError("PARITY位解码时音频数据不足".into()));
        }
        
        let parity_slice = &samples[parity_bit_offset..parity_bit_offset + bit_samples];
        let mut goertzel_1100 = Goertzel::new(self.sample_rate, 1100.0, parity_slice.len());
        let mut goertzel_1300 = Goertzel::new(self.sample_rate, 1300.0, parity_slice.len());

        for &s in parity_slice {
            goertzel_1100.process_sample(s);
            goertzel_1300.process_sample(s);
        }
        let p_1100 = goertzel_1100.get_magnitude_squared();
        let p_1300 = goertzel_1300.get_magnitude_squared();

        let parity_bit = if p_1100 > p_1300 { 1 } else { 0 };
        println!("[VIS日志]   PARITY位: 能量 1100Hz={:.2e}, 1300Hz={:.2e} => {} (样本{}-{})",
                 p_1100, p_1300, parity_bit, parity_bit_offset, parity_bit_offset + bit_samples);

        // 奇偶校验
        let data_sum: u8 = vis_bits.iter().sum();
        let calculated_parity = data_sum % 2;
        let parity_check = calculated_parity == parity_bit;
        
        println!("[VIS日志] 奇偶校验: 数据位={:?}, 和={}, 计算校验位={}, 实际校验位={}, 结果={}", 
                 vis_bits, data_sum, calculated_parity, parity_bit, if parity_check {"✅通过"} else {"❌失败"});

        if !parity_check {
            println!("[VIS日志] ❌ 奇偶校验失败！");
            return Err(SstvError::VisCodeError("VIS码奇偶校验失败".into()));
        }

        // 检测1200Hz停止位（第9位）
        let stop_bit_offset = vis_start_sample + 8 * bit_samples;
        let mut stop_bit_detected = false;
        
        if stop_bit_offset + bit_samples <= samples.len() {
            let stop_slice = &samples[stop_bit_offset..stop_bit_offset + bit_samples];
            let mut goertzel_1200 = Goertzel::new(self.sample_rate, 1200.0, stop_slice.len());
            let mut goertzel_1500 = Goertzel::new(self.sample_rate, 1500.0, stop_slice.len()); // 用作对比
            
            for &s in stop_slice {
                goertzel_1200.process_sample(s);
                goertzel_1500.process_sample(s);
            }
            
            let energy_1200 = goertzel_1200.get_magnitude_squared();
            let energy_1500 = goertzel_1500.get_magnitude_squared();
            
            // 停止位检测条件：1200Hz能量明显大于1500Hz
            if energy_1200 > energy_1500 * 1.5 && energy_1200 > 1e-7 {
                stop_bit_detected = true;
                println!("[VIS日志] ✅ 检测到1200Hz停止位 (样本{}-{}): 1200Hz={:.2e}, 1500Hz={:.2e}",
                         stop_bit_offset, stop_bit_offset + bit_samples, energy_1200, energy_1500);
            } else {
                println!("[VIS日志] ⚠️  未检测到1200Hz停止位: 1200Hz={:.2e}, 1500Hz={:.2e}",
                         energy_1200, energy_1500);
            }
        } else {
            println!("[VIS日志] ⚠️  停止位超出音频范围，无法检测");
        }

        // 转换位序列为VIS码 (LSB first)
        let mut vis_code = 0u8;
        for (i, &bit) in vis_bits.iter().enumerate() {
            vis_code |= bit << i;
        }

        println!("[VIS日志] 解码的VIS码: {} (二进制: {:07b})", vis_code, vis_code);

        // 查找对应模式
        match SstvMode::from_vis(vis_code) {
            Some(mode) => {
                println!("[VIS日志] ✅ 成功识别SSTV模式: {:?}", mode);
                
                // 计算VIS真正的结束位置（包含停止位）
                let true_vis_end_position = if stop_bit_detected {
                    stop_bit_offset + bit_samples
                } else {
                    vis_start_sample + 8 * bit_samples // PARITY位结束位置
                };
                
                Ok(Some(VisDetectionResult {
                    mode,
                    vis_code,
                    confidence: 1.0,
                    start_position: true_vis_end_position,
                    signal_integrity: stop_bit_detected, // 关键：信号完整性标志
                }))
            },
            None => {
                println!("[VIS日志] ❌ 未知VIS码: {}", vis_code);
                Err(SstvError::UnsupportedVisCode(vis_code))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_bits_to_vis_code() {
        // Martin M1 (VIS: 44 = 0101100) -> bits are LSB first: 0,0,1,1,0,1,0
        let bits = vec![0, 0, 1, 1, 0, 1, 0];
        let mut vis_code = 0u8;
        for (i, &bit) in bits.iter().enumerate() {
            vis_code |= bit << i;
        }
        assert_eq!(vis_code, 44);
    }
}