//! 分级日志系统
//! 
//! 提供结构化的日志输出，支持不同级别的日志记录和过滤。

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

/// 日志级别
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub enum LogLevel {
    Error = 0,   // 致命错误，解码完全失败
    Warn = 1,    // 降级处理，影响质量但可继续
    Info = 2,    // 正常流程信息
    Debug = 3,   // 详细调试信息
    Trace = 4,   // 最详细的跟踪信息
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let level_str = match self {
            LogLevel::Error => "ERROR",
            LogLevel::Warn => "WARN ",
            LogLevel::Info => "INFO ",
            LogLevel::Debug => "DEBUG",
            LogLevel::Trace => "TRACE",
        };
        write!(f, "{}", level_str)
    }
}

/// 日志记录器
pub struct Logger {
    level: LogLevel,
    timestamp_enabled: bool,
    component_filter: Option<String>,
}

impl Logger {
    /// 创建新的日志记录器
    pub fn new(level: LogLevel) -> Self {
        Self {
            level,
            timestamp_enabled: true,
            component_filter: None,
        }
    }
    
    /// 设置日志级别
    pub fn set_level(&mut self, level: LogLevel) {
        self.level = level;
    }
    
    /// 启用/禁用时间戳
    pub fn set_timestamp(&mut self, enabled: bool) {
        self.timestamp_enabled = enabled;
    }
    
    /// 设置组件过滤器
    pub fn set_component_filter(&mut self, component: Option<String>) {
        self.component_filter = component;
    }
    
    /// 记录日志
    pub fn log(&self, level: LogLevel, component: &str, message: &str) {
        if level > self.level {
            return;
        }
        
        // 组件过滤
        if let Some(ref filter) = self.component_filter {
            if component != filter {
                return;
            }
        }
        
        let timestamp = if self.timestamp_enabled {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis();
            format!("[{:013}] ", now)
        } else {
            String::new()
        };
        
        let emoji = match level {
            LogLevel::Error => "❌",
            LogLevel::Warn => "⚠️ ",
            LogLevel::Info => "ℹ️ ",
            LogLevel::Debug => "🔍",
            LogLevel::Trace => "🔬",
        };
        
        println!("{}{} {} [{}] {}", timestamp, emoji, level, component, message);
    }
    
    /// 错误日志
    pub fn error(&self, component: &str, message: &str) {
        self.log(LogLevel::Error, component, message);
    }
    
    /// 警告日志
    pub fn warn(&self, component: &str, message: &str) {
        self.log(LogLevel::Warn, component, message);
    }
    
    /// 信息日志
    pub fn info(&self, component: &str, message: &str) {
        self.log(LogLevel::Info, component, message);
    }
    
    /// 调试日志
    pub fn debug(&self, component: &str, message: &str) {
        self.log(LogLevel::Debug, component, message);
    }
    
    /// 跟踪日志
    pub fn trace(&self, component: &str, message: &str) {
        self.log(LogLevel::Trace, component, message);
    }
}

/// 全局日志记录器实例
static mut GLOBAL_LOGGER: Option<Logger> = None;
static mut LOGGER_INITIALIZED: bool = false;

/// 初始化全局日志记录器
pub fn init_logger(level: LogLevel) {
    unsafe {
        if !LOGGER_INITIALIZED {
            GLOBAL_LOGGER = Some(Logger::new(level));
            LOGGER_INITIALIZED = true;
        }
    }
}

/// 获取全局日志记录器
#[allow(static_mut_refs)]
pub fn get_global_logger() -> &'static Logger {
    unsafe {
        if !LOGGER_INITIALIZED {
            init_logger(LogLevel::Info); // 默认级别
        }
        GLOBAL_LOGGER.as_ref().unwrap()
    }
}

/// 便捷宏定义
#[macro_export]
macro_rules! log_error {
    ($component:expr, $($arg:tt)*) => {
        $crate::logger::get_global_logger().error($component, &format!($($arg)*));
    };
}

#[macro_export]
macro_rules! log_warn {
    ($component:expr, $($arg:tt)*) => {
        $crate::logger::get_global_logger().warn($component, &format!($($arg)*));
    };
}

#[macro_export]
macro_rules! log_info {
    ($component:expr, $($arg:tt)*) => {
        $crate::logger::get_global_logger().info($component, &format!($($arg)*));
    };
}

#[macro_export]
macro_rules! log_debug {
    ($component:expr, $($arg:tt)*) => {
        $crate::logger::get_global_logger().debug($component, &format!($($arg)*));
    };
}

#[macro_export]
macro_rules! log_trace {
    ($component:expr, $($arg:tt)*) => {
        $crate::logger::get_global_logger().trace($component, &format!($($arg)*));
    };
} 