use crate::dsp_tools::{Goertzel, PeriodHistogram};
use crate::events::SignalEvent;

pub struct SyncDetector {
    goertzel_1200: Goertzel,
    histogram: PeriodHistogram,
    sample_rate: f64,
}

impl SyncDetector {
    pub fn new(sample_rate: u32) -> Self {
        let sample_rate_f64 = sample_rate as f64;
        // 脉冲检测窗口大小，例如10ms
        let pulse_window_samples = (0.010 * sample_rate_f64).round() as usize;
        Self {
            sample_rate: sample_rate_f64,
            goertzel_1200: Goertzel::new(sample_rate_f64, 1200.0, pulse_window_samples),
            histogram: PeriodHistogram::new(sample_rate_f64),
        }
    }

    pub fn process_chunk(&mut self, samples: &[f32], last_sync_pos: usize) -> Vec<crate::events::SignalEvent> {
        let mut events = Vec::new();
        let step_size = (self.sample_rate * 0.001).round() as usize; // 优化为1ms步进，提高精度
        let mut last_pulse_pos = last_sync_pos;

        // 【增强】动态调整检测阈值
        let mut energy_samples = Vec::new();
        
        for i in (0..samples.len()).step_by(step_size) {
            let end = (i + self.goertzel_1200.window_size()).min(samples.len());
            let chunk = &samples[i..end];

            if chunk.len() < self.goertzel_1200.window_size() {
                break;
            }

            self.goertzel_1200.reset();
            for &sample in chunk {
                self.goertzel_1200.process_sample(sample);
            }
            let mag_sq = self.goertzel_1200.get_magnitude_squared();
            energy_samples.push(mag_sq);
        }

        // 计算动态阈值（基于能量分布）
        if !energy_samples.is_empty() {
            energy_samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let median_energy = energy_samples[energy_samples.len() / 2];
            let q75_energy = energy_samples[(energy_samples.len() * 3) / 4];
            
            // 动态阈值：使用中位数的2倍或75分位数的1.5倍，取较大者
            let dynamic_threshold = (median_energy * 2.0).max(q75_energy * 1.5).max(1e-6);
            
            println!("[SYNC-DETECTOR] 动态阈值计算:");
            println!("[SYNC-DETECTOR]   - 能量样本数: {}", energy_samples.len());
            println!("[SYNC-DETECTOR]   - 中位数能量: {:.2e}", median_energy);
            println!("[SYNC-DETECTOR]   - 75分位数能量: {:.2e}", q75_energy);
            println!("[SYNC-DETECTOR]   - 使用阈值: {:.2e}", dynamic_threshold);

            // 重新扫描，使用动态阈值检测脉冲
            for i in (0..samples.len()).step_by(step_size) {
                let end = (i + self.goertzel_1200.window_size()).min(samples.len());
                let chunk = &samples[i..end];

                if chunk.len() < self.goertzel_1200.window_size() {
                    break;
                }

                self.goertzel_1200.reset();
                for &sample in chunk {
                    self.goertzel_1200.process_sample(sample);
                }
                let mag_sq = self.goertzel_1200.get_magnitude_squared();
                
                if mag_sq > dynamic_threshold {
                    // 避免在同一个脉冲内重复检测（增加最小间隔）
                    let min_pulse_interval = (self.sample_rate * 0.020).round() as usize; // 20ms最小间隔
                    if i > last_pulse_pos + min_pulse_interval {
                        self.histogram.add_pulse(i);
                        last_pulse_pos = i;
                        println!("[SYNC-DETECTOR] 检测到脉冲 @ {} (能量: {:.2e})", i, mag_sq);
                    }
                }
            }
        }

        // 【增强】更严格的周期分析
        if let Some((period_samples, confidence)) = self.histogram.analyze() {
            let period_ms = (period_samples as f64 / self.sample_rate * 1000.0).round() as usize;
            
            // 提高置信度要求和周期合理性检查
            let is_reasonable_period = period_ms >= 40 && period_ms <= 500; // 40ms-500ms范围
            let min_confidence = 0.6; // 降低到60%以提高检测灵敏度
            
            if confidence > min_confidence && is_reasonable_period {
                println!("[SYNC-DETECTOR] ✅ 稳定周期检测成功:");
                println!("[SYNC-DETECTOR]   - 周期: {}ms ({} 样本)", period_ms, period_samples);
                println!("[SYNC-DETECTOR]   - 置信度: {:.3}", confidence);
                println!("[SYNC-DETECTOR]   - 当前位置: {} 样本", last_pulse_pos);
                
                events.push(SignalEvent::StableSyncDetected {
                    line_duration_ms: period_ms,
                    current_sync_pos: last_pulse_pos,
                    confidence,
                });
            } else {
                println!("[SYNC-DETECTOR] ⚠️  周期不稳定或不合理:");
                println!("[SYNC-DETECTOR]   - 周期: {}ms (合理: {})", period_ms, is_reasonable_period);
                println!("[SYNC-DETECTOR]   - 置信度: {:.3} (需要: > {:.2})", confidence, min_confidence);
            }
        }
        
        events
    }
}