//! 音频处理和WAV文件处理模块
//! 
//! 本模块提供音频文件读取和WAV文件输出功能，专门用于SSTV解码器。

use crate::error::{Result, SstvError};
use hound::{WavSpec, WavWriter as HoundWavWriter};
use std::path::Path;
use rayon::prelude::*;
use std::io::{Read};

/// WAV文件写入器
pub struct WavWriter {
    spec: WavSpec,
    writer: Option<HoundWavWriter<std::io::BufWriter<std::fs::File>>>,
}

impl WavWriter {
    /// 创建新的WAV写入器
    pub fn new<P: AsRef<Path>>(filename: P, sample_rate: u32) -> Result<Self> {
        let spec = WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };

        let writer = HoundWavWriter::create(filename, spec)?;

        Ok(Self {
            spec,
            writer: Some(writer),
        })
    }

    /// 写入i16样本
    pub fn write_samples(&mut self, samples: &[i16]) -> Result<()> {
        if let Some(ref mut writer) = self.writer {
            for &sample in samples {
                writer.write_sample(sample)?;
            }
        }
        Ok(())
    }

    /// 将浮点音频样本写入WAV文件
    pub fn write_samples_f32<P: AsRef<Path>>(path: P, samples: &[f32], sample_rate: u32) -> Result<()> {
        let spec = WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };

        let mut writer = HoundWavWriter::create(path, spec)?;

        // 将浮点样本转换为16位整数
        for &sample in samples {
            let sample_i16 = (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
            writer.write_sample(sample_i16)?;
        }

        writer.finalize()?;
        Ok(())
    }

    /// 完成写入并关闭文件
    pub fn finalize(&mut self) -> Result<()> {
        if let Some(writer) = self.writer.take() {
            writer.finalize()?;
        }
        Ok(())
    }

    /// 获取WAV规格
    pub fn spec(&self) -> &WavSpec {
        &self.spec
    }
}

/// 音频效果处理模块
pub mod effects {
    /// 应用音量调整
    pub fn apply_volume(samples: &mut [f32], volume: f32) {
        for sample in samples.iter_mut() {
            *sample *= volume;
        }
    }

    /// 应用淡入效果
    pub fn apply_fade_in(samples: &mut [f32], fade_samples: usize) {
        let fade_samples = fade_samples.min(samples.len());
        for (i, sample) in samples.iter_mut().take(fade_samples).enumerate() {
            let factor = i as f32 / fade_samples as f32;
            *sample *= factor;
        }
    }

    /// 应用淡出效果
    pub fn apply_fade_out(samples: &mut [f32], fade_samples: usize) {
        let fade_samples = fade_samples.min(samples.len());
        let start_idx = samples.len().saturating_sub(fade_samples);
        
        for (i, sample) in samples.iter_mut().skip(start_idx).enumerate() {
            let factor = 1.0 - (i as f32 / fade_samples as f32);
            *sample *= factor;
        }
    }

    /// 应用低通滤波器（简单的一阶滤波器）
    pub fn apply_lowpass_filter(samples: &mut [f32], cutoff_ratio: f32) {
        if samples.is_empty() || cutoff_ratio >= 1.0 {
            return;
        }

        let alpha = cutoff_ratio.clamp(0.0, 1.0);
        let mut prev_sample = samples[0];

        for sample in samples.iter_mut().skip(1) {
            *sample = alpha * *sample + (1.0 - alpha) * prev_sample;
            prev_sample = *sample;
        }
    }

    /// 应用高通滤波器
    pub fn apply_highpass_filter(samples: &mut [f32], cutoff_ratio: f32) {
        if samples.is_empty() || cutoff_ratio <= 0.0 {
            return;
        }

        let alpha = (1.0 - cutoff_ratio).clamp(0.0, 1.0);
        let mut prev_input = samples[0];
        let mut prev_output = samples[0];

        for sample in samples.iter_mut().skip(1) {
            let current_input = *sample;
            *sample = alpha * (prev_output + current_input - prev_input);
            prev_input = current_input;
            prev_output = *sample;
        }
    }

    /// 应用带通滤波器
    pub fn apply_bandpass_filter(samples: &mut [f32], low_cutoff: f32, high_cutoff: f32) {
        // 先应用高通滤波器
        apply_highpass_filter(samples, low_cutoff);
        // 再应用低通滤波器
        apply_lowpass_filter(samples, high_cutoff);
    }
}

/// 从WAV文件加载音频数据（混合策略：快速路径 + 兼容回退）
pub fn load_wav_file<P: AsRef<Path>>(path: P) -> Result<(Vec<f32>, u32)> {
    let mut file = std::fs::File::open(&path)?;
    
    // --- 快速路径判断逻辑 ---
    // 这个判断过程非常快，只涉及几次文件读取和字节比较
    let mut header = [0u8; 12];
    if file.read_exact(&mut header).is_ok() &&
       &header[0..4] == b"RIFF" &&
       &header[8..12] == b"WAVE" {
        
        // 寻找 "fmt " 和 "data" 块
        let mut fmt_chunk_header = [0u8; 8];
        if file.read_exact(&mut fmt_chunk_header).is_ok() && &fmt_chunk_header[0..4] == b"fmt " {
            let fmt_chunk_size = u32::from_le_bytes([fmt_chunk_header[4], fmt_chunk_header[5], fmt_chunk_header[6], fmt_chunk_header[7]]);
            
            // 如果是标准的16字节PCM格式头，我们可以做出强假设
            if fmt_chunk_size == 16 {
                let mut fmt_chunk_data = [0u8; 16];
                if file.read_exact(&mut fmt_chunk_data).is_ok() {
                    let audio_format = u16::from_le_bytes([fmt_chunk_data[0], fmt_chunk_data[1]]);
                    let num_channels = u16::from_le_bytes([fmt_chunk_data[2], fmt_chunk_data[3]]);
                    let sample_rate = u32::from_le_bytes([fmt_chunk_data[4], fmt_chunk_data[5], fmt_chunk_data[6], fmt_chunk_data[7]]);
                    let bits_per_sample = u16::from_le_bytes([fmt_chunk_data[14], fmt_chunk_data[15]]);

                    // 寻找紧随其后的 "data" 块
                    let mut data_chunk_header = [0u8; 8];
                    if file.read_exact(&mut data_chunk_header).is_ok() && &data_chunk_header[0..4] == b"data" {
                        
                        // --- 条件满足，进入快速路径 ---
                        println!("[AUDIO] 检测到标准WAV结构，启用快速加载路径。");
                        
                        if audio_format == 1 && num_channels == 1 && (bits_per_sample == 16 || bits_per_sample == 32) {
                            let mut data_bytes = Vec::new();
                            file.read_to_end(&mut data_bytes)?;

                            let samples_f32: Vec<f32> = match bits_per_sample {
                                16 => data_bytes.par_chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / i16::MAX as f32).collect(),
                                32 => data_bytes.par_chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / i32::MAX as f32).collect(),
                                _ => unreachable!(),
                            };
                            return Ok((samples_f32, sample_rate));
                        }
                    }
                }
            }
        }
    }

    // --- 兼容回退路径 ---
    // 如果快速路径的任何一个条件不满足，则无缝回退到hound库的常规读取方法
    println!("[AUDIO] 检测到非标准WAV结构或快速路径失败，回退到兼容加载模式。");
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();

    let samples_f32: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => {
            reader.samples::<f32>().collect::<std::result::Result<_,_>>()?
        },
        hound::SampleFormat::Int => {
            match spec.bits_per_sample {
                16 => {
                    let samples_i16: Vec<i16> = reader.samples::<i16>().collect::<std::result::Result<_,_>>()?;
                    samples_i16.into_par_iter().map(|s| s as f32 / i16::MAX as f32).collect()
                },
                32 => {
                    let samples_i32: Vec<i32> = reader.samples::<i32>().collect::<std::result::Result<_,_>>()?;
                    samples_i32.into_par_iter().map(|s| s as f32 / i32::MAX as f32).collect()
                },
                _ => return Err(SstvError::InvalidFormat(format!("不支持的位深度: {}", spec.bits_per_sample))),
            }
        },
    };
    
    Ok((samples_f32, spec.sample_rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wav_writer_creation() {
        // 这个测试创建一个临时文件来验证WAV写入器
        let temp_path = "test_output.wav";
        let writer_result = WavWriter::new(temp_path, 44100);
        assert!(writer_result.is_ok());
        
        // 清理测试文件
        let _ = std::fs::remove_file(temp_path);
    }
}