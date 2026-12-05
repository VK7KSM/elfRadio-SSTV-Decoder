//! 音频格式转换与通用加载模块
//!
//! 使用 symphonia 和 rubato 库，提供将多种音频格式
//! 解码、重采样并转换为统一的16kHz单声道f32样本缓冲区的功能。

use crate::api::AudioQuality;
use crate::error::{Result, SstvError};
use rubato::{Resampler, SincFixedIn, SincInterpolationType, SincInterpolationParameters, WindowFunction};
use std::path::Path;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::audio::Signal;

/// 音频文件的原始格式信息
#[derive(Debug, Clone, Copy)]
pub struct RawAudioSpec {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: Option<u16>,
}

/// 音频转换器，封装了所有与格式转换相关的功能。
pub struct AudioConverter;

impl AudioConverter {
    /// 检测音频文件的原始格式信息。
    ///
    /// # 参数
    /// * `path` - 音频文件路径。
    ///
    /// # 返回
    /// 包含采样率、声道数和位深度的 `RawAudioSpec`。
    pub fn detect_format_raw<P: AsRef<Path>>(path: P) -> Result<RawAudioSpec> {
        let probe = symphonia::default::get_probe();

        let file = std::fs::File::open(path.as_ref())?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());

        let probed = probe
            .format(
                &Hint::new(),
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(|e| SstvError::InvalidFormat(format!("不支持的音频格式: {}", e)))?;

        let track = probed
            .format
            .default_track()
            .ok_or_else(|| SstvError::InvalidFormat("找不到默认音轨".into()))?;

        let spec = track.codec_params.clone();

        Ok(RawAudioSpec {
            sample_rate: spec.sample_rate.unwrap_or(0),
            channels: spec.channels.map(|c| c.count() as u16).unwrap_or(0),
            bits_per_sample: spec.bits_per_sample.map(|b| b as u16),
        })
    }

    /// 将任何支持的音频文件加载、解码并重采样为16kHz单声道f32样本缓冲区。
    ///
    /// # 参数
    /// * `path` - 音频文件路径。
    /// * `target_sr` - 目标采样率（通常为16000Hz）。
    ///
    /// # 返回
    /// 包含f32样本的 `Vec` 和原始音频文件的质量评估。
    pub fn load_and_resample<P: AsRef<Path>>(
        path: P,
        target_sr: u32,
    ) -> Result<(Vec<f32>, AudioQuality)> {
        // 步骤 1: 一次性打开文件并探测格式
        let raw_spec = Self::detect_format_raw(path.as_ref())?;
        let quality = AudioQuality::from_spec(&raw_spec);

        // 步骤 2: 重新打开文件进行解码（避免文件位置问题）
        let source = Box::new(std::fs::File::open(path.as_ref())?);
        let mss = MediaSourceStream::new(source, Default::default());

        let mut hint = Hint::new();
        // 根据文件扩展名设置hint，提高识别准确性
        if let Some(extension) = path.as_ref().extension().and_then(|ext| ext.to_str()) {
            hint.with_extension(extension);
        }
        
        let meta_opts: MetadataOptions = Default::default();
        let fmt_opts: FormatOptions = Default::default();

        let probed = symphonia::default::get_probe()
            .format(&mut hint, mss, &fmt_opts, &meta_opts)
            .map_err(|e| SstvError::InvalidFormat(format!("格式探测失败: {}", e)))?;

        let mut format_reader = probed.format;

        // 步骤 3: 找到默认音轨并创建解码器
        let track = format_reader
            .default_track()
            .ok_or_else(|| SstvError::InvalidFormat("找不到默认音轨".into()))?;

        let mut decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| SstvError::InvalidFormat(format!("解码器创建失败: {}", e)))?;

        let source_sr = track
            .codec_params
            .sample_rate
            .ok_or_else(|| SstvError::InvalidFormat("无法获取源采样率".into()))?;
        
        let source_channels = track
            .codec_params
            .channels
            .ok_or_else(|| SstvError::InvalidFormat("无法获取声道数".into()))?
            .count();
        
        if source_channels == 0 {
            return Err(SstvError::InvalidFormat("音轨没有声道".into()));
        }

        println!("[CONVERTER] 源文件信息: {}Hz, {} 声道", source_sr, source_channels);

        // 步骤 4: 将整个文件解码到内存中的每通道缓冲区
        let mut decoded_channels: Vec<Vec<f32>> = (0..source_channels).map(|_| Vec::new()).collect();
        let mut packet_count = 0;
        let mut total_frames = 0;
        
        loop {
            match format_reader.next_packet() {
                Ok(packet) => {
                    packet_count += 1;
                    let decoded_buffer = decoder.decode(&packet)?;
                    let buffer_channels = decoded_buffer.spec().channels.count();
                    let frames = decoded_buffer.frames();
                    
                    // 移除严格的声道数检查，允许处理不同声道配置的包
                    if buffer_channels == 0 || frames == 0 {
                        continue;
                    }
                    
                    total_frames += frames;

                    // 创建f32类型的等效缓冲区并转换数据
                    let mut audio_buffer = decoded_buffer.make_equivalent::<f32>();
                    decoded_buffer.convert(&mut audio_buffer);

                    // 处理声道数不匹配的情况
                    let effective_channels = buffer_channels.min(source_channels);
                    for i in 0..effective_channels {
                        let channel_data = audio_buffer.chan(i);
                        decoded_channels[i].extend_from_slice(channel_data);
                    }
                    
                    // 如果解码的声道数少于期望的声道数，复制最后一个声道
                    for i in effective_channels..source_channels {
                        if effective_channels > 0 {
                            let channel_data = audio_buffer.chan(effective_channels - 1);
                            decoded_channels[i].extend_from_slice(channel_data);
                        }
                    }
                }
                Err(SymphoniaError::IoError(ref err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(e) => {
                    println!("[CONVERTER] 解码错误: {}, 已处理 {} 个包", e, packet_count);
                    break;
                }
            }
        }

        println!("[CONVERTER] 解码完成: {} 个包, {} 帧", packet_count, total_frames);
        for (i, channel) in decoded_channels.iter().enumerate() {
            println!("[CONVERTER] 声道 {}: {} 样本", i, channel.len());
        }

        // 步骤 5: 如果需要，进行重采样
        let resampled_channels = if source_sr != target_sr {
            println!("[CONVERTER] 开始重采样: {}Hz -> {}Hz", source_sr, target_sr);
            
            // 检查是否有数据可以重采样
            if decoded_channels.is_empty() || decoded_channels[0].is_empty() {
                println!("[CONVERTER] 警告: 没有数据进行重采样");
                decoded_channels
            } else {
                let input_len = decoded_channels[0].len();
                let resample_ratio = target_sr as f64 / source_sr as f64;
                let expected_output_len = (input_len as f64 * resample_ratio).ceil() as usize;
                
                println!("[CONVERTER] 输入长度: {}, 预期输出长度: {}", input_len, expected_output_len);
                
                // 检测是否是MP3文件，如果是则使用高质量重采样参数
                let is_mp3 = path.as_ref().extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.to_lowercase() == "mp3")
                    .unwrap_or(false);
                
                // 为MP3文件使用更高质量的重采样参数
                let (sinc_len, f_cutoff, oversampling, chunk_size) = if is_mp3 {
                    println!("[CONVERTER] 检测到MP3文件，启用高质量重采样模式");
                    (512, 0.98, 512, 2048) // 更高质量参数
                } else {
                    (450, 0.98, 450, 1800) // 标准参数
                };
                
                // 创建高质量重采样器
                let mut resampler = SincFixedIn::<f32>::new(
                    resample_ratio,
                    2.0, // max_resample_ratio_relative
                    SincInterpolationParameters {
                        sinc_len, 
                        f_cutoff,
                        interpolation: SincInterpolationType::Cubic, // 使用三次插值而不是线性
                        oversampling_factor: oversampling, 
                        window: WindowFunction::Blackman, // 使用Blackman窗口减少频谱泄漏
                    },
                    chunk_size,
                    source_channels,
                )?;
                
                // 初始化输出缓冲区
                let mut output_channels: Vec<Vec<f32>> = (0..source_channels).map(|_| Vec::new()).collect();
                
                // 分块处理音频数据
                let mut processed_samples = 0;
                while processed_samples < input_len {
                    let end_pos = (processed_samples + chunk_size).min(input_len);
                    let current_chunk_size = end_pos - processed_samples;
                    
                    // 准备输入数据
                    let input_chunks: Vec<&[f32]> = decoded_channels.iter()
                        .map(|channel| &channel[processed_samples..end_pos])
                        .collect();
                    
                    // 检查是否是最后一个块
                    let is_last_chunk = end_pos >= input_len;
                    
                    // 进行重采样
                    let output_chunks = if current_chunk_size == chunk_size {
                        // 完整块处理
                        resampler.process(&input_chunks, None)?
                    } else if is_last_chunk && current_chunk_size > 0 {
                        // 最后一个不完整的块 - 使用更平滑的填充
                        let mut padded_chunks: Vec<Vec<f32>> = Vec::new();
                        for channel in &input_chunks {
                            let mut padded_channel = vec![0.0f32; chunk_size];
                            padded_channel[..current_chunk_size].copy_from_slice(channel);
                            
                            // 对于MP3，使用最后一个样本值进行平滑填充，而不是零填充
                            if is_mp3 && current_chunk_size > 0 {
                                let last_sample = channel[current_chunk_size - 1];
                                for i in current_chunk_size..chunk_size {
                                    // 使用指数衰减填充，避免突然的零值引起的频谱污染
                                    let decay_factor = 0.99_f32.powi((i - current_chunk_size) as i32);
                                    padded_channel[i] = last_sample * decay_factor;
                                }
                            }
                            
                            padded_chunks.push(padded_channel);
                        }
                        let padded_refs: Vec<&[f32]> = padded_chunks.iter().map(|v| v.as_slice()).collect();
                        resampler.process(&padded_refs, None)?
                    } else {
                        // 跳过太小的块
                        processed_samples = end_pos;
                        continue;
                    };
                    
                    // 将输出添加到缓冲区
                    for (i, output_channel) in output_chunks.iter().enumerate() {
                        if i < output_channels.len() {
                            output_channels[i].extend_from_slice(output_channel);
                        }
                    }
                    
                    processed_samples = end_pos;
                }
                
                for (i, channel) in output_channels.iter().enumerate() {
                    println!("[CONVERTER] 重采样后声道 {}: {} 样本", i, channel.len());
                }
                
                output_channels
            }
        } else {
            decoded_channels
        };

        // 步骤 6: 将最终的（可能重采样的）通道混合为单声道
        let final_mono_samples = if resampled_channels.is_empty() || resampled_channels[0].is_empty() {
            Vec::new()
        } else {
            let num_frames = resampled_channels[0].len();
            let num_chans = resampled_channels.len();
            let mut mono_vec = Vec::with_capacity(num_frames);

            if num_chans == 1 {
                mono_vec.extend_from_slice(&resampled_channels[0]);
                println!("[CONVERTER] 单声道文件，直接使用");
            } else {
                println!("[CONVERTER] 正在将 {} 个声道混合为单声道", num_chans);
                for i in 0..num_frames {
                    let mono_sample = resampled_channels.iter().map(|ch| ch[i]).sum::<f32>() / num_chans as f32;
                    mono_vec.push(mono_sample);
                }
            }
            
            // 对MP3转换后的音频应用轻微的低通滤波，去除高频噪声
            let is_mp3 = path.as_ref().extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.to_lowercase() == "mp3")
                .unwrap_or(false);
                
            if is_mp3 && !mono_vec.is_empty() {
                println!("[CONVERTER] 对MP3音频应用低通滤波以减少高频噪声");
                Self::apply_gentle_lowpass_filter(&mut mono_vec, target_sr as f64);
            }
            
            mono_vec
        };

        println!("[CONVERTER] 最终输出: {} 个单声道样本", final_mono_samples.len());
        Ok((final_mono_samples, quality))
    }
    
    /// 对音频应用温和的低通滤波器，去除MP3解码引入的高频噪声
    fn apply_gentle_lowpass_filter(samples: &mut [f32], sample_rate: f64) {
        if samples.len() < 2 {
            return;
        }
        
        // 设计一个截止频率为3000Hz的一阶低通滤波器
        // 这个频率足够高，不会影响SSTV信号（最高2300Hz），但能去除MP3引入的高频噪声
        let cutoff_freq = 3000.0;
        let rc = 1.0 / (2.0 * std::f64::consts::PI * cutoff_freq);
        let dt = 1.0 / sample_rate;
        let alpha = dt / (rc + dt);
        
        // 应用一阶低通滤波器
        for i in 1..samples.len() {
            samples[i] = (alpha as f32 * samples[i]) + ((1.0 - alpha) as f32 * samples[i - 1]);
        }
    }
} 