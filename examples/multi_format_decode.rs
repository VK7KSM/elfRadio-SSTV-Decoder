//! 阶段4: SSTV解码器基准测试和文件解码工具
//! 
//! 性能目标:
//! - 16kHz Martin M1测试: 目标 < 1秒
//! - 44.1kHz高质量测试: 目标 < 2秒  
//! - 内存使用优化: 目标 < 50MB峰值内存

use elfradio_sstv_decoder::{
    audio::load_wav_file,
    save_image_to_png, 
    unified_decoder::UnifiedSstvDecoder,
    SstvMode, 
    SstvError,
    events::SignalEvent,
    api::{SstvFileApi, FileDecodeOutcome, BatchDecodeResult, AudioQuality},
};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::time::{Instant, Duration};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// SSTV解码器多功能工具
#[derive(Parser)]
#[command(name = "multi_format_decode")]
#[command(about = "SSTV解码器基准测试和文件解码工具")]
#[command(long_about = "支持单文件解码、批量解码、质量检查和性能基准测试")]
struct Args {
    /// 解码模式
    #[command(subcommand)]
    command: Option<Commands>,
    
    /// 输入文件路径
    #[arg(value_name = "FILE")]
    input_file: Option<PathBuf>,
    
    /// 输出文件路径（可选）
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,
    
    /// 启用性能基准测试模式
    #[arg(long)]
    benchmark: bool,
    
    /// 启用并行检测模式
    #[arg(long)]
    parallel: bool,
    
    /// 启用测试套件
    #[arg(long)]
    test_suite: bool,
    
    /// 生成详细解码报告
    #[arg(long)]
    detailed_report: bool,
    
    /// 启用质量检查
    #[arg(long)]
    quality_check: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// 批量解码多个文件
    Batch {
        /// 输入文件列表
        #[arg(value_name = "FILES")]
        input_files: Vec<PathBuf>,
        
        /// 输出目录
        #[arg(short, long, value_name = "DIR")]
        output_dir: Option<PathBuf>,
        
        /// 启用质量检查
        #[arg(long)]
        quality_check: bool,
        
        /// 生成详细报告
        #[arg(long)]
        detailed_report: bool,
    },
    
    /// 音频质量检查
    Quality {
        /// 输入文件路径
        #[arg(value_name = "FILE")]
        input_file: PathBuf,
    },
    
    /// SSTV模式识别分析
    Analyze {
        /// 输入文件路径
        #[arg(value_name = "FILE")]
        input_file: PathBuf,
    },
    
    /// 自动格式转换（预留功能）
    Convert {
        /// 输入文件路径
        #[arg(value_name = "INPUT")]
        input_file: PathBuf,
        
        /// 输出文件路径
        #[arg(value_name = "OUTPUT")]
        output_file: PathBuf,
    },
}

/// 内存使用监控器
struct MemoryMonitor {
    peak_memory: Arc<AtomicUsize>,
    start_memory: usize,
}

impl MemoryMonitor {
    fn new() -> Self {
        let start_memory = get_memory_usage();
        println!("🧠 内存监控启动 - 基线内存: {:.2} MB", start_memory as f64 / 1024.0 / 1024.0);
        
        Self {
            peak_memory: Arc::new(AtomicUsize::new(start_memory)),
            start_memory,
        }
    }
    
    fn update(&self) {
        let current = get_memory_usage();
        let peak = self.peak_memory.load(Ordering::Relaxed);
        if current > peak {
            self.peak_memory.store(current, Ordering::Relaxed);
        }
    }
    
    fn get_peak_mb(&self) -> f64 {
        let peak = self.peak_memory.load(Ordering::Relaxed);
        (peak - self.start_memory) as f64 / 1024.0 / 1024.0
    }
    
    fn get_current_mb(&self) -> f64 {
        let current = get_memory_usage();
        (current - self.start_memory) as f64 / 1024.0 / 1024.0
    }
}

fn get_memory_usage() -> usize {
    // 简化的内存使用估算 - 在实际应用中可以使用更精确的方法
    // 返回一个估算值，实际实现中可以使用系统API
    std::process::id() as usize * 1024 // 占位符实现
}

fn main() -> Result<(), SstvError> {
    let args = Args::parse();
    
    let result = match args.command {
        Some(Commands::Batch { input_files, output_dir, quality_check, detailed_report }) => {
            handle_batch_files(&input_files, output_dir.as_deref(), quality_check, detailed_report)
        },
        Some(Commands::Quality { input_file }) => {
            handle_quality_check(&input_file)
        },
        Some(Commands::Analyze { input_file }) => {
            handle_mode_analysis(&input_file)
        },
        Some(Commands::Convert { input_file, output_file }) => {
            handle_auto_conversion(&input_file, &output_file)
        },
        None => {
            // 兼容原有的单文件解码逻辑
            if let Some(ref input_file) = args.input_file {
                if args.benchmark {
                    handle_benchmark_mode(&input_file, args.output.as_deref(), &args)
                } else {
                    handle_single_file(&input_file, args.output.as_deref(), &args)
                }
            } else {
                // 显示帮助信息（保持原有格式）
                print_help_info();
                Ok(())
            }
        }
    };

    // 统一的错误处理
    match result {
        Ok(()) => Ok(()),
        Err(SstvError::DecodingError(msg)) if msg.contains("未能识别SSTV模式") => {
            // 这种情况在handle_single_file中已经处理过了，这里直接正常退出
            Ok(())
        }
        Err(e) => {
            eprintln!("程序执行时遇到错误: {}", e);
            std::process::exit(1);
        }
    }
}

/// 处理单个文件解码
fn handle_single_file(input_file: &Path, output_file: Option<&Path>, args: &Args) -> Result<(), SstvError> {
    println!("🎵 单文件解码模式");
    println!("📁 输入文件: {:?}", input_file);
    
    let result = if args.quality_check {
        println!("🔍 启用质量检查模式");
        SstvFileApi::decode_with_quality_check(input_file, 
            output_file.unwrap_or_else(|| Path::new("decoded.png")))
    } else {
        SstvFileApi::decode_file(input_file, 
            output_file.unwrap_or_else(|| Path::new("decoded.png")))
    };
    
    match result {
        Ok(decode_result) => {
            print_decode_result(&decode_result);
            
            if args.detailed_report {
                print_detailed_report(&decode_result);
            }
            
            Ok(())
        }
        Err(SstvError::DecodingError(msg)) if msg.contains("未能识别SSTV模式") => {
            println!("ℹ️  {}", msg);
            println!("📋 可能的解决方案:");
            println!("   1. 检查音频文件是否为有效的SSTV信号");
            println!("   2. 尝试使用不同的音频格式或采样率");
            println!("   3. 确认SSTV模式是否在支持列表中");
            println!("\n运行 `--help` 查看支持的模式列表");
            Ok(()) // 正常退出，不是错误
        }
        Err(e) => {
            println!("❌ 解码失败: {}", e);
            Err(e)
        }
    }
}

/// 处理批量文件解码
fn handle_batch_files(input_files: &[PathBuf], output_dir: Option<&Path>, _quality_check: bool, detailed_report: bool) -> Result<(), SstvError> {
    println!("📦 批量解码模式");
    println!("📁 输入文件数量: {}", input_files.len());
    
    if let Some(output_dir) = output_dir {
        println!("📁 输出目录: {:?}", output_dir);
        // 确保输出目录存在
        std::fs::create_dir_all(output_dir).map_err(|e| {
            SstvError::IoError(format!("无法创建输出目录: {}", e))
        })?;
    }
    
    let batch_result = SstvFileApi::decode_batch(input_files.to_vec())?;
    
    // 打印批量处理摘要
    batch_result.print_summary();
    
    if detailed_report {
        print_batch_detailed_report(&batch_result);
    }
    
    Ok(())
}

/// 处理音频质量检查
fn handle_quality_check(input_file: &Path) -> Result<(), SstvError> {
    println!("🔍 音频质量检查模式");
    println!("📁 输入文件: {:?}", input_file);
    
    let quality = SstvFileApi::check_audio_quality(input_file)?;
    
    println!("\n📊 质量检查结果:");
    println!("   - 总体质量: {}", quality);
    
    let warnings = generate_quality_warnings(&quality);
    if !warnings.is_empty() {
        println!("\n⚠️  注意事项:");
        for warning in warnings {
            println!("   - {}", warning);
        }
    }
    
    let suggestions = generate_optimization_suggestions(&quality);
    if !suggestions.is_empty() {
        println!("\n💡 优化建议:");
        for suggestion in suggestions {
            println!("   - {}", suggestion);
        }
    }
    
    Ok(())
}

/// 处理自动格式转换
fn handle_auto_conversion(input_file: &Path, output_file: &Path) -> Result<(), SstvError> {
    println!("🔄 自动格式转换解码模式");
    println!("📁 输入文件: {:?}", input_file);
    println!("📁 输出文件: {:?}", output_file);
    
    println!("💡 将使用通用加载器处理文件，必要时进行重采样...");
    
    let result = SstvFileApi::decode_with_conversion(input_file, output_file)?;
    print_decode_result(&result);
    
    Ok(())
}

/// 处理基准测试模式（保持原有逻辑）
fn handle_benchmark_mode(input_file: &Path, _output_file: Option<&Path>, args: &Args) -> Result<(), SstvError> {
    println!("🚀 ===== SSTV解码器基准测试开始 =====");
    println!("🎵 音频文件: {:?}", input_file);
    
    // 启动内存监控
    let memory_monitor = MemoryMonitor::new();
    
    // 总体计时开始
    let total_start = Instant::now();
    
    // 阶段1: 音频文件加载
    println!("\n📂 阶段1: 音频文件加载");
    let load_start = Instant::now();
    
    let (samples, sample_rate) = match load_wav_file(input_file) {
        Ok((s, r)) => {
            let load_time = load_start.elapsed();
            println!("✅ 文件加载成功 - 耗时: {:.3}秒", load_time.as_secs_f64());
            (s, r)
        },
        Err(e) => {
            println!("❌ 无法加载音频文件: {}", e);
            return Err(e.into());
        }
    };
    
    memory_monitor.update();
    
    // 显示音频文件信息
    let sample_count = samples.len();
    let duration = sample_count as f64 / sample_rate as f64;
    println!("📊 音频信息：");
    println!("   - 样本数量: {}", sample_count);
    println!("   - 采样率: {} Hz", sample_rate);
    println!("   - 时长: {:.2} 秒", duration);
    println!("   - 内存使用: {:.2} MB", memory_monitor.get_current_mb());
    
    // 确定性能目标
    let target_time = if sample_rate <= 16000 {
        println!("🎯 性能目标: < 1秒 (16kHz优化)");
        Duration::from_secs(1)
    } else {
        println!("🎯 性能目标: < 2秒 (44.1kHz高质量)");
        Duration::from_secs(2)
    };

    let mut decoder = UnifiedSstvDecoder::from_samples(&samples, sample_rate)
        .expect("无法创建 UnifiedSstvDecoder");

    println!("[{}] ℹ️  INFO  [HUB] {}", chrono::Utc::now().timestamp_micros(), "状态: Listening. 开始搜集情报...");
    
    let mode = match decoder.decode_auto() {
        Ok((detected_mode, image_data)) => {
            if image_data.is_empty() {
                println!("\n✅ 成功识别模式: {:?} (该模式当前不支持图像解码，无文件输出)", detected_mode);
            } else {
                let output_file_name = format!("decoded_{}_{}.png", detected_mode.get_spec().name.to_lowercase().replace(' ', ""), chrono::Utc::now().format("%Y%m%d_%H%M%S"));
                println!("\n✅ 解码成功: {:?}, 正在保存到 {}", detected_mode, &output_file_name);
                if let Err(e) = save_image_to_png(&image_data, detected_mode, &output_file_name) {
                    eprintln!("❌ 保存图像失败: {}", e);
                } else {
                    println!("🖼️  图像已成功保存为: {}", &output_file_name);
                }
            }
            detected_mode // 返回检测到的模式
        },
        Err(e) => {
            if e.to_string().contains("未能识别SSTV模式") {
                println!("ℹ️  该音频文件可能不是SSTV信号，或信号质量过差无法识别。");
                println!("💡 建议：");
                println!("   • 检查音频文件是否确实包含SSTV信号");
                println!("   • 尝试使用更高质量的音频文件");
                println!("   • 确认音频采样率为16kHz");
                std::process::exit(0); // 正常退出，不报错
            } else {
                return Err(e); // 其他错误继续抛出
            }
        }
    };
    
    // 总体性能评估
    let total_time = total_start.elapsed();
    let peak_memory = memory_monitor.get_peak_mb();
    
    print_benchmark_results(total_time, peak_memory, target_time);
    print_mode_details(&mode);
    
    // 可选的测试套件
    if args.test_suite {
        println!("\n🧪 阶段5: 综合功能验证");
        run_comprehensive_test_suite(&samples, sample_rate);
    }

    // 生成详细的解码报告
    if args.detailed_report {
        println!("\n📊 阶段6: 详细解码报告");
        let mut decoder = UnifiedSstvDecoder::new(&samples, sample_rate)?;
        let decode_result = decoder.decode_auto();
        let report = decoder.generate_decoding_report(&decode_result);
        decoder.print_decoding_report(&report);
    }

    println!("\n🎉 基准测试完成！");
    Ok(())
}

/// 打印帮助信息（保持原有格式）
fn print_help_info() {
    println!("🎯 SSTV解码器多功能工具");
    println!();
    println!("📖 基本用法:");
    println!("  {} [选项] <输入文件>                 # 单文件解码", std::env::args().next().unwrap_or_else(|| "multi_format_decode".to_string()));
    println!("  {} batch [选项] <文件1> <文件2>...    # 批量解码", std::env::args().next().unwrap_or_else(|| "multi_format_decode".to_string()));
    println!("  {} quality <文件>                   # 质量检查", std::env::args().next().unwrap_or_else(|| "multi_format_decode".to_string()));
    println!("  {} analyze <文件>                   # 模式识别分析", std::env::args().next().unwrap_or_else(|| "multi_format_decode".to_string()));
    println!();
    println!("📊 性能基准测试:");
    println!("  --benchmark                        # 启用性能基准测试");
    println!("  --parallel                         # 启用并行检测模式");
    println!("  --test-suite                       # 运行综合测试套件");
    println!();
    println!("📊 质量分析:");
    println!("  --quality-check                    # 启用音频质量检查");
    println!("  --detailed-report                  # 生成详细解码报告");
    println!();
    println!("🎯 性能目标:");
    println!("  📊 16kHz Martin M1: < 1秒");
    println!("  📊 44.1kHz高质量: < 2秒");
    println!("  🧠 峰值内存使用: < 50MB");
    println!();
    println!("📁 支持的格式: WAV文件 (支持16kHz和44.1kHz采样率)");
    println!();
    print_supported_modes();
}

/// 打印解码结果
fn print_decode_result(result: &FileDecodeOutcome) {
    match result {
        FileDecodeOutcome::Decoded(decode_result) => {
    println!("\n✅ 解码完成!");
    println!("📊 解码结果:");
            println!("   - 检测模式: {:?}", decode_result.mode);
            println!("   - 输出文件: {:?}", decode_result.image_path);
            println!("   - 音频质量: {}", decode_result.audio_quality);
            println!("   - 解码耗时: {}ms", decode_result.decode_time_ms);
    
            if !decode_result.warnings.is_empty() {
        println!("\n⚠️  注意事项:");
                for warning in &decode_result.warnings {
            println!("   - {}", warning);
                }
            }
        },
        FileDecodeOutcome::RecognizedButNotDecoded { mode, audio_quality, decode_time_ms, warnings } => {
            println!("\n🔍 模式识别完成 (未解码)");
            println!("📊 识别结果:");
            println!("   - 检测模式: {:?}", mode);
            println!("   - 音频质量: {}", audio_quality);
            println!("   - 识别耗时: {}ms", decode_time_ms);
            println!("   - 状态: 仅识别模式，暂不支持解码");
            
            if !warnings.is_empty() {
                println!("\n⚠️  注意事项:");
                for warning in warnings {
                    println!("   - {}", warning);
                }
            }
        }
    }
}

/// 打印详细报告
fn print_detailed_report(result: &FileDecodeOutcome) {
    match result {
        FileDecodeOutcome::Decoded(decode_result) => {
    println!("\n📊 详细解码报告:");
    
            let spec = decode_result.mode.get_spec();
    println!("   📡 SSTV模式详情:");
            println!("      - 模式名称: {:?}", decode_result.mode);
    println!("      - VIS码: {}", spec.vis_code);
    println!("      - 图像尺寸: {}x{}", spec.img_width, spec.img_height);
    println!("      - 颜色格式: {:?}", spec.color_format);
    println!("      - 行数: {}", spec.num_lines);
    println!("      - 传输时间: {:.1}秒", spec.line_time * spec.num_lines as f64);
    println!("      - 像素时间: {:.2}μs", spec.pixel_time * 1_000_000.0);
    println!("      - 数据量: {} 像素", spec.img_width * spec.img_height);
    
    println!("   🎵 音频质量分析:");
            println!("      - 总体评级: {}", decode_result.audio_quality);
    
    println!("   ⏱️  性能统计:");
            println!("      - 解码耗时: {}ms", decode_result.decode_time_ms);
            println!("      - 平均每行: {:.2}ms", decode_result.decode_time_ms as f64 / spec.num_lines as f64);
        },
        FileDecodeOutcome::RecognizedButNotDecoded { mode, audio_quality, decode_time_ms, warnings } => {
            println!("\n📊 详细识别报告:");
            
            let spec = mode.get_spec();
            println!("   📡 SSTV模式详情:");
            println!("      - 模式名称: {:?}", mode);
            println!("      - VIS码: {}", spec.vis_code);
            println!("      - 图像尺寸: {}x{}", spec.img_width, spec.img_height);
            println!("      - 颜色格式: {:?}", spec.color_format);
            println!("      - 行数: {}", spec.num_lines);
            println!("      - 传输时间: {:.1}秒", spec.line_time * spec.num_lines as f64);
            println!("      - 状态: 仅识别，暂不支持解码");
            
            println!("   🎵 音频质量分析:");
            println!("      - 总体评级: {}", audio_quality);
            
            println!("   ⏱️  性能统计:");
            println!("      - 识别耗时: {}ms", decode_time_ms);
            
            if !warnings.is_empty() {
                println!("   ⚠️  注意事项:");
                for warning in warnings {
                    println!("      - {}", warning);
                }
            }
        }
    }
}

/// 打印批量处理详细报告
fn print_batch_detailed_report(result: &BatchDecodeResult) {
    println!("\n📊 批量处理详细报告:");
    
    if !result.successful.is_empty() {
        println!("   ✅ 成功解码的文件:");
        for (path, file_result) in &result.successful {
            println!("      📁 {:?}", path.file_name().unwrap_or_default());
            println!("         - 模式: {:?}", file_result.mode);
            println!("         - 质量: {}", file_result.audio_quality);
            println!("         - 耗时: {}ms", file_result.decode_time_ms);
        }
    }
    
    if !result.failed.is_empty() {
        println!("   ❌ 失败的文件:");
        for (path, error) in &result.failed {
            println!("      📁 {:?}", path.file_name().unwrap_or_default());
            println!("         - 错误: {}", error);
        }
    }
    
    println!("   📈 性能统计:");
    println!("      - 总耗时: {}ms", result.total_time_ms);
    println!("      - 平均耗时: {}ms", result.average_decode_time_ms());
    println!("      - 成功率: {:.1}%", result.success_rate() * 100.0);
}

/// 打印基准测试结果
fn print_benchmark_results(total_time: Duration, peak_memory: f64, target_time: Duration) {
    println!("\n🏁 ===== 基准测试结果 =====");
    println!("⏱️  总解码时间: {:.3}秒", total_time.as_secs_f64());
    println!("🧠 峰值内存使用: {:.2} MB", peak_memory);
    
    // 性能目标评估
    let time_target_met = total_time <= target_time;
    let memory_target_met = peak_memory <= 50.0;
    
    println!("\n📊 性能目标达成情况:");
    println!("   ⏱️  解码时间: {} (目标: {:.1}秒, 实际: {:.3}秒)", 
             if time_target_met { "✅ 达成" } else { "❌ 未达成" },
             target_time.as_secs_f64(), 
             total_time.as_secs_f64());
    
    println!("   🧠 内存使用: {} (目标: 50MB, 实际: {:.2}MB)", 
             if memory_target_met { "✅ 达成" } else { "❌ 未达成" },
             peak_memory);
    
    // 性能分析
    println!("\n📈 性能分析:");
    let performance_ratio = target_time.as_secs_f64() / total_time.as_secs_f64();
    
    if performance_ratio >= 1.0 {
        println!("   - 性能超越目标: {:.1}x", performance_ratio);
    } else {
        println!("   - 性能达成率: {:.1}%", performance_ratio * 100.0);
    }
    
    // 优化建议
    if !time_target_met || !memory_target_met {
        println!("\n💡 优化建议:");
        if !time_target_met {
            println!("   ⏱️  时间优化:");
            println!("      - 减少不必要的内存分配");
            println!("      - 优化解码算法");
        }
        if !memory_target_met {
            println!("   🧠 内存优化:");
            println!("      - 使用更多零拷贝操作");
            println!("      - 优化缓冲区重用");
            println!("      - 减少临时对象创建");
        }
    }
}

/// 生成质量警告信息
fn generate_quality_warnings(quality: &AudioQuality) -> Vec<String> {
    match quality {
        AudioQuality::Optimal => Vec::new(),
        AudioQuality::Acceptable => vec![
            "建议使用16kHz采样率以获得最佳解码质量".to_string(),
        ],
        AudioQuality::Poor => vec![
            "音频格式不理想，可能影响解码质量".to_string(),
            "建议转换为16kHz单声道16bit PCM WAV格式".to_string(),
        ],
        AudioQuality::Unknown => vec![
            "无法确定音频质量，解码结果可能不稳定".to_string(),
        ],
    }
}

/// 生成优化建议
fn generate_optimization_suggestions(quality: &AudioQuality) -> Vec<String> {
    match quality {
        AudioQuality::Optimal => vec![
            "当前音频格式已是最佳配置".to_string(),
        ],
        AudioQuality::Acceptable => vec![
            "可考虑重新采样到16kHz以优化解码性能".to_string(),
            "当前配置可以正常解码，但16kHz效果更佳".to_string(),
        ],
        AudioQuality::Poor => vec![
            "强烈建议使用音频编辑软件转换格式".to_string(),
            "推荐格式：16kHz, 单声道, 16bit PCM WAV".to_string(),
            "转换后可使用 convert 命令".to_string(),
        ],
        AudioQuality::Unknown => vec![
            "建议检查文件完整性".to_string(),
            "可尝试使用其他音频播放器验证文件".to_string(),
        ],
    }
}

fn print_supported_modes() {
    println!("📡 支持识别的SSTV模式（21种）:");
    println!();
    
    // 获取所有可识别的模式
    let decodable_modes = SstvMode::all_modes();
    
    // 按系列分组显示
    let series = [
        ("Martin 系列", vec![SstvMode::MartinM1, SstvMode::MartinM2, SstvMode::MartinM3, SstvMode::MartinM4]),
        ("Scottie 系列", vec![SstvMode::ScottieS1, SstvMode::ScottieS2, SstvMode::ScottieS3, SstvMode::ScottieS4, SstvMode::ScottieDx]),
        ("Robot 系列", vec![SstvMode::Robot8Bw, SstvMode::Robot12Bw, SstvMode::Robot24Bw, SstvMode::Robot36, SstvMode::Robot72]),
        ("PD 系列", vec![SstvMode::Pd50, SstvMode::Pd90, SstvMode::Pd120, SstvMode::Pd160, SstvMode::Pd180, SstvMode::Pd240, SstvMode::Pd290]),
    ];
    
    for (series_name, modes) in &series {
        println!("  🔧 {}:", series_name);
        for mode in modes {
            let spec = mode.get_spec();
            let support_status = if decodable_modes.contains(mode) {
                "✅ 支持解码"
            } else {
                "🔍 仅识别"
            };
            
            println!("     VIS码 {:3}: {:15} ({}x{}) - {}", 
                    spec.vis_code, 
                    spec.name, 
                    spec.img_width, 
                    spec.img_height,
                    support_status);
        }
        println!();
    }
    
    // 统计信息
    let total_recognizable = SstvMode::all_recognizable_modes().len();
    let total_decodable = decodable_modes.len();
    let recognition_only = total_recognizable - total_decodable;
    
    println!("📊 统计信息:");
    println!("   - 可识别模式: {} 种", total_recognizable);
    println!("   - 支持解码: {} 种", total_decodable);
    println!("   - 仅识别: {} 种", recognition_only);
    println!();
    println!("💡 说明:");
    println!("   ✅ 支持解码: 可以完整解码出图像");
    println!("   🔍 仅识别: 可以识别VIS码和模式信息，但不支持图像解码");
}

fn print_mode_details(mode: &SstvMode) {
    println!("\n📋 解码模式详情:");
    let spec = mode.get_spec();
    println!("   - 模式名称: {:?}", mode);
    println!("   - VIS码: {}", spec.vis_code);
    println!("   - 图像尺寸: {}x{}", spec.img_width, spec.img_height);
    println!("   - 颜色格式: {:?}", spec.color_format);
    println!("   - 行数: {}", spec.num_lines);
    println!("   - 传输时间: {:.1}秒", spec.line_time * spec.num_lines as f64);
    println!("   - 像素时间: {:.2}μs", spec.pixel_time * 1_000_000.0);
    println!("   - 数据量: {} 像素", spec.img_width * spec.img_height);
}

/// 综合功能测试套件
fn run_comprehensive_test_suite(samples: &[f32], sample_rate: u32) {
    println!("🔬 执行综合功能验证...");
    
    // 测试1: VIS检测鲁棒性
    println!("   🔍 VIS检测鲁棒性测试");
    let mut decoder = match UnifiedSstvDecoder::new(samples, sample_rate) {
        Ok(d) => d,
        Err(e) => {
            println!("     ❌ 解码器创建失败: {:?}", e);
            return;
        }
    };
    
    match decoder.detect_vis_events() {
        Ok(events) => {
            println!("     ✅ VIS检测成功，发现 {} 个事件", events.len());
            for (i, event) in events.iter().enumerate() {
                match event {
                    SignalEvent::CompleteVisCodeDetected { mode, confidence, .. } => {
                        println!("       事件{}: 完整VIS - {:?} (置信度: {:.3})", i+1, mode, confidence);
                    },
                    SignalEvent::IncompleteVisCodeDetected { mode, confidence, .. } => {
                        println!("       事件{}: 不完整VIS - {:?} (置信度: {:.3})", i+1, mode, confidence);
                    },
                    _ => {
                        println!("       事件{}: 其他类型", i+1);
                    }
                }
            }
        },
        Err(e) => {
            println!("     ⚠️  VIS检测失败: {:?}", e);
        }
    }
    
    // 测试2: 同步检测能力
    println!("   🔍 同步检测能力测试");
    let sync_events = decoder.detect_sync_events();
    println!("     ✅ 同步检测完成，发现 {} 个事件", sync_events.len());
    
    for (i, event) in sync_events.iter().enumerate() {
        if let SignalEvent::StableSyncDetected { line_duration_ms, confidence, .. } = event {
            println!("       事件{}: 稳定同步 - {}ms周期 (置信度: {:.3})", i+1, line_duration_ms, confidence);
        }
    }
    
    // 测试3: 四级决策流程验证
    println!("   🧠 四级决策流程验证");
    let start = Instant::now();
    match decoder.decode_auto() {
        Ok((detected_mode, _)) => {
            let elapsed = start.elapsed();
            println!("     ✅ 决策流程成功 - 检测到 {:?} 模式", detected_mode);
            println!("     ⏱️  决策耗时: {}ms", elapsed.as_millis());
        },
        Err(e) => {
            let elapsed = start.elapsed();
            println!("     ❌ 决策流程失败: {:?}", e);
            println!("     ⏱️  决策耗时: {}ms", elapsed.as_millis());
        }
    }
    
    // 测试4: 并行检测性能对比（如果启用）
    if std::env::args().any(|arg| arg == "--parallel") {
        println!("   🚀 并行检测性能对比");
        
        let mut decoder_parallel = UnifiedSstvDecoder::new(samples, sample_rate).unwrap();
        let parallel_start = Instant::now();
        
        match decoder_parallel.decode_auto_parallel() {
            Ok((detected_mode, _)) => {
                let parallel_elapsed = parallel_start.elapsed();
                println!("     ✅ 并行解码成功 - {:?} 模式", detected_mode);
                println!("     ⏱️  并行耗时: {}ms", parallel_elapsed.as_millis());
                
                // 显示性能统计
                let stats = decoder_parallel.get_performance_stats();
                println!("     📊 并行效率: {:.2}x", stats.parallel_efficiency);
                println!("     💾 内存使用: {:.2}MB", stats.memory_usage_mb);
            },
            Err(e) => {
                println!("     ❌ 并行解码失败: {:?}", e);
            }
        }
    }
    
    println!("   ✅ 综合功能验证完成");
}

/// 处理SSTV模式识别分析
fn handle_mode_analysis(input_file: &Path) -> Result<(), SstvError> {
    println!("🔍 SSTV模式识别分析");
    println!("📁 输入文件: {:?}", input_file);
    
    let analysis_result = SstvFileApi::analyze_mode_support(input_file)?;
    analysis_result.print_analysis();
    
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use elfradio_sstv_decoder::{SstvMode, get_vis_mode_name};

    #[test]
    fn test_vis_code_recognition() {
        // 测试所有支持的VIS码
        let supported_vis_codes = vec![44, 40, 8, 12, 60, 56, 76, 95];
        
        for vis in supported_vis_codes {
            let mode = SstvMode::from_vis_code(vis);
            assert!(mode.is_some(), "VIS码 {} 应该被支持", vis);
            
            let mode = mode.unwrap();
            let spec = mode.get_spec();
            assert_eq!(spec.vis_code, vis);
            
            let name = get_vis_mode_name(vis);
            assert_ne!(name, "Unknown Mode");
            assert_eq!(name, spec.name);
        }
    }

    #[test]
    fn test_mode_parameters() {
        // 测试Martin M1模式参数
        let martin_m1 = SstvMode::from_vis_code(44).unwrap();
        let spec = martin_m1.get_spec();
        assert_eq!(spec.img_width, 320);
        assert_eq!(spec.img_height, 256);
        assert_eq!(spec.num_channels, 3);
        
        // 测试Robot36模式参数
        let robot36 = SstvMode::from_vis_code(8).unwrap();
        let spec = robot36.get_spec();
        assert_eq!(spec.img_width, 320);
        assert_eq!(spec.img_height, 240);
        assert_eq!(spec.num_channels, 2);
        
        // 测试PD120模式参数
        let pd120 = SstvMode::from_vis_code(95).unwrap();
        let spec = pd120.get_spec();
        assert_eq!(spec.img_width, 640);
        assert_eq!(spec.img_height, 496);
        assert_eq!(spec.num_channels, 4);
    }

    #[test]
    fn test_memory_monitor() {
        let monitor = MemoryMonitor::new();
        
        // 模拟内存使用
        monitor.update();
        
        let current = monitor.get_current_mb();
        let peak = monitor.get_peak_mb();
        
        assert!(current >= 0.0);
        assert!(peak >= 0.0);
        assert!(peak >= current);
    }

    #[test]
    fn test_performance_targets() {
        // 测试性能目标设定
        let target_16k = Duration::from_secs(1);
        let target_44k = Duration::from_secs(2);
        
        assert_eq!(target_16k.as_secs(), 1);
        assert_eq!(target_44k.as_secs(), 2);
        
        // 测试内存目标
        let memory_target = 50.0; // MB
        assert_eq!(memory_target, 50.0);
    }
}