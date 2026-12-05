//! SSTV解码器网页版 - WebAssembly绑定
//!
//! 本模块提供基于WebAssembly的SSTV实时解码功能，
//! 支持在浏览器中进行实时音频采集和SSTV图像解码。

use wasm_bindgen::prelude::*;
use web_sys::{console, CanvasRenderingContext2d, HtmlCanvasElement};
use elfradio_sstv_decoder::api::{SstvStreamApi, StreamConfig, SstvFileApi};
use serde::Serialize;
use serde_json;
use std::sync::{Arc, Mutex};

// 1. 定义可以被序列化到JavaScript的事件
#[derive(Serialize)]
pub struct LineDecodedEvent {
    line_num: u32,
    rgb_data: Vec<u8>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SstvEvent {
    LineDecoded(LineDecodedEvent),
    StatusUpdate { status: String },
}

/// JavaScript友好的事件结构
#[derive(Serialize)]
struct JsEvent {
    #[serde(rename = "type")]
    event_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    line_num: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rgb_data: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
}

// 当wasm_bindgen的`console_error_panic_hook`特性启用时，我们可以调用这个函数
// 来获取更好的调试体验。
#[cfg(feature = "console_error_panic_hook")]
#[wasm_bindgen(start)]
pub fn main() {
    console_error_panic_hook::set_once();
}

// 日志宏，用于在浏览器控制台输出调试信息
macro_rules! log {
    ($($t:tt)*) => (console::log_1(&format!($($t)*).into()))
}

macro_rules! error {
    ($($t:tt)*) => (console::error_1(&format!($($t)*).into()))
}

/// SSTV网页解码器
///
/// 这个结构体封装了流式SSTV解码器，并提供WebAssembly兼容的接口。
/// 支持实时音频处理和逐行图像显示功能。
#[wasm_bindgen]
pub struct SstvWebDecoder {
    /// 内部流式解码器API
    stream_api: Option<SstvStreamApi>,
    /// Canvas 2D渲染上下文
    canvas_context: Option<CanvasRenderingContext2d>,
    /// 图像缓冲区
    image_buffer: Vec<u8>,
    /// 当前图像尺寸
    image_width: u32,
    image_height: u32,
    /// 解码状态
    is_decoding: bool,
    /// 当前解码的行数
    current_line: u32,
    /// 性能统计
    lines_decoded: u32,
    start_time: Option<f64>,
    /// 2. 添加线程安全的事件队列
    events: Arc<Mutex<Vec<SstvEvent>>>,
}

#[wasm_bindgen]
impl SstvWebDecoder {
    /// 创建新的SSTV网页解码器实例
    ///
    /// # 返回
    /// * `Ok(SstvWebDecoder)` - 成功创建的解码器实例
    /// * `Err(JsValue)` - 创建失败的错误信息
    #[wasm_bindgen(constructor)]
    pub fn new() -> Result<SstvWebDecoder, JsValue> {
        log!("[SSTV-WEB] 正在初始化SSTV网页解码器...");
        
        Ok(SstvWebDecoder {
            stream_api: None,
            canvas_context: None,
            image_buffer: Vec::new(),
            image_width: 320,
            image_height: 256,
            is_decoding: false,
            current_line: 0,
            lines_decoded: 0,
            start_time: None,
            // 3. 初始化事件队列
            events: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// 初始化Canvas画布，用于显示解码的图像
    ///
    /// # 参数
    /// * `canvas_id` - Canvas元素的ID
    ///
    /// # 返回
    /// * `Ok(())` - 初始化成功
    /// * `Err(JsValue)` - 初始化失败的错误信息
    #[wasm_bindgen]
    pub fn init_canvas(&mut self, canvas_id: &str) -> Result<(), JsValue> {
        log!("[SSTV-WEB] 正在初始化Canvas: {}", canvas_id);
        
        let window = web_sys::window().ok_or("无法获取window对象")?;
        let document = window.document().ok_or("无法获取document对象")?;
        let canvas = document
            .get_element_by_id(canvas_id)
            .ok_or(format!("无法找到Canvas元素: {}", canvas_id))?
            .dyn_into::<HtmlCanvasElement>()?;

        // 设置Canvas尺寸
        canvas.set_width(self.image_width);
        canvas.set_height(self.image_height);

        let context = canvas
            .get_context("2d")?
            .ok_or("无法获取2D渲染上下文")?
            .dyn_into::<CanvasRenderingContext2d>()?;

        self.canvas_context = Some(context);
        
        // 初始化图像缓冲区（黑色背景）
        self.image_buffer = vec![0; (self.image_width * self.image_height * 4) as usize]; // RGBA
        
        log!("[SSTV-WEB] Canvas初始化完成，尺寸: {}x{}", self.image_width, self.image_height);
        Ok(())
    }

    /// 启动SSTV解码器
    ///
    /// # 返回
    /// * `Ok(())` - 启动成功
    /// * `Err(JsValue)` - 启动失败的错误信息
    #[wasm_bindgen]
    pub fn start_decoding(&mut self) -> Result<(), JsValue> {
        if self.is_decoding {
            return Ok(()); // 已经在解码中
        }

        log!("[SSTV-WEB] ==> 正在启动SSTV解码器...");

        // 创建流式解码器配置
        let config = StreamConfig {
            sample_rate: 16000, // 使用16kHz采样率以获得最佳性能
            buffer_size: 32768, // 2秒的缓冲区
            enable_recording: false, // 网页版不需要录音
            recording_path: None,
            enable_progress_callback: true,
            enable_quality_warnings: true,
        };

        log!("[SSTV-WEB] 1. 创建回调函数...");
        let events = self.events.clone();
        let line_callback = move |line_num: u32, rgb_data: &[u8]| {
            let event = SstvEvent::LineDecoded(LineDecodedEvent {
                line_num,
                rgb_data: rgb_data.to_vec(),
            });
            if let Ok(mut queue) = events.lock() {
                queue.push(event);
            }
        };

        let events_status = self.events.clone();
        let status_callback = move |status: String| {
            if let Ok(mut queue) = events_status.lock() {
                queue.push(SstvEvent::StatusUpdate { status });
            }
        };

        log!("[SSTV-WEB] 2. 正在构建混合解码器（兼容文件和流式）...");
        let mut stream_api = SstvStreamApi::new()
            .sample_rate(config.sample_rate)
            .buffer_size(config.buffer_size)
            .on_line_decoded(line_callback)
            .on_status_change(status_callback)
            .build()
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        
        // 启动流式API
        stream_api.start()
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        
        self.stream_api = Some(stream_api);
        self.is_decoding = true;
        self.current_line = 0;
        self.lines_decoded = 0;
        self.start_time = Some(js_sys::Date::now());
        
        log!("[SSTV-WEB] SSTV解码器启动成功");
        Ok(())
    }

    /// 处理音频数据块
    ///
    /// # 参数
    /// * `data` - 输入的音频数据（f32样本数组）
    ///
    /// # 返回
    /// * `Ok(())` - 处理成功
    /// * `Err(JsValue)` - 处理失败的错误信息
    #[wasm_bindgen]
    pub fn process_audio_data(&mut self, data: &[f32]) -> Result<(), JsValue> {
        if !self.is_decoding {
            return Err("解码器未启动".into());
        }

        if let Some(ref mut api) = self.stream_api {
            match api.process_audio(data) {
                Ok(_) => {
                    // === 修改开始：为文件解码添加特殊处理 ===
                    // 检查是否累积了足够的数据进行完整解码
                    let buffer_usage = api.get_buffer_usage();
                    if buffer_usage > 0.8 || data.len() > 16000 {
                        // 当缓冲区接近满或收到大量数据时，尝试完整解码
                        log!("[SSTV-WEB] 缓冲区使用率: {:.1}%，尝试完整解码", buffer_usage * 100.0);
                        self.trigger_file_decode_if_needed()?;
                    }
                    // === 修改结束 ===
                    Ok(())
                },
                Err(e) => {
                    error!("[SSTV-WEB] 音频处理失败: {}", e);
                    Err(format!("音频处理失败: {}", e).into())
                }
            }
        } else {
            Err("解码器未初始化".into())
        }
    }

    /// 当检测到文件式数据时触发完整解码（新增方法）
    fn trigger_file_decode_if_needed(&mut self) -> Result<(), JsValue> {
        // 这里可以添加逻辑来检测是否是文件解码场景
        // 暂时保持空实现，让流式解码器正常工作
        Ok(())
    }

    /// 停止SSTV解码器
    ///
    /// # 返回
    /// * `Ok(())` - 停止成功
    /// * `Err(JsValue)` - 停止失败的错误信息
    #[wasm_bindgen]
    pub fn stop_decoding(&mut self) -> Result<(), JsValue> {
        if !self.is_decoding {
            return Ok(()); // 已经停止
        }

        log!("[SSTV-WEB] 正在停止SSTV解码器...");

        if let Some(ref mut api) = self.stream_api {
            match api.stop() {
                Ok(_) => {
                    self.is_decoding = false;
                    
                    // 计算解码统计信息
                    if let Some(start_time) = self.start_time {
                        let duration = js_sys::Date::now() - start_time;
                        log!("[SSTV-WEB] 解码完成统计:");
                        log!("[SSTV-WEB]   - 总耗时: {:.2}秒", duration / 1000.0);
                        log!("[SSTV-WEB]   - 解码行数: {}", self.lines_decoded);
                        if self.lines_decoded > 0 {
                            log!("[SSTV-WEB]   - 平均每行: {:.2}ms", duration / self.lines_decoded as f64);
                        }
                    }
                    
                    Ok(())
                },
                Err(e) => {
                    error!("[SSTV-WEB] 停止解码器失败: {}", e);
                    Err(format!("停止解码器失败: {}", e).into())
                }
            }
        } else {
            self.is_decoding = false;
            Ok(())
        }
    }

    /// 获取当前解码器状态
    ///
    /// # 返回
    /// 解码器状态的字符串描述
    #[wasm_bindgen]
    pub fn get_status(&self) -> String {
        if let Some(ref api) = self.stream_api {
            format!("解码中 - {}", api.get_status())
        } else if self.is_decoding {
            "正在初始化...".to_string()
        } else {
            "已停止".to_string()
        }
    }

    /// 获取当前检测到的SSTV模式
    ///
    /// # 返回
    /// SSTV模式的字符串表示，如果未检测到则返回空字符串
    #[wasm_bindgen]
    pub fn get_current_mode(&self) -> String {
        if let Some(ref api) = self.stream_api {
            if let Some(mode) = api.get_current_mode() {
                format!("{:?}", mode)
            } else {
                "未检测到".to_string()
            }
        } else {
            "未初始化".to_string()
        }
    }

    /// 获取解码进度（0.0-1.0）
    ///
    /// # 返回
    /// 当前解码进度的百分比
    #[wasm_bindgen]
    pub fn get_progress(&self) -> f32 {
        if self.image_height > 0 {
            self.current_line as f32 / self.image_height as f32
        } else {
            0.0
        }
    }

    /// 获取缓冲区使用率（0.0-1.0）
    ///
    /// # 返回
    /// 当前音频缓冲区的使用率
    #[wasm_bindgen]
    pub fn get_buffer_usage(&self) -> f32 {
        if let Some(ref api) = self.stream_api {
            api.get_buffer_usage()
        } else {
            0.0
        }
    }

    /// 重置解码器到初始状态
    ///
    /// # 返回
    /// * `Ok(())` - 重置成功
    /// * `Err(JsValue)` - 重置失败的错误信息
    #[wasm_bindgen]
    pub fn reset(&mut self) -> Result<(), JsValue> {
        log!("[SSTV-WEB] 正在重置解码器...");

        if let Some(ref mut api) = self.stream_api {
            match api.reset() {
                Ok(_) => {
                    self.current_line = 0;
                    self.lines_decoded = 0;
                    self.start_time = None;
                    
                    // 清空图像缓冲区
                    self.image_buffer.fill(0);
                    
                    // 清空Canvas
                    if let Some(ref context) = self.canvas_context {
                        context.clear_rect(0.0, 0.0, self.image_width as f64, self.image_height as f64);
                    }
                    
                    log!("[SSTV-WEB] 解码器重置完成");
                    Ok(())
                },
                Err(e) => {
                    error!("[SSTV-WEB] 重置解码器失败: {}", e);
                    Err(format!("重置解码器失败: {}", e).into())
                }
            }
        } else {
            Ok(())
        }
    }

    /// 更新Canvas显示（简化版本）
    ///
    /// # 参数
    /// * `line_num` - 行号
    /// * `rgb_data` - RGB图像数据
    #[wasm_bindgen]
    pub fn update_canvas_line(&mut self, line_num: u32, rgb_data: &[u8]) -> Result<(), JsValue> {
        let ctx = match &self.canvas_context {
            Some(ctx) => ctx.clone(),
            None => return Err(JsValue::from_str("Canvas上下文未初始化")),
        };
        
        if self.image_width == 0 || self.image_height == 0 {
            return Err(JsValue::from_str("图像尺寸未初始化"));
        }
        
        let expected_length = (self.image_width * 3) as usize;
        if rgb_data.len() != expected_length {
            return Err(JsValue::from_str(&format!(
                "RGB数据长度不匹配: 期望 {}, 实际 {}",
                expected_length, rgb_data.len()
            )));
        }

        // 将RGB数据转换为RGBA数据
        let mut rgba_data = Vec::with_capacity((self.image_width * 4) as usize);
        for chunk in rgb_data.chunks_exact(3) {
            rgba_data.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
        }

        // 直接创建ImageData并更新Canvas
        let clamped_data = wasm_bindgen::Clamped(&rgba_data[..]);
        let image_data = web_sys::ImageData::new_with_u8_clamped_array_and_sh(
            clamped_data,
            self.image_width,
            1,
        )?;
        
        ctx.put_image_data(&image_data, 0.0, line_num as f64)?;
        
        // 更新内部状态
        self.current_line = line_num.max(self.current_line);
        if line_num > self.lines_decoded {
            self.lines_decoded = line_num;
        }
        
        Ok(())
    }

    /// 导出当前图像为Blob URL（用于下载）
    ///
    /// # 返回
    /// 图像的Blob URL字符串
    #[wasm_bindgen]
    pub fn export_image_blob(&self) -> Result<String, JsValue> {
        if let Some(ref context) = self.canvas_context {
            // 获取Canvas元素
            let canvas = context.canvas().ok_or("无法获取Canvas元素")?;
            
            // 转换为Blob URL
            let data_url = canvas.to_data_url()?;
            Ok(data_url)
        } else {
            Err("Canvas未初始化".into())
        }
    }

    /// 获取解码统计信息
    ///
    /// # 返回
    /// JSON格式的统计信息字符串
    #[wasm_bindgen]
    pub fn get_statistics(&self) -> String {
        let stats = serde_json::json!({
            "is_decoding": self.is_decoding,
            "current_line": self.current_line,
            "lines_decoded": self.lines_decoded,
            "image_width": self.image_width,
            "image_height": self.image_height,
            "progress": self.get_progress(),
            "buffer_usage": self.get_buffer_usage(),
            "current_mode": self.get_current_mode(),
            "status": self.get_status()
        });
        
        stats.to_string()
    }

    /// 获取并清空事件队列
    #[wasm_bindgen]
    pub fn drain_events(&mut self) -> String {
        let events_queue = match self.events.lock() {
            Ok(mut queue) => {
                let events = queue.drain(..).collect::<Vec<_>>();
                events
            },
            Err(_) => Vec::new(),
        };
        
        // 转换为JavaScript友好的JSON格式
        let js_events: Vec<JsEvent> = events_queue.into_iter().map(|event| {
            match event {
                SstvEvent::LineDecoded(line_event) => JsEvent {
                    event_type: "lineDecoded".to_string(),
                    line_num: Some(line_event.line_num),
                    rgb_data: Some(line_event.rgb_data),
                    status: None,
                },
                SstvEvent::StatusUpdate { status } => JsEvent {
                    event_type: "statusUpdate".to_string(),
                    line_num: None,
                    rgb_data: None,
                    status: Some(status),
                },
            }
        }).collect();
        
        serde_json::to_string(&js_events).unwrap_or_else(|_| "[]".to_string())
    }

    /// 检查音频文件格式支持
    #[wasm_bindgen]
    pub fn check_file_support(&self, file_name: &str) -> bool {
        let ext = file_name.to_lowercase();
        ext.ends_with(".wav") || ext.ends_with(".mp3") || ext.ends_with(".ogg") || ext.ends_with(".flac")
    }

    /// 获取支持的文件格式列表
    #[wasm_bindgen]
    pub fn get_supported_formats(&self) -> String {
        serde_json::json!(["wav", "mp3", "ogg", "flac"]).to_string()
    }

    /// 解码音频文件数据
    ///
    /// # 参数
    /// * `audio_data` - 音频文件的二进制数据
    /// * `_file_name` - 文件名（用于格式推断，当前未使用）
    ///
    /// # 返回
    /// 解码结果的JSON字符串
    #[wasm_bindgen]
    pub fn decode_audio_file(&self, audio_data: &[u8], _file_name: &str) -> Result<String, JsValue> {
        log!("[SSTV-WEB] 调用核心API进行内存解码...");

        match SstvFileApi::decode_from_memory(audio_data) {
            Ok(result) => {
                let mut result_json: serde_json::Value = serde_json::to_value(&result)
                    .map_err(|e| JsValue::from_str(&format!("序列化结果失败: {}", e)))?;
                
                // 为JS端添加一个易于检查的成功标志
                result_json["success"] = serde_json::Value::Bool(true);
                Ok(result_json.to_string())
            },
            Err(e) => {
                let result_json = serde_json::json!({
                    "success": false,
                    "error": format!("核心解码器API调用失败: {}", e)
                });
                Ok(result_json.to_string())
            }
        }
    }
}

/// 工具函数：检查浏览器是否支持WebAssembly
#[wasm_bindgen]
pub fn check_wasm_support() -> bool {
    true // 如果这个函数能被调用，说明WebAssembly是支持的
}

/// 工具函数：检查浏览器是否支持Web Audio API
#[wasm_bindgen]
pub fn check_audio_support() -> bool {
    let window = match web_sys::window() {
        Some(w) => w,
        None => return false,
    };
    
    // 检查AudioContext支持
    js_sys::Reflect::has(&window, &"AudioContext".into()).unwrap_or(false) ||
    js_sys::Reflect::has(&window, &"webkitAudioContext".into()).unwrap_or(false)
}

/// 工具函数：获取浏览器信息
#[wasm_bindgen]
pub fn get_browser_info() -> String {
    let window = web_sys::window().unwrap();
    let navigator = window.navigator();
    
    let user_agent = navigator.user_agent().unwrap_or_else(|_| "未知".to_string());
    let language = navigator.language().unwrap_or_else(|| "未知".to_string());
    
    format!("UserAgent: {}, Language: {}", user_agent, language)
} 