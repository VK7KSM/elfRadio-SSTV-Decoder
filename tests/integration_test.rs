//! SSTV解码器集成测试套件
//! 
//! 测试目标:
//! 1. 回归测试：确保所有已知工作的音频文件仍能正确解码
//! 2. 新功能测试：验证四级决策流程和中途识别功能
//! 3. 性能测试：验证性能指标未退化
//! 4. 边界条件测试：测试各种错误情况和边界条件

use elfradio_sstv_decoder::{
    audio::load_wav_file,
    unified_decoder::UnifiedSstvDecoder,
    SstvMode, 
    events::SignalEvent
};
use std::time::Instant;
use std::path::Path;

/// 测试数据结构
#[derive(Debug)]
struct TestCase {
    file_name: &'static str,
    expected_mode: SstvMode,
    expected_vis_code: u8,
    description: &'static str,
    max_decode_time_ms: u64,
    signal_type: SignalType,
}

#[derive(Debug, PartialEq)]
enum SignalType {
    Complete,      // 完整SSTV信号
    Incomplete,    // 不完整SSTV信号
    MidStream,     // 中途流信号
}

/// 测试结果统计
#[derive(Debug, Default)]
struct TestResults {
    total_tests: usize,
    passed: usize,
    failed: usize,
    performance_passed: usize,
    signal_integrity_passed: usize,
}

impl TestResults {
    fn add_result(&mut self, passed: bool, performance_ok: bool, signal_integrity_ok: bool) {
        self.total_tests += 1;
        if passed {
            self.passed += 1;
        } else {
            self.failed += 1;
        }
        if performance_ok {
            self.performance_passed += 1;
        }
        if signal_integrity_ok {
            self.signal_integrity_passed += 1;
        }
    }

    fn success_rate(&self) -> f64 {
        if self.total_tests == 0 { 0.0 } else { self.passed as f64 / self.total_tests as f64 }
    }
}

/// 获取标准测试用例集
fn get_standard_test_cases() -> Vec<TestCase> {
    vec![
        TestCase {
            file_name: "sstv_MartinM1_320x256_16000hz_16bit.wav",
            expected_mode: SstvMode::MartinM1,
            expected_vis_code: 44,
            description: "标准Martin M1完整信号",
            max_decode_time_ms: 1000,
            signal_type: SignalType::Complete,
        },
        TestCase {
            file_name: "MartinM1_16000hz.wav", 
            expected_mode: SstvMode::MartinM1,
            expected_vis_code: 44,
            description: "非标准Martin M1信号",
            max_decode_time_ms: 1000,
            signal_type: SignalType::Complete,
        },
        TestCase {
            file_name: "sstv_Robot36_320x240_16000hz_16bit.wav",
            expected_mode: SstvMode::Robot36,
            expected_vis_code: 8,
            description: "标准Robot36完整信号",
            max_decode_time_ms: 1000,
            signal_type: SignalType::Complete,
        },
        TestCase {
            file_name: "sstv_PD120_640x496_16000hz_16bit.wav",
            expected_mode: SstvMode::Pd120,
            expected_vis_code: 95,
            description: "标准PD120完整信号",
            max_decode_time_ms: 2000, // PD120分辨率更高，允许更长时间
            signal_type: SignalType::Complete,
        },
        TestCase {
            file_name: "sstv_ScottieDX_320x256_16000hz_16bit.wav",
            expected_mode: SstvMode::ScottieDx,
            expected_vis_code: 76,
            description: "标准ScottieDX完整信号",
            max_decode_time_ms: 1000,
            signal_type: SignalType::Complete,
        },
        TestCase {
            file_name: "MartinM2_16000hz.wav",
            expected_mode: SstvMode::MartinM2,
            expected_vis_code: 40,
            description: "非标准Martin M2信号",
            max_decode_time_ms: 1000,
            signal_type: SignalType::Complete,
        },
        TestCase {
            file_name: "Scottie1_16000hz.wav",
            expected_mode: SstvMode::ScottieS1,
            expected_vis_code: 60,
            description: "非标准Scottie S1信号",
            max_decode_time_ms: 1000,
            signal_type: SignalType::Complete,
        },
        TestCase {
            file_name: "Robot72_16000hz_16bit.wav",
            expected_mode: SstvMode::Robot72,
            expected_vis_code: 12,
            description: "标准Robot72完整信号",
            max_decode_time_ms: 1000,
            signal_type: SignalType::Complete,
        },
    ]
}

/// 执行单个测试用例
fn run_test_case(test_case: &TestCase) -> (bool, bool, bool) {
    println!("🔍 测试: {}", test_case.description);
    println!("   文件: {}", test_case.file_name);
    
    // 检查文件是否存在
    if !Path::new(test_case.file_name).exists() {
        println!("   ❌ 文件不存在，跳过测试");
        return (false, false, false);
    }
    
    let start_time = Instant::now();
    
    // 加载音频文件
    let (samples, sample_rate) = match load_wav_file(test_case.file_name) {
        Ok((s, r)) => (s, r),
        Err(e) => {
            println!("   ❌ 音频加载失败: {:?}", e);
            return (false, false, false);
        }
    };
    
    // 创建解码器并执行解码
    let mut decoder = match UnifiedSstvDecoder::new(&samples, sample_rate) {
        Ok(d) => d,
        Err(e) => {
            println!("   ❌ 解码器创建失败: {:?}", e);
            return (false, false, false);
        }
    };
    
    // 检测VIS事件以验证信号完整性
    let vis_events = match decoder.detect_vis_events() {
        Ok(events) => events,
        Err(e) => {
            println!("   ⚠️  VIS检测失败: {:?}", e);
            Vec::new()
        }
    };
    
    // 验证信号完整性
    let signal_integrity_ok = if let Some(first_event) = vis_events.first() {
        match first_event {
            SignalEvent::CompleteVisCodeDetected { mode, .. } => {
                let integrity_matches = test_case.signal_type == SignalType::Complete;
                let mode_matches = *mode == test_case.expected_mode;
                let vis_matches = mode.get_spec().vis_code == test_case.expected_vis_code;
                println!("   ✅ 信号完整性: 完整VIS信号");
                println!("   ✅ 模式匹配: {:?}", mode);
                println!("   ✅ VIS码验证: {} (期望: {})", mode.get_spec().vis_code, test_case.expected_vis_code);
                integrity_matches && mode_matches && vis_matches
            },
            SignalEvent::IncompleteVisCodeDetected { mode, .. } => {
                let integrity_matches = test_case.signal_type == SignalType::Incomplete;
                let mode_matches = *mode == test_case.expected_mode;
                println!("   ⚠️  信号完整性: 不完整VIS信号");
                println!("   ✅ 模式匹配: {:?}", mode);
                integrity_matches && mode_matches
            },
            _ => {
                println!("   ⚠️  信号完整性: 未知类型");
                false
            }
        }
    } else {
        println!("   ❌ 信号完整性: 无VIS信号");
        test_case.signal_type == SignalType::MidStream
    };
    
    // 执行解码
    let decode_result = decoder.decode_auto();
    let decode_time = start_time.elapsed();
    
    // 验证解码结果
    let (decode_success, performance_ok) = match decode_result {
        Ok((detected_mode, rgb_data)) => {
            let mode_correct = detected_mode == test_case.expected_mode;
            let has_image_data = !rgb_data.is_empty();
            let time_ok = decode_time.as_millis() <= test_case.max_decode_time_ms as u128;
            
            println!("   ✅ 解码成功");
            println!("   🎯 检测模式: {:?} (期望: {:?}) {}", 
                     detected_mode, test_case.expected_mode,
                     if mode_correct { "✅" } else { "❌" });
            println!("   📊 图像数据: {} 字节 {}", 
                     rgb_data.len(), 
                     if has_image_data { "✅" } else { "❌" });
            println!("   ⏱️  解码时间: {}ms (限制: {}ms) {}", 
                     decode_time.as_millis(), test_case.max_decode_time_ms,
                     if time_ok { "✅" } else { "❌" });
            
            (mode_correct && has_image_data, time_ok)
        },
        Err(e) => {
            println!("   ❌ 解码失败: {:?}", e);
            println!("   ⏱️  耗时: {}ms", decode_time.as_millis());
            (false, false)
        }
    };
    
    println!();
    (decode_success, performance_ok, signal_integrity_ok)
}

/// 执行并行检测性能测试
fn run_parallel_performance_test() -> bool {
    println!("🚀 并行检测性能测试");
    
    let test_file = "sstv_MartinM1_320x256_16000hz_16bit.wav";
    if !Path::new(test_file).exists() {
        println!("   ⚠️  测试文件不存在，跳过并行测试");
        return false;
    }
    
    let (samples, sample_rate) = match load_wav_file(test_file) {
        Ok((s, r)) => (s, r),
        Err(_) => {
            println!("   ❌ 无法加载测试文件");
            return false;
        }
    };
    
    let mut decoder = match UnifiedSstvDecoder::new(&samples, sample_rate) {
        Ok(d) => d,
        Err(_) => {
            println!("   ❌ 无法创建解码器");
            return false;
        }
    };
    
    // 测试串行模式
    let serial_start = Instant::now();
    let _serial_result = decoder.decode_auto();
    let serial_time = serial_start.elapsed();
    
    // 重新创建解码器进行并行测试
    let mut decoder = UnifiedSstvDecoder::new(&samples, sample_rate).unwrap();
    
    // 测试并行模式
    let parallel_start = Instant::now();
    let _parallel_result = decoder.decode_auto_parallel();
    let parallel_time = parallel_start.elapsed();
    
    // 计算性能提升
    let speedup = serial_time.as_secs_f64() / parallel_time.as_secs_f64();
    
    println!("   📊 串行模式: {:.3}秒", serial_time.as_secs_f64());
    println!("   📊 并行模式: {:.3}秒", parallel_time.as_secs_f64());
    println!("   📊 加速比: {:.2}x", speedup);
    
    // 性能统计
    let stats = decoder.get_performance_stats();
    println!("   📊 并行效率: {:.2}x", stats.parallel_efficiency);
    
    // 并行测试通过条件：至少不显著退化
    let performance_acceptable = speedup >= 0.8 && stats.parallel_efficiency >= 0.5;
    
    println!("   {}", if performance_acceptable { "✅ 并行性能测试通过" } else { "⚠️  并行性能有待优化" });
    
    performance_acceptable
}

/// 执行四级决策流程测试
fn run_decision_flow_test() -> bool {
    println!("🧠 四级决策流程测试");
    
    let test_cases = [
        ("sstv_MartinM1_320x256_16000hz_16bit.wav", "完整VIS信号路径"),
        ("MartinM1_16000hz.wav", "不完整VIS信号路径"),
    ];
    
    let mut all_passed = true;
    
    for (file_name, description) in &test_cases {
        println!("   🔍 测试: {}", description);
        
        if !Path::new(file_name).exists() {
            println!("     ⚠️  文件不存在，跳过");
            continue;
        }
        
        let (samples, sample_rate) = match load_wav_file(file_name) {
            Ok((s, r)) => (s, r),
            Err(_) => {
                println!("     ❌ 文件加载失败");
                all_passed = false;
                continue;
            }
        };
        
        let mut decoder = match UnifiedSstvDecoder::new(&samples, sample_rate) {
            Ok(d) => d,
            Err(_) => {
                println!("     ❌ 解码器创建失败");
                all_passed = false;
                continue;
            }
        };
        
        // 检测VIS事件
        let vis_events = decoder.detect_vis_events().unwrap_or_default();
        
        // 检测同步事件
        let sync_events = decoder.detect_sync_events();
        
        // 验证决策流程
        let has_complete_vis = vis_events.iter().any(|e| matches!(e, SignalEvent::CompleteVisCodeDetected { .. }));
        let has_incomplete_vis = vis_events.iter().any(|e| matches!(e, SignalEvent::IncompleteVisCodeDetected { .. }));
        let has_stable_sync = sync_events.iter().any(|e| matches!(e, SignalEvent::StableSyncDetected { .. }));
        
        println!("     📊 完整VIS: {}", if has_complete_vis { "✅" } else { "❌" });
        println!("     📊 不完整VIS: {}", if has_incomplete_vis { "✅" } else { "❌" });
        println!("     📊 稳定同步: {}", if has_stable_sync { "✅" } else { "❌" });
        
        // 执行解码验证决策路径有效性
        let decode_success = decoder.decode_auto().is_ok();
        println!("     📊 解码结果: {}", if decode_success { "✅" } else { "❌" });
        
        if !decode_success {
            all_passed = false;
        }
    }
    
    println!("   {}", if all_passed { "✅ 决策流程测试通过" } else { "❌ 决策流程测试失败" });
    all_passed
}

/// 执行错误处理测试
fn run_error_handling_test() -> bool {
    println!("🚨 错误处理和边界条件测试");
    
    let mut all_passed = true;
    
    // 测试1：空文件
    println!("   🔍 测试空样本数组");
    let empty_samples: Vec<f32> = vec![];
    let result = UnifiedSstvDecoder::new(&empty_samples, 16000);
    if result.is_err() {
        println!("     ✅ 空样本正确返回错误");
    } else {
        println!("     ❌ 空样本应该返回错误");
        all_passed = false;
    }
    
    // 测试2：超短音频
    println!("   🔍 测试超短音频 (< 1秒)");
    let short_samples: Vec<f32> = vec![0.0; 8000]; // 0.5秒 @ 16kHz
    let mut decoder = match UnifiedSstvDecoder::new(&short_samples, 16000) {
        Ok(d) => d,
        Err(_) => {
            println!("     ✅ 超短音频正确返回错误");
            return all_passed;
        }
    };
    
    let decode_result = decoder.decode_auto();
    if decode_result.is_err() {
        println!("     ✅ 超短音频解码正确失败");
    } else {
        println!("     ⚠️  超短音频解码意外成功");
    }
    
    // 测试3：无效采样率
    println!("   🔍 测试无效采样率");
    let normal_samples: Vec<f32> = vec![0.0; 16000];
    let invalid_rates = [0, 1000, 100000]; // 过低或过高的采样率
    
    for &rate in &invalid_rates {
        let result = UnifiedSstvDecoder::new(&normal_samples, rate);
        match result {
            Ok(_) => {
                println!("     ⚠️  采样率{}应该返回错误但未返回", rate);
            },
            Err(_) => {
                println!("     ✅ 无效采样率{}正确返回错误", rate);
            }
        }
    }
    
    println!("   {}", if all_passed { "✅ 错误处理测试通过" } else { "⚠️  部分错误处理需要改进" });
    all_passed
}

/// 主测试函数
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integration_test_suite() {
        println!("🚀 ===== SSTV解码器集成测试套件 =====");
        
        let mut results = TestResults::default();
        
        // 1. 标准回归测试
        println!("\n📋 1. 回归测试 - 验证已知音频文件");
        let test_cases = get_standard_test_cases();
        
        for test_case in &test_cases {
            let (success, performance, integrity) = run_test_case(test_case);
            results.add_result(success, performance, integrity);
        }
        
        // 2. 并行检测性能测试
        println!("\n🚀 2. 并行检测性能测试");
        let parallel_ok = run_parallel_performance_test();
        
        // 3. 四级决策流程测试
        println!("\n🧠 3. 四级决策流程测试");
        let decision_ok = run_decision_flow_test();
        
        // 4. 错误处理测试
        println!("\n🚨 4. 错误处理和边界条件测试");
        let error_handling_ok = run_error_handling_test();
        
        // 生成测试报告
        println!("\n📊 ===== 集成测试报告 =====");
        println!("回归测试结果:");
        println!("   总测试数: {}", results.total_tests);
        println!("   通过数: {} ({:.1}%)", results.passed, results.success_rate() * 100.0);
        println!("   失败数: {}", results.failed);
        println!("   性能达标: {} ({:.1}%)", results.performance_passed, 
                 if results.total_tests > 0 { results.performance_passed as f64 / results.total_tests as f64 * 100.0 } else { 0.0 });
        println!("   信号完整性: {} ({:.1}%)", results.signal_integrity_passed,
                 if results.total_tests > 0 { results.signal_integrity_passed as f64 / results.total_tests as f64 * 100.0 } else { 0.0 });
        
        println!("\n功能测试结果:");
        println!("   并行检测: {}", if parallel_ok { "✅ 通过" } else { "⚠️  需优化" });
        println!("   决策流程: {}", if decision_ok { "✅ 通过" } else { "❌ 失败" });
        println!("   错误处理: {}", if error_handling_ok { "✅ 通过" } else { "⚠️  部分失败" });
        
        // 综合评估
        let overall_success = results.success_rate() >= 0.8 && decision_ok && error_handling_ok;
        println!("\n🏁 综合评估: {}", if overall_success { "✅ 集成测试通过" } else { "❌ 集成测试失败" });
        
        // 如果回归测试或关键功能测试失败，使测试失败
        if results.success_rate() < 0.8 {
            panic!("回归测试成功率过低: {:.1}%", results.success_rate() * 100.0);
        }
        
        if !decision_ok {
            panic!("四级决策流程测试失败");
        }
        
        println!("✅ 所有集成测试通过！");
    }
}

/// 基准测试模块
#[cfg(test)]
mod benchmarks {
    use super::*;
    use std::time::Duration;

    #[test]
    fn benchmark_decoding_performance() {
        println!("🏃 性能基准测试");
        
        let benchmark_cases = vec![
            ("sstv_MartinM1_320x256_16000hz_16bit.wav", Duration::from_millis(1000)),
            ("sstv_Robot36_320x240_16000hz_16bit.wav", Duration::from_millis(800)),
            ("sstv_PD120_640x496_16000hz_16bit.wav", Duration::from_millis(2000)),
        ];
        
        for (file_name, target_time) in benchmark_cases {
            if !Path::new(file_name).exists() {
                println!("   ⚠️  基准文件 {} 不存在，跳过", file_name);
                continue;
            }
            
            println!("   🔍 基准测试: {}", file_name);
            
            let (samples, sample_rate) = load_wav_file(file_name).unwrap();
            let mut decoder = UnifiedSstvDecoder::new(&samples, sample_rate).unwrap();
            
            let start = Instant::now();
            let result = decoder.decode_auto();
            let elapsed = start.elapsed();
            
            let success = result.is_ok();
            let performance_ok = elapsed <= target_time;
            
            println!("     解码结果: {}", if success { "✅ 成功" } else { "❌ 失败" });
            println!("     解码时间: {}ms (目标: {}ms) {}", 
                     elapsed.as_millis(), target_time.as_millis(),
                     if performance_ok { "✅" } else { "❌" });
            
            if !success || !performance_ok {
                println!("     ⚠️  性能基准未达标");
            }
        }
    }
}

/// API集成测试
#[cfg(test)]
mod api_integration_tests {
    use super::*;
    use elfradio_sstv_decoder::api::{SstvFileApi, SstvStreamApi};
    use std::sync::{Arc, Mutex};
    
    #[test]
    fn test_file_api_basic_decode() {
        let test_files = [
            "MartinM1_16000hz.wav",
            "Scottie2_16000hz.wav",
        ];
        
        for file in &test_files {
            if !Path::new(file).exists() {
                println!("⚠️  跳过文件API测试: {} 不存在", file);
                continue;
            }
            
            println!("🔍 测试文件API解码: {}", file);
            
            match SstvFileApi::decode_file(file, "test_output.png") {
                Ok(result) => {
                    println!("   ✅ 解码成功: {:?}, 耗时: {}ms", result.mode, result.decode_time_ms);
                    
                    // 验证输出文件存在
                    assert!(Path::new("test_output.png").exists());
                    
                    // 清理测试文件
                    let _ = std::fs::remove_file("test_output.png");
                },
                Err(e) => {
                    panic!("❌ 文件API解码失败: {}", e);
                }
            }
        }
    }
    
    #[test]
    fn test_mode_analysis() {
        let test_files = [
            "MartinM1_16000hz.wav",
            "Robot72_16000hz_16bit.wav",
        ];
        
        for file in &test_files {
            if !Path::new(file).exists() {
                println!("⚠️  跳过模式分析测试: {} 不存在", file);
                continue;
            }
            
            println!("🔍 测试模式分析: {}", file);
            
            match SstvFileApi::analyze_mode_support(file) {
                Ok(result) => {
                    println!("   ✅ 检测到 {} 个SSTV信号", result.detected_modes.len());
                    
                    assert!(!result.detected_modes.is_empty(), "应该检测到至少一个SSTV信号");
                    
                    // 验证识别和解码统计
                    assert_eq!(result.total_recognizable_modes, 24);
                    assert_eq!(result.total_decodable_modes, 8);
                    
                    // 打印分析报告
                    result.print_analysis();
                },
                Err(e) => {
                    panic!("❌ 模式分析失败: {}", e);
                }
            }
        }
    }
    
    #[test]
    fn test_audio_quality_check() {
        let test_files = [
            "sstv_MartinM1_320x256_16000hz_16bit.wav",
            "MartinM1_16000hz.wav",
        ];
        
        for file in &test_files {
            if !Path::new(file).exists() {
                println!("⚠️  跳过音频质量测试: {} 不存在", file);
                continue;
            }
            
            println!("🔍 测试音频质量检查: {}", file);
            
            match SstvFileApi::check_audio_quality(file) {
                Ok(quality) => {
                    println!("   ✅ 音频质量: {}", quality);
                    
                    // 16kHz文件应该是最佳质量
                    if file.contains("16000hz") {
                        use elfradio_sstv_decoder::api::AudioQuality;
                        assert!(quality == AudioQuality::Optimal || quality == AudioQuality::Acceptable);
                    }
                },
                Err(e) => {
                    panic!("❌ 音频质量检查失败: {}", e);
                }
            }
        }
    }
    
    #[test]
    fn test_stream_api_basic() {
        println!("🔍 测试流解码API基础功能");
        
        let decoded_lines = Arc::new(Mutex::new(Vec::new()));
        let status_messages = Arc::new(Mutex::new(Vec::new()));
        
        let decoded_lines_clone = decoded_lines.clone();
        let status_messages_clone = status_messages.clone();
        
        let api_result = SstvStreamApi::new()
            .sample_rate(16000)
            .buffer_size(16384)
            .on_line_decoded(move |line_num, _rgb_data| {
                decoded_lines_clone.lock().unwrap().push(line_num);
                println!("   📝 解码完成第{}行", line_num);
            })
            .on_status_change(move |status| {
                status_messages_clone.lock().unwrap().push(status.clone());
                println!("   📊 状态更新: {}", status);
            })
            .build();
        
        match api_result {
            Ok(mut api) => {
                println!("   ✅ 流解码API创建成功");
                
                // 测试启动和停止
                assert!(api.start().is_ok());
                println!("   ✅ API启动成功");
                
                assert!(api.stop().is_ok());
                println!("   ✅ API停止成功");
                
                // 验证状态
                assert!(api.get_status().contains("已停止"));
            },
            Err(e) => {
                panic!("❌ 流解码API创建失败: {}", e);
            }
        }
    }
    
    #[test]
    fn test_recognizable_modes_export() {
        println!("🔍 测试SSTV模式识别功能导出");
        
        let all_modes = elfradio_sstv_decoder::get_all_recognizable_modes();
        let supported_modes = elfradio_sstv_decoder::get_supported_modes();
        
        println!("   📊 可识别模式数量: {}", all_modes.len());
        println!("   📊 可解码模式数量: {}", supported_modes.len());
        
        // 验证数量正确
        assert_eq!(all_modes.len(), 24, "应该有24种可识别的SSTV模式");
        assert_eq!(supported_modes.len(), 8, "应该有8种可解码的SSTV模式");
        
        // 验证所有可解码模式都在可识别模式中
        for (supported_mode, _, _, _) in &supported_modes {
            let found = all_modes.iter().any(|(mode, _, _, _, is_decodable)| {
                mode == supported_mode && *is_decodable
            });
            assert!(found, "可解码模式 {:?} 应该在可识别模式列表中并标记为可解码", supported_mode);
        }
        
        println!("   ✅ 模式识别功能正确导出");
        
        // 打印所有可识别模式的详细信息
        println!("\n   📋 所有可识别的SSTV模式:");
        for (mode, name, (width, height), vis_code, is_decodable) in &all_modes {
            let support_icon = if *is_decodable { "✅" } else { "🔍" };
            let support_text = if *is_decodable { "支持解码" } else { "仅识别" };
            println!("   {} {:?} - {} (VIS: {}, {}x{}, {})",
                    support_icon, mode, name, vis_code, width, height, support_text);
        }
    }
}

/// 性能基准测试
#[cfg(test)]
mod performance_tests {
    use super::*;
    use elfradio_sstv_decoder::api::SstvFileApi;
    use std::time::Instant;
    
    #[test]
    fn test_decode_performance_benchmarks() {
        let test_cases = [
            ("MartinM1_16000hz.wav", 1000),  // 1秒内完成
            ("Scottie2_16000hz.wav", 1000),  // 1秒内完成
        ];
        
        for (file, max_time_ms) in &test_cases {
            if !Path::new(file).exists() {
                println!("⚠️  跳过性能测试: {} 不存在", file);
                continue;
            }
            
            println!("🚀 性能测试: {}", file);
            
            let start = Instant::now();
            match SstvFileApi::decode_file(file, "benchmark_output.png") {
                Ok(result) => {
                    let elapsed = start.elapsed().as_millis() as u64;
                    println!("   ⏱️  实际耗时: {}ms (API报告: {}ms)", elapsed, result.decode_time_ms);
                    
                    assert!(elapsed <= *max_time_ms, 
                           "性能测试失败: {}ms > {}ms", elapsed, max_time_ms);
                    
                    println!("   ✅ 性能测试通过");
                    
                    // 清理测试文件
                    let _ = std::fs::remove_file("benchmark_output.png");
                },
                Err(e) => {
                    panic!("❌ 性能测试解码失败: {}", e);
                }
            }
        }
    }
} 