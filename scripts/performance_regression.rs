//! 性能回归测试脚本
//! 用于验证性能优化不会导致解码能力退化

use std::process::Command;
use std::time::Instant;
use std::fs;
use std::path::Path;

/// 性能基准数据
struct PerformanceBenchmark {
    file_name: &'static str,
    expected_mode: &'static str,
    max_time_ms: u64,
    max_memory_mb: f64,
}

/// 获取性能基准列表
fn get_performance_benchmarks() -> Vec<PerformanceBenchmark> {
    vec![
        PerformanceBenchmark {
            file_name: "sstv_MartinM1_320x256_16000hz_16bit.wav",
            expected_mode: "MartinM1",
            max_time_ms: 1000,
            max_memory_mb: 20.0,
        },
        PerformanceBenchmark {
            file_name: "sstv_Robot36_320x240_16000hz_16bit.wav",
            expected_mode: "Robot36", 
            max_time_ms: 800,
            max_memory_mb: 15.0,
        },
        PerformanceBenchmark {
            file_name: "sstv_PD120_640x496_16000hz_16bit.wav",
            expected_mode: "Pd120",
            max_time_ms: 2000,
            max_memory_mb: 40.0,
        },
    ]
}

fn main() {
    println!("🚀 性能回归测试开始");
    
    let benchmarks = get_performance_benchmarks();
    let mut all_passed = true;
    
    for benchmark in benchmarks {
        println!("\n🔍 测试: {}", benchmark.file_name);
        
        if !Path::new(benchmark.file_name).exists() {
            println!("   ⚠️  文件不存在，跳过");
            continue;
        }
        
        let start = Instant::now();
        
        // 执行解码测试
        let output = Command::new("cargo")
            .arg("run")
            .arg("--example")
            .arg("multi_format_decode")
            .arg("--")
            .arg(benchmark.file_name)
            .arg("--detailed-report")
            .output();
        
        let elapsed = start.elapsed();
        
        match output {
            Ok(result) => {
                let success = result.status.success();
                let stdout = String::from_utf8_lossy(&result.stdout);
                let stderr = String::from_utf8_lossy(&result.stderr);
                
                // 解析输出以提取性能信息
                let time_ok = elapsed.as_millis() <= benchmark.max_time_ms as u128;
                
                println!("   解码结果: {}", if success { "✅ 成功" } else { "❌ 失败" });
                println!("   执行时间: {}ms (限制: {}ms) {}", 
                         elapsed.as_millis(), benchmark.max_time_ms,
                         if time_ok { "✅" } else { "❌" });
                
                // 检查输出中的模式信息
                let mode_detected = stdout.contains(benchmark.expected_mode);
                println!("   模式检测: {}", if mode_detected { "✅ 正确" } else { "❌ 错误" });
                
                if !success || !time_ok || !mode_detected {
                    all_passed = false;
                    println!("   ❌ 性能回归检测到问题");
                    if !stderr.is_empty() {
                        println!("   错误输出: {}", stderr);
                    }
                }
            },
            Err(e) => {
                println!("   ❌ 执行失败: {:?}", e);
                all_passed = false;
            }
        }
    }
    
    println!("\n🏁 性能回归测试完成");
    if all_passed {
        println!("✅ 所有性能基准测试通过");
        std::process::exit(0);
    } else {
        println!("❌ 检测到性能回归问题");
        std::process::exit(1);
    }
} 