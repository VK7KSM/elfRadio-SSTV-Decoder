//! elfRadio SSTV解码器 - 简单后端服务器
//! 
//! 提供文件解码、流式解码和静态文件服务

use elfradio_sstv_decoder::{
    api::{SstvFileApi, SstvStreamApi, FileDecodeOutcome, StreamStatus}, // 【修改】从api模块导入StreamStatus
    // stream_decoder::StreamStatus, // 【删除】不再直接依赖内部模块
    sstv::SstvMode,
};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{self, UnboundedSender};
use warp::{
    ws::{Message, WebSocket},
    Filter, Reply,
};
use futures_util::{Stream, StreamExt, SinkExt, stream::TryStreamExt};
use uuid::Uuid;
use bytes::{Bytes, Buf};
use tokio::fs::File;
use tokio_util::codec::{FramedRead, BytesCodec};
use warp::http::Response;
use warp::hyper::Body;

// 新增：用于在WebSocket任务和GET请求之间共享最新的录音文件路径
type LastRecordingState = Arc<Mutex<Option<PathBuf>>>;

/// 新增：用于主任务和解码器线程之间通信的指令
enum DecoderCommand {
    ProcessAudio(Vec<f32>),
    RunCorrection,
    Stop,
    SetMode(Option<SstvMode>),
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StreamEvent {
    #[serde(rename = "type")]
    event_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    line_num: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rgb_data: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    buffer_samples: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    buffer_duration_secs: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phase: Option<String>,
}

// 【新增】客户端发送到服务器的指令结构
#[derive(Deserialize, Debug)]
#[serde(tag = "type")]
#[serde(rename_all = "camelCase")]
enum ClientCommand {
    Stop,
    RunCorrection,
    SetMode { mode: Option<SstvMode> },
}

#[derive(Serialize, Default)]
struct DecodeResponse {
    success: bool,
    mode: Option<String>,
    image_width: Option<u32>,
    image_height: Option<u32>,
    image_data: Option<Vec<u8>>,
    decode_time_ms: Option<u64>,
    warnings: Option<Vec<String>>,
    error: Option<String>,
}

#[tokio::main]
async fn main() {
    println!("🚀 启动 elfRadio SSTV解码器后端服务器...");

    // 初始化共享状态
    let last_recording = Arc::new(Mutex::new(None));

    let cors = warp::cors()
        .allow_any_origin()
        .allow_headers(vec!["Content-Type"])
        .allow_methods(vec!["GET", "POST", "OPTIONS"]);

    // POST /api/decode - 文件解码
    let decode_route = warp::path!("api" / "decode")
        .and(warp::post())
        .and(warp::multipart::form().max_length(50_000_000))
        .and_then(handle_file_decode);

    // GET /api/recording - 下载最新录音
    let recording_route = warp::path!("api" / "recording.wav")
        .and(warp::get())
        .and(with_shared_state(last_recording.clone()))
        .and_then(handle_get_recording);

    // WS /api/stream - 实时流解码
    let stream_route = warp::path!("api" / "stream")
        .and(warp::ws())
        .and(with_shared_state(last_recording.clone()))
        .map(|ws: warp::ws::Ws, state: LastRecordingState| {
            ws.on_upgrade(move |socket| handle_stream(socket, state))
        });

    // 静态文件服务
    let static_route = warp::fs::dir("examples/elfRadio_SSTV_web_decoder/web");

    let routes = decode_route
        .or(stream_route)
        .or(recording_route)
        .or(static_route)
        .with(cors);

    println!("📡 服务器启动在 http://localhost:8080");
    println!("   - 前端访问: http://localhost:8080/index.html");
    println!("   - 文件解码API: POST /api/decode");
    println!("   - 流解码API: WS /api/stream");
    println!("   - 录音下载API: GET /api/recording.wav");
    
    warp::serve(routes).run(([127, 0, 0, 1], 8080)).await;
}

// 新增：Warp过滤器，用于将共享状态注入到处理器中
fn with_shared_state(
    state: LastRecordingState,
) -> impl Filter<Extract = (LastRecordingState,), Error = Infallible> + Clone {
    warp::any().map(move || state.clone())
}

/// 处理文件上传解码
async fn handle_file_decode(mut form: warp::multipart::FormData) -> Result<impl Reply, Infallible> {
    println!("📁 收到文件解码请求");

    while let Some(part) = form.next().await {
        if let Ok(part) = part {
            if part.name() == "audioFile" {
                let data = match collect_file_data(part).await {
                    Ok(data) => data,
                    Err(e) => {
                        let response = DecodeResponse {
                            success: false, error: Some(format!("文件读取失败: {}", e)), ..Default::default()
                        };
                        return Ok(warp::reply::json(&response));
                    }
                };

                println!("📊 文件大小: {} 字节", data.len());

                let temp_dir = std::env::temp_dir();
                let temp_input = temp_dir.join(format!("input_{}.wav", Uuid::new_v4()));
                let temp_output = temp_dir.join(format!("output_{}.png", Uuid::new_v4()));

                if let Err(e) = std::fs::write(&temp_input, &data) {
                    let response = DecodeResponse {
                        success: false, error: Some(format!("临时文件写入失败: {}", e)), ..Default::default()
                    };
                    return Ok(warp::reply::json(&response));
                }

                let result_json = match SstvFileApi::decode_file(&temp_input, &temp_output) {
                    Ok(outcome) => {
                        match outcome {
                            FileDecodeOutcome::Decoded(result) => {
                                let image_data = std::fs::read(&temp_output).ok();
                                let spec = result.mode.get_spec();
                                println!("✅ 文件解码成功: {:?}", result.mode);
                                DecodeResponse {
                                    success: true,
                                    mode: Some(format!("{:?}", result.mode)),
                                    image_width: Some(spec.img_width),
                                    image_height: Some(spec.img_height),
                                    image_data,
                                    decode_time_ms: Some(result.decode_time_ms),
                                    warnings: if result.warnings.is_empty() { None } else { Some(result.warnings) },
                                    error: None,
                                }
                            }
                            FileDecodeOutcome::RecognizedButNotDecoded { mode, decode_time_ms, warnings, .. } => {
                                println!("🔍 文件模式识别成功但未解码: {:?}", mode);
                                DecodeResponse {
                                    success: false,
                                    mode: Some(format!("{:?}", mode)),
                                    image_width: None,
                                    image_height: None,
                                    image_data: None,
                                    decode_time_ms: Some(decode_time_ms),
                                    warnings: if warnings.is_empty() { None } else { Some(warnings) },
                                    error: Some(format!("模式 {:?} 已识别但当前版本不支持解码", mode)),
                                }
                            }
                        }
                    }
                    Err(e) => {
                        println!("❌ 文件解码失败: {}", e);
                        DecodeResponse {
                            success: false, error: Some(e.to_string()), ..Default::default()
                        }
                    }
                };
                
                // Clean up files
                let _ = std::fs::remove_file(&temp_input);
                let _ = std::fs::remove_file(&temp_output);

                return Ok(warp::reply::json(&result_json));
            }
        }
    }

    Ok(warp::reply::json(&DecodeResponse {
        success: false, error: Some("未找到名为 'audioFile' 的部分".to_string()), ..Default::default()
    }))
}

/// 收集multipart文件数据
async fn collect_file_data(mut part: warp::multipart::Part) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    let mut data = Vec::new();
    while let Some(chunk_result) = part.data().await {
        let chunk = chunk_result?;
        data.extend_from_slice(chunk.chunk());
    }
    Ok(data)
}

/// 处理WebSocket连接
async fn handle_stream(websocket: WebSocket, state: LastRecordingState) {
    println!("🔌 新的WebSocket连接");
    let (mut ws_tx, mut ws_rx) = websocket.split();

    // 管道 1: 解码器 -> 主任务 (发送解码结果)
    let (decoder_results_tx, mut decoder_results_rx) = mpsc::unbounded_channel::<Message>();
    // 管道 2: 主任务 -> 解码器 (发送指令)
    let (command_tx, mut command_rx) = mpsc::channel::<DecoderCommand>(2);

    // 新增：用于跟踪实时解码是否完成的状态
    let mut is_realtime_decoding_complete = false;

    // 启动一个独立的阻塞任务来运行解码器
    let decoder_handle = tokio::task::spawn_blocking(move || {
        // 构建文件名
        let now = chrono::Local::now();
        let filename = format!(
            "stream_recording_{}.wav",
            now.format("%Y%m%d_%H%M%S")
        );
        let recording_path = PathBuf::from(filename);

        // 更新共享状态中的最新录音路径
        {
            let mut last_rec = state.lock().unwrap();
            *last_rec = Some(recording_path.clone());
            println!("[SERVER] 新的录音路径已设置: {:?}", recording_path);
        }

        // 创建解码器API实例
        let mut stream_api = match SstvStreamApi::new()
            .sample_rate(16000)
            .on_line_decoded(create_line_callback(decoder_results_tx.clone()))
            .on_status_change(create_status_callback(decoder_results_tx.clone()))
            .enable_recording(&recording_path)
            .build()
        {
            Ok(api) => api,
            Err(e) => {
                eprintln!("[DECODER-THREAD] 错误: 创建解码器失败: {}", e);
                let _ = decoder_results_tx.send(Message::text(format!("{{\"type\":\"error\",\"data\":\"创建解码器失败: {}\"}}", e)));
                return;
            }
        };

        // 启动解码器
        if let Err(e) = stream_api.start() {
            eprintln!("[DECODER-THREAD] 错误: 启动解码器失败: {}", e);
            let _ = decoder_results_tx.send(Message::text(format!("{{\"type\":\"error\",\"data\":\"启动解码器失败: {}\"}}", e)));
            return;
        }

        println!("[DECODER-THREAD] 解码器线程已启动，正在等待指令...");

        // 这是解码器的阻塞循环，它通过管道接收指令
        while let Some(command) = command_rx.blocking_recv() {
            match command {
                DecoderCommand::ProcessAudio(samples) => {
            match stream_api.process_audio(&samples) {
                Ok(is_finished) => {
                    if is_finished {
                        println!("[DECODER-THREAD] 解码流程报告已完成，准备退出。");
                                break;
                    }
                }
                Err(e) => {
                    eprintln!("[DECODER-THREAD] 错误: 处理音频块失败: {}", e);
                    let _ = decoder_results_tx.send(Message::text(format!("{{\"type\":\"error\",\"data\":\"处理音频失败: {}\"}}", e)));
                            break;
                        }
                    }
                },
                DecoderCommand::RunCorrection => {
                    println!("[DECODER-THREAD] 收到全局校正指令");
                    if let Err(e) = stream_api.run_global_correction() {
                        eprintln!("[DECODER-THREAD] 错误: 执行全局校正失败: {}", e);
                        let _ = decoder_results_tx.send(Message::text(format!("{{\"type\":\"error\",\"data\":\"全局校正失败: {}\"}}", e)));
                    }
                },
                DecoderCommand::Stop => {
                    println!("[DECODER-THREAD] 收到停止指令，执行最终化处理...");
                    // 调用新的"软停止"方法，这会触发 AwaitingCorrection 状态，但不会终止线程
                    if let Err(e) = stream_api.stop() {
                        eprintln!("[DECODER-THREAD] 错误: 停止解码器时发生错误: {}", e);
                    }
                    // 注意：这里不再 break，线程继续存活以等待"全局校正"指令
                },
                DecoderCommand::SetMode(mode) => {
                    println!("[DECODER-THREAD] 收到设置模式指令: {:?}", mode);
                    stream_api.set_forced_mode(mode);
                }
            }
        }
        
        println!("[DECODER-THREAD] 指令流结束，正在彻底关闭解码器...");
        // 调用 `shutdown()` 方法来处理最终清理
        if let Err(e) = stream_api.shutdown() {
             eprintln!("[DECODER-THREAD] 错误: 停止解码器时发生错误: {}", e);
        }
        println!("[DECODER-THREAD] 解码器线程已关闭");
        let _ = decoder_results_tx.send(Message::text("{\"type\":\"closed\",\"data\":\"Decoder stopped\"}"));
    });

    // 核心修复: 这是主任务的异步循环，负责网络I/O
    loop {
        tokio::select! {
            // 转发解码器线程的消息到WebSocket客户端
            Some(msg_to_client) = decoder_results_rx.recv() => {
                let mut is_closed_message = false;
                if let Ok(text) = msg_to_client.to_str() {
                    if text.contains("closed") {
                        is_closed_message = true;
                    }
                    // 关键修复：检查独立的 "decodingComplete" 或 "recognitionComplete" 事件类型
                    if text.contains("\"type\":\"decodingComplete\"") || text.contains("\"type\":\"recognitionComplete\"") {
                        println!("[SERVER] 收到解码/识别完成信号，将停止转发音频数据。");
                        is_realtime_decoding_complete = true;
                    }
                }

                if ws_tx.send(msg_to_client).await.is_err() {
                    println!("[SERVER] WebSocket发送失败，客户端可能已断开");
                    break;
                }

                // 关键修复：只有在收到解码器线程发来的最终 "closed" 消息后，
                // 主任务才退出循环，确保所有中间消息（如correctionComplete）都被发送。
                if is_closed_message {
                    println!("[SERVER] 解码器线程已关闭，主任务正常退出。");
                    break;
                }
            },
            // 从WebSocket客户端接收消息
            Some(result) = ws_rx.next() => {
                match result {
                    Ok(msg) => {
                        if msg.is_binary() {
                            if is_realtime_decoding_complete {
                                // 实时解码已完成，忽略后续的音频数据。
                                // 不打印任何信息，以保持终端清洁。
                                continue;
                            }
                            let data = msg.as_bytes();
                            println!("[SERVER] 收到 {} 字节 ({} 个样本) 的音频数据", data.len(), data.len() / 4);
                            
                            if data.len() % 4 != 0 {
                                eprintln!("[SERVER] 错误: 收到的二进制数据长度不是4的倍数 ({} bytes)", data.len());
                                continue;
                            }
                            let samples: Vec<f32> = data
                                .chunks_exact(4)
                                .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()))
                                .collect();

                            // 将音频数据发送到解码器线程
                            if command_tx.send(DecoderCommand::ProcessAudio(samples)).await.is_err() {
                                println!("[SERVER] 错误: 解码器线程已关闭，无法发送音频数据");
                                break;
                            }
                        } else if msg.is_text() {
                            if let Ok(text) = msg.to_str() {
                                // 使用新的指令结构反序列化
                                match serde_json::from_str::<ClientCommand>(text) {
                                    Ok(command) => {
                                        match command {
                                            ClientCommand::Stop => {
                                                println!("[SERVER] 收到客户端的停止请求。");
                                                if command_tx.send(DecoderCommand::Stop).await.is_err() {
                                                    println!("[SERVER] 错误: 解码器线程已关闭，无法发送停止指令");
                                                    break;
                                                }
                                            },
                                            ClientCommand::RunCorrection => {
                                                println!("[SERVER] 收到客户端的全局校正请求。");
                                                if command_tx.send(DecoderCommand::RunCorrection).await.is_err() {
                                                    println!("[SERVER] 错误: 解码器线程已关闭，无法发送校正指令");
                                                    break;
                                                }
                                            },
                                            ClientCommand::SetMode { mode } => {
                                                println!("[SERVER] 收到客户端的设置模式请求: {:?}.", mode);
                                                if command_tx.send(DecoderCommand::SetMode(mode)).await.is_err() {
                                                    println!("[SERVER] 错误: 解码器线程已关闭，无法发送设置模式指令");
                                                    break;
                                                }
                                            },
                                        }
                                    },
                                    Err(e) => {
                                        eprintln!("[SERVER] 无法解析客户端指令 '{}': {}", text, e);
                                    }
                                }
                            }
                        } else if msg.is_close() {
                            println!("[SERVER] 收到客户端关闭消息");
                            break;
                        }
                    }
                    Err(e) => {
                        eprintln!("[SERVER] WebSocket接收错误: {}", e);
                        break;
                    }
                }
            },
        }
    }

    // 确保在主任务退出前，解码器线程有机会完成（虽然它可能已经退出了）
    let _ = decoder_handle.await;
    println!("[SERVER] WebSocket连接已关闭");
}

/// 处理录音文件下载
async fn handle_get_recording(
    state: LastRecordingState,
) -> Result<impl Reply, warp::Rejection> {
    let path = state.lock().unwrap().clone();
    if let Some(path) = path {
        if path.exists() {
            println!("[SERVER] 正在提供录音文件: {:?}", path);
            
            // 关键修复：在打开文件之前获取元数据以确定文件大小
            let metadata = match tokio::fs::metadata(&path).await {
                Ok(meta) => meta,
                Err(e) => {
                    eprintln!("[SERVER] 错误: 读取录音文件元数据失败: {}", e);
                    return Err(warp::reject::not_found());
                }
            };
            
            let file = match File::open(path).await {
                Ok(file) => file,
                Err(e) => {
                    eprintln!("[SERVER] 错误: 读取录音文件失败: {}", e);
                    return Err(warp::reject::not_found());
                }
            };
            
            let response = Response::builder()
                .header("Content-Type", "audio/wav")
                .header("Content-Length", metadata.len()) // 新增Content-Length头
                .body(Body::wrap_stream(file_stream_body(file)))
                .unwrap();
            Ok(response)
        } else {
            eprintln!("[SERVER] 错误: 录音文件未找到: {:?}", path);
            Err(warp::reject::not_found())
        }
    } else {
        eprintln!("[SERVER] 错误: 没有任何录音记录");
        Err(warp::reject::not_found())
    }
}

// 辅助函数，将tokio文件转换为warp可用的流式body
fn file_stream_body(file: File) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send {
    FramedRead::new(file, BytesCodec::new()).map_ok(|bytes| bytes.freeze())
}

// 辅助函数：创建行解码回调
fn create_line_callback(tx: UnboundedSender<Message>) -> Box<dyn FnMut(u32, &[u8]) + Send> {
    Box::new(move |line_num, rgb_data| {
        println!("[SERVER] 已解码第 {} 行，发送到前端...", line_num + 1);
        let event = StreamEvent {
            event_type: "lineDecoded".to_string(),
            line_num: Some(line_num),
            rgb_data: Some(rgb_data.to_vec()),
            status: None,
            mode: None,
            buffer_samples: None,
            buffer_duration_secs: None,
            phase: None,
        };
        if let Ok(json) = serde_json::to_string(&event) {
            let _ = tx.send(Message::text(json));
        }
    })
}

// 辅助函数：创建状态变化回调
fn create_status_callback(tx: UnboundedSender<Message>) -> Box<dyn FnMut(StreamStatus) + Send> {
    Box::new(move |status: StreamStatus| {
        // 优化日志：避免在终端打印巨大的图像缓冲区
        match &status {
            StreamStatus::CorrectionComplete(rgb_data) => {
                println!("[SERVER] 状态更新: CorrectionComplete with image data ({} bytes)", rgb_data.len());
            },
            _ => {
                 println!("[SERVER] 状态更新: {}", status);
            }
        }

        let event = match status {
            StreamStatus::SignalActivityDetected => StreamEvent {
                event_type: "statusUpdate".to_string(),
                status: Some("检测到信号活动!".to_string()),
                buffer_samples: None,
                buffer_duration_secs: None,
                mode: None,
                line_num: None,
                rgb_data: None,
                phase: Some("识别".to_string()),
            },
            StreamStatus::DetectingSignal { buffer_samples, buffer_duration_secs } => StreamEvent {
                event_type: "statusUpdate".to_string(),
                status: Some("正在识别...".to_string()),
                buffer_samples: Some(buffer_samples),
                buffer_duration_secs: Some(buffer_duration_secs),
                mode: None,
                line_num: None,
                rgb_data: None,
                phase: Some("识别".to_string()),
            },
            StreamStatus::ModeDetected(mode) => StreamEvent {
                event_type: "modeDetected".to_string(),
                mode: Some(format!("{:?}", mode)),
                line_num: None,
                rgb_data: None,
                status: None,
                buffer_samples: None,
                buffer_duration_secs: None,
                phase: None,
            },
            // 新增：处理携带完整图像的全局校正完成状态
            StreamStatus::CorrectionComplete(final_image) => StreamEvent {
                event_type: "correctionComplete".to_string(),
                status: Some("CorrectionComplete".to_string()),
                rgb_data: Some(final_image.into_raw()),
                mode: None,
                line_num: None,
                buffer_samples: None,
                buffer_duration_secs: None,
                phase: None,
            },
            StreamStatus::DecodingProgress { current_line, total_lines, buffer_samples, buffer_duration_secs } => StreamEvent {
                event_type: "statusUpdate".to_string(),
                status: Some(format!("正在解码 ({}/{})", current_line, total_lines)),
                buffer_samples: Some(buffer_samples),
                buffer_duration_secs: Some(buffer_duration_secs),
                mode: None,
                line_num: Some(current_line),
                rgb_data: None,
                phase: Some("解码".to_string()),
            },
            // 【关键修复】处理携带图像的解码完成事件
            StreamStatus::DecodingComplete(final_image) => StreamEvent {
                event_type: "decodingComplete".to_string(),
                status: Some("解码完成，等待校正...".to_string()),
                rgb_data: Some(final_image.into_raw()),
                mode: None,
                line_num: None,
                buffer_samples: None,
                buffer_duration_secs: None,
                phase: None,
            },
            // 【新增】处理仅识别模式的完成事件
            StreamStatus::RecognitionComplete(mode) => StreamEvent {
                event_type: "recognitionComplete".to_string(),
                status: Some(format!("识别完成 (不支持解码)")),
                mode: Some(format!("{:?}", mode)),
                line_num: None,
                rgb_data: None,
                buffer_samples: None,
                buffer_duration_secs: None,
                phase: Some("完成".to_string()),
            },
            StreamStatus::Finished => StreamEvent {
                event_type: "statusUpdate".to_string(),
                status: Some("解码器已完成所有任务，准备关闭连接。".to_string()),
                mode: None,
                line_num: None,
                rgb_data: None,
                buffer_samples: None,
                buffer_duration_secs: None,
                phase: None,
            },
            _ => StreamEvent {
                event_type: "statusUpdate".to_string(),
                status: Some(status.to_string()),
                mode: None,
                line_num: None,
                rgb_data: None,
                buffer_samples: None,
                buffer_duration_secs: None,
                phase: None,
            },
        };
        
        if let Ok(json) = serde_json::to_string(&event) {
            let _ = tx.send(Message::text(json));
        }
    })
}
