/**
 * SSTV解码器网页应用 - 纯JavaScript版本
 * 基于后端API的简单客户端
 */
class SstvWebApp {
    constructor() {
        // 状态管理
        this.isRecording = false;
        this.isDecoding = false;
        this.websocket = null;
        this.audioContext = null;
        this.mediaStream = null;
        this.audioWorklet = null;
        this.startTime = null;
        
        // UI元素引用
        this.elements = {};
        
        // 设置
        this.config = {
            sampleRate: 16000,
            bufferSize: 4096
        };
    }

    /**
     * 初始化应用
     */
    async initialize() {
        try {
            this.log('正在初始化SSTV解码器应用...', 'info');
            
            // 获取UI元素引用
            this.initializeUIElements();
            
            // 绑定事件处理器
            this.bindEventHandlers();
            
            // 更新UI状态
            this.updateUI();
            
            this.log('SSTV解码器应用初始化完成', 'success');
            
        } catch (error) {
            this.log(`初始化失败: ${error.message}`, 'error');
            console.error('初始化错误:', error);
        }
    }

    /**
     * 获取UI元素引用
     */
    initializeUIElements() {
        const elementIds = [
            'startBtn', 'stopBtn', 'resetBtn', 'audioFile', 'fileName',
            'manualModeSelect', // 【新增】
            'saveImageBtn', 'fullscreenBtn', 'clearLogBtn', 'exportLogBtn',
            'decoderStatus', 'detectedMode', 'decodingProgress', 'bufferUsage',
            'progressFill', 'imageSize', 'decodedLines', 'decodeTime',
            'logMessages', 'canvasOverlay', 'logHeader', 'sstvCanvas',
            'audioPlayer', 'audioPlayerContainer', 'downloadBtn', 'correctionBtn'
        ];
        
        elementIds.forEach(id => {
            this.elements[id] = document.getElementById(id);
            if (!this.elements[id]) {
                console.warn(`Element with id '${id}' not found`);
            }
        });
    }

    /**
     * 绑定事件处理器
     */
    bindEventHandlers() {
        // 主控制按钮
        this.elements.startBtn?.addEventListener('click', () => this.startRecording());
        this.elements.stopBtn?.addEventListener('click', () => this.stopRecording());
        this.elements.resetBtn?.addEventListener('click', () => this.resetDecoder());
        this.elements.manualModeSelect?.addEventListener('change', () => this.handleModeSelectionChange()); // 【新增】
        
        // 文件选择
        this.elements.audioFile?.addEventListener('change', (e) => this.handleFileSelection(e));
        
        // 图像控制
        this.elements.saveImageBtn?.addEventListener('click', () => this.saveImage());
        this.elements.fullscreenBtn?.addEventListener('click', () => this.toggleFullscreen());
        this.elements.correctionBtn?.addEventListener('click', () => this.runGlobalCorrection());
        
        // 日志控制
        this.elements.clearLogBtn?.addEventListener('click', () => this.clearLog());
        this.elements.exportLogBtn?.addEventListener('click', () => this.exportLog());
        this.elements.logHeader?.addEventListener('click', () => this.toggleLogPanel());
    }

    /**
     * 处理文件选择 - 使用后端API
     */
    async handleFileSelection(event) {
        const file = event.target.files[0];
        if (!file) {
            return;
        }
        
        this.log(`选择文件: ${file.name} (${(file.size / 1024 / 1024).toFixed(2)} MB)`, 'info');
        this.elements.fileName.textContent = file.name;
        
        try {
            // 创建FormData并上传文件
            const formData = new FormData();
            formData.append('audioFile', file);
            
            this.log('正在上传文件到后端...', 'info');
            this.hideCanvasOverlay();
            this.startTime = Date.now();
            this.elements.decoderStatus.textContent = '正在解码文件...';
            this.elements.progressFill.style.width = '50%';
            
            // 调用后端API
            const response = await fetch('/api/decode', {
                method: 'POST',
                body: formData
            });
            
            if (!response.ok) {
                throw new Error(`HTTP ${response.status}: ${response.statusText}`);
            }
            
            const result = await response.json();
            
            if (result.success) {
                this.log(`解码成功: ${result.mode}, 图像尺寸: ${result.image_width}x${result.image_height}`, 'success');
                
                // 显示解码结果 - 处理PNG数据
                await this.displayDecodedImageFromPng(result.image_data, result.image_width, result.image_height);
        
                // 更新UI状态
                this.elements.detectedMode.textContent = result.mode;
                this.elements.decoderStatus.textContent = '解码完成';
                this.elements.progressFill.style.width = '100%';
                this.elements.imageSize.textContent = `${result.image_width}x${result.image_height}`;
                this.elements.decodedLines.textContent = `${result.image_height}/${result.image_height}`;
                
                // 计算解码时间
                if (this.startTime) {
                    const elapsed = (Date.now() - this.startTime) / 1000;
                    this.elements.decodeTime.textContent = `${elapsed.toFixed(2)}s`;
                }
                
                // 启用保存按钮
                this.elements.saveImageBtn.disabled = false;
            
                this.log('文件解码完成', 'success');
                
            } else {
                throw new Error(result.error || '解码失败');
            }
            
        } catch (error) {
            this.log(`文件解码失败: ${error.message}`, 'error');
            this.elements.decoderStatus.textContent = '解码失败';
            this.elements.progressFill.style.width = '0%';
            this.showCanvasOverlay();
        }
    }

    /**
     * 开始录音和解码
     */
    async startRecording() {
        if (this.isRecording) {
            return;
        }
        
        try {
            this.log('正在启动录音和解码...', 'info');
            
            // 创建WebSocket连接
            const wsProtocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
            const wsUrl = `${wsProtocol}//${window.location.host}/api/stream`;
            this.websocket = new WebSocket(wsUrl);
            
            this.websocket.onopen = () => {
                this.log('WebSocket连接已建立', 'success');
            };
            
            this.websocket.onmessage = (event) => {
                try {
                    const data = JSON.parse(event.data);
                    this.handleStreamEvent(data);
                } catch (e) {
                    console.error('解析WebSocket消息失败:', e);
                    this.log('从服务器收到无效消息', 'error');
                }
            };
            
            this.websocket.onerror = (error) => {
                this.log(`WebSocket错误: ${error.message || '未知错误'}`, 'error');
            };
            
            this.websocket.onclose = () => {
                this.log('WebSocket连接已关闭', 'info');
                // 【关键修复】当WebSocket连接关闭时（无论何种原因），都重置UI到初始状态
                this.isRecording = false;
                this.isDecoding = false;
                this.updateUI();
                // 【新增】重置手动模式下拉菜单
                if (this.elements.manualModeSelect) {
                    this.elements.manualModeSelect.disabled = true;
                    this.elements.manualModeSelect.value = 'auto';
                }
                this.enableAudioPlayer(); // 允许播放可能存在的录音
            };
            
            // 请求麦克风权限
            this.mediaStream = await navigator.mediaDevices.getUserMedia({
                audio: {
                    channelCount: 1,
                    sampleRate: this.config.sampleRate,
                    echoCancellation: false,
                    noiseSuppression: false,
                    autoGainControl: false
                }
            });
            
            // 创建音频上下文
            const AudioContextClass = window.AudioContext || window.webkitAudioContext;
            this.audioContext = new AudioContextClass({
                sampleRate: this.config.sampleRate
            });
            
            if (this.audioContext.state === 'suspended') {
                await this.audioContext.resume();
            }
            
            // 设置音频处理
            await this.setupAudioProcessing();
            
            // 更新状态
            this.isRecording = true;
            this.isDecoding = true;
            this.startTime = Date.now();

            // 更新UI
            this.updateUI();
            this.hideCanvasOverlay();
            
            // 【新增】启用手动模式下拉菜单
            if (this.elements.manualModeSelect) {
                this.elements.manualModeSelect.disabled = false;
            }
            
            this.log('录音和解码已启动', 'success');
            
        } catch (error) {
            this.log(`启动录音失败: ${error.message}`, 'error');
            console.error('录音启动错误:', error);
        }
    }

    /**
     * 设置音频处理管道
     */
    async setupAudioProcessing() {
            const source = this.audioContext.createMediaStreamSource(this.mediaStream);
            
        // 使用ScriptProcessorNode处理音频
        const processor = this.audioContext.createScriptProcessor(this.config.bufferSize, 1, 1);
            
            processor.onaudioprocess = (event) => {
                const inputBuffer = event.inputBuffer;
                const inputData = inputBuffer.getChannelData(0);
                
            // 发送音频数据到WebSocket
            if (this.websocket && this.websocket.readyState === WebSocket.OPEN) {
                // 转换为字节数组并发送
                const buffer = new ArrayBuffer(inputData.length * 4);
                const view = new Float32Array(buffer);
                view.set(inputData);
                this.websocket.send(buffer);
            }
            };
            
            // 连接音频节点
            source.connect(processor);
            processor.connect(this.audioContext.destination);
            
            this.audioWorklet = processor;
    }

    /**
     * 处理来自WebSocket的流式解码事件
     */
    handleStreamEvent(event) {
        switch (event.type) {
            case 'lineDecoded':
                if (event.lineNum !== undefined && event.rgbData !== undefined) {
                    this.handleLineDecoded(event.lineNum, event.rgbData);
                }
                break;
            case 'statusUpdate':
                if (event.status) {
                    this.handleStatusUpdate(event.status);
                }
                // 【关键修复】处理新的缓冲区信息字段
                if (event.bufferSamples !== undefined && event.bufferDurationSecs !== undefined && event.phase !== undefined) {
                    this.elements.bufferUsage.textContent = `${event.bufferSamples} 样本 (${event.bufferDurationSecs.toFixed(2)}s) - ${event.phase}`;
                }
                break;
            case 'modeDetected':
                if (event.mode) {
                    this.handleModeDetected(event.mode);
                }
                break;
            // 【新增】处理解码完成事件
            case 'decodingComplete':
                this.handleDecodingComplete(event);
                break;
            case 'correctionComplete':
                this.handleCorrectionComplete(event);
                break;
            case 'error':
                this.log(`解码错误: ${event.data}`, 'error');
                break;
            case 'recognitionComplete':
                this.handleRecognitionComplete(event);
                break;
        }
    }

    /**
     * 处理行解码事件 - 在Canvas上绘制新的一行
     */
    handleLineDecoded(lineNum, rgbData) {
        try {
            const canvas = this.elements.sstvCanvas;
            if (!canvas) return;
            const ctx = canvas.getContext('2d');
            const width = canvas.width;
            const height = canvas.height;

            if (width === 0 || height === 0 || lineNum >= height) {
                return; // 如果canvas未准备好或行号越界则不处理
            }
            
            // 将字节数组转为Uint8Array
            const rgbBytes = new Uint8Array(rgbData);

            // 创建单行图像数据
            const imageData = ctx.createImageData(width, 1);
            for (let i = 0; i < width; i++) {
                const srcIndex = i * 3;
                const dstIndex = i * 4;
                if (srcIndex + 2 < rgbBytes.length) {
                    imageData.data[dstIndex]     = rgbBytes[srcIndex];     // R
                    imageData.data[dstIndex + 1] = rgbBytes[srcIndex + 1]; // G
                    imageData.data[dstIndex + 2] = rgbBytes[srcIndex + 2]; // B
                    imageData.data[dstIndex + 3] = 255;                      // A
                }
            }

            // 在指定行绘制图像数据
            ctx.putImageData(imageData, 0, lineNum);

            // 更新UI
            this.elements.decodedLines.textContent = `${lineNum + 1}/${height}`;
            const progress = ((lineNum + 1) / height) * 100;
            this.elements.progressFill.style.width = `${progress}%`;
            this.elements.decodingProgress.textContent = `${progress.toFixed(1)}%`;

        } catch (error) {
            this.log(`绘制行 ${lineNum} 失败: ${error}`, 'error');
            console.error('handleLineDecoded error:', error);
        }
    }

    /**
     * 处理模式检测事件
     */
    handleModeDetected(mode) {
        this.elements.detectedMode.textContent = mode;
        this.log(`检测到SSTV模式: ${mode}`, 'success');
        
        const canvas = this.elements.sstvCanvas;
        const modeInfo = this.getSstvModeInfo(mode);
        if (modeInfo) {
            canvas.width = modeInfo.width;
            canvas.height = modeInfo.height;
            this.elements.imageSize.textContent = `${modeInfo.width}x${modeInfo.height}`;
            this.elements.decodedLines.textContent = `0/${modeInfo.height}`; // 重置行计数显示
        }
    }

    /**
     * 处理状态更新事件
     */
    handleStatusUpdate(status) {
        this.elements.decoderStatus.textContent = status;
    }

    /**
     * 【新增】处理实时解码完成事件
     */
    handleDecodingComplete(event) {
        this.log('SSTV实时解码完成，等待用户指令进行全局校正...', 'success');
        this.elements.decoderStatus.textContent = '解码完成，等待校正';
        this.elements.progressFill.style.width = '100%';
        this.elements.decodingProgress.textContent = '100% (待校正)';
        this.enableAudioPlayer();

        // 显示并启用校正按钮
        if(this.elements.correctionBtn) {
            this.elements.correctionBtn.style.display = 'inline-block';
            this.elements.correctionBtn.disabled = false;
        }

        // 显示最终（但未校正）的图像
        if (event.rgbData && this.elements.sstvCanvas) {
            const { width, height } = this.elements.sstvCanvas;
            this.displayFullImage(event.rgbData, width, height);
            this.elements.saveImageBtn.disabled = false; // 允许保存未校正的图像
        }
    }

    /**
     * 处理全局校正完成事件
     */
    handleCorrectionComplete(event) {
        this.log('🎯 全局校正完成！图像已优化为最佳状态', 'success');
        this.elements.decoderStatus.textContent = '全局校正完成';
        this.elements.saveImageBtn.disabled = false;
        this.elements.progressFill.style.width = '100%';
        this.elements.decodingProgress.textContent = '100% (已校正)';
        this.enableAudioPlayer();
        
        if (this.elements.correctionBtn) {
            this.elements.correctionBtn.disabled = true;
            this.elements.correctionBtn.textContent = '校正完成';
        }
        
        // 【新增】调用新函数来显示最终的完整图像
        if (event.rgbData && this.elements.sstvCanvas) {
            const { width, height } = this.elements.sstvCanvas;
            this.displayFullImage(event.rgbData, width, height);
        }

        // 可选：添加视觉反馈表示校正完成
        this.elements.progressFill.style.background = 'linear-gradient(90deg, #4CAF50, #8BC34A)';
        
        // 短暂延迟后恢复正常颜色
        setTimeout(() => {
            this.elements.progressFill.style.background = '';
        }, 2000);
    }

    /**
     * 【新增】处理识别完成（不支持解码）事件
     */
    handleRecognitionComplete(event) {
        this.log(`识别完成 (不支持解码): ${event.mode}`, 'info');
        this.elements.detectedMode.textContent = event.mode;
        this.elements.decoderStatus.textContent = event.status;
        this.elements.progressFill.style.width = '100%';
        this.elements.decodingProgress.textContent = '100% (识别)';
        this.elements.correctionBtn.disabled = true;
        this.elements.correctionBtn.textContent = '校正完成';
        this.elements.correctionBtn.style.display = 'inline-block'; // 确保按钮可见
        this.elements.stopBtn.disabled = true;
        this.elements.resetBtn.disabled = false;
    }

    /**
     * 获取SSTV模式信息
     */
    getSstvModeInfo(mode) {
        const modes = {
            'MartinM1': { width: 320, height: 256 },
            'MartinM2': { width: 320, height: 256 },
            'ScottieS1': { width: 320, height: 256 },
            'ScottieS2': { width: 320, height: 256 },
            'ScottieDx': { width: 320, height: 256 },
            'Robot36': { width: 320, height: 240 },
            'Robot72': { width: 320, height: 240 },
            'Pd120': { width: 640, height: 496 }
        };
        return modes[mode] || { width: 320, height: 256 };
    }

    /**
     * 【新增】处理手动模式选择变化
     */
    handleModeSelectionChange() {
        if (!this.elements.manualModeSelect) return;

        const selectedMode = this.elements.manualModeSelect.value;
        this.log(`手动模式已选择: ${selectedMode}`, 'info');

        if (this.websocket && this.websocket.readyState === WebSocket.OPEN) {
            // 后端期望 'auto' 模式以 null 值的形式接收
            const command = {
                type: 'setMode',
                mode: selectedMode === 'auto' ? null : selectedMode
            };
            this.websocket.send(JSON.stringify(command));
            this.log(`已发送指令到服务器: ${JSON.stringify(command)}`, 'info');
        }
    }

    /**
     * 停止录音和解码
     */
    async stopRecording() {
        if (!this.isRecording) {
            return;
        }
        
        try {
            this.log('正在停止录音和解码...', 'info');
            
            // 发送停止信号到WebSocket
            if (this.websocket && this.websocket.readyState === WebSocket.OPEN) {
                // 关键修改：只发送停止命令，不再由客户端主动关闭连接
                // 服务器在收到此命令、完成最终校正和发送最终图像后，会自行关闭连接
                this.websocket.send(JSON.stringify({ type: 'stop' }));
                this.log('已发送停止请求到服务器', 'info');
            }
            
            // 断开音频处理
            if (this.audioWorklet) {
                this.audioWorklet.disconnect();
                this.audioWorklet = null;
            }
            
            // 停止媒体流
            if (this.mediaStream) {
                this.mediaStream.getTracks().forEach(track => track.stop());
                this.mediaStream = null;
            }
            
            // 关闭音频上下文
            if (this.audioContext) {
                await this.audioContext.close();
                this.audioContext = null;
            }
            
            // 更新状态
            this.isRecording = false;
            this.isDecoding = false;
            
            // 计算统计信息
            if (this.startTime) {
                const duration = (Date.now() - this.startTime) / 1000;
                this.elements.decodeTime.textContent = `${duration.toFixed(2)}s`;
                this.log(`解码完成，总耗时: ${duration.toFixed(2)}秒`, 'success');
            }
            
            // 更新UI
            this.updateUI();
            
            // 【新增】禁用并重置手动模式下拉菜单
            if (this.elements.manualModeSelect) {
                this.elements.manualModeSelect.disabled = true;
                this.elements.manualModeSelect.value = 'auto';
            }
            
            // 启用音频播放器
            this.enableAudioPlayer();
            
            this.log('录音和解码已停止', 'success');
            
        } catch (error) {
            this.log(`停止录音失败: ${error.message}`, 'error');
        }
    }

    /**
     * 启用音频播放器
     */
    enableAudioPlayer() {
        if (this.elements.audioPlayerContainer) {
            this.elements.audioPlayerContainer.style.display = 'block';
            
            // 设置音频源（添加时间戳避免缓存）
            const timestamp = Date.now();
            this.elements.audioPlayer.src = `/api/recording.wav?t=${timestamp}`;
            
            // 显示下载按钮
            if (this.elements.downloadBtn) {
                this.elements.downloadBtn.style.display = 'inline-block';
                this.elements.downloadBtn.href = `/api/recording.wav?t=${timestamp}`;
                }
                
            this.log('录音播放器已启用', 'info');
        }
    }

    /**
     * 显示解码的图像数据
     */
    async displayDecodedImage(imageData, width, height) {
        try {
            const canvas = this.elements.sstvCanvas;
            const ctx = canvas.getContext('2d');
            
            // 设置Canvas尺寸
            canvas.width = width;
            canvas.height = height;
            
            // 将图像数据转换为RGBA格式
            const rgbaData = new Uint8ClampedArray(width * height * 4);
            for (let i = 0; i < imageData.length; i += 3) {
                const rgbaIndex = (i / 3) * 4;
                rgbaData[rgbaIndex] = imageData[i] || 0;     // R
                rgbaData[rgbaIndex + 1] = imageData[i + 1] || 0; // G
                rgbaData[rgbaIndex + 2] = imageData[i + 2] || 0; // B
                rgbaData[rgbaIndex + 3] = 255;               // A
            }
            
            // 创建ImageData并绘制到Canvas
            const imgData = new ImageData(rgbaData, width, height);
            ctx.putImageData(imgData, 0, 0);
            
            this.log('图像显示完成', 'success');
            
        } catch (error) {
            this.log(`图像显示失败: ${error.message}`, 'error');
            throw error;
        }
    }

    /**
     * 重置解码器
     */
    async resetDecoder() {
        try {
            this.log('正在重置解码器...', 'info');
            
            // 先停止录音
            if (this.isRecording) {
                await this.stopRecording();
            }
            
            // 重置UI
            this.elements.decodedLines.textContent = '0/256';
            this.elements.decodeTime.textContent = '0.00s';
            this.elements.detectedMode.textContent = '未检测到';
            this.elements.decoderStatus.textContent = '未启动';
            this.elements.progressFill.style.width = '0%';
            this.elements.decodingProgress.textContent = '0%';
            this.elements.imageSize.textContent = '320x256';
            
            // 清空Canvas
            const canvas = this.elements.sstvCanvas;
            const ctx = canvas.getContext('2d');
            ctx.clearRect(0, 0, canvas.width, canvas.height);
            
            // 隐藏音频播放器
            if (this.elements.audioPlayerContainer) {
                this.elements.audioPlayerContainer.style.display = 'none';
            }
            if (this.elements.downloadBtn) {
                this.elements.downloadBtn.style.display = 'none';
            }
            
            if(this.elements.correctionBtn) {
                this.elements.correctionBtn.style.display = 'none';
                this.elements.correctionBtn.disabled = true;
                this.elements.correctionBtn.textContent = '全局校正';
            }
            
            // 重置文件选择
            if (this.elements.audioFile) {
                this.elements.audioFile.value = '';
                this.elements.fileName.textContent = '未选择文件';
            }
            
            // 重置状态
            this.startTime = null;

            // 【新增】重置手动模式下拉菜单
            if (this.elements.manualModeSelect) {
                this.elements.manualModeSelect.disabled = true;
                this.elements.manualModeSelect.value = 'auto';
            }
            
            // 更新UI
            this.updateUI();
            this.showCanvasOverlay();
            this.elements.saveImageBtn.disabled = true;
            
            this.log('解码器重置完成', 'success');
            
        } catch (error) {
            this.log(`重置解码器失败: ${error.message}`, 'error');
        }
    }

    /**
     * 保存图像
     */
    async saveImage() {
        try {
            const canvas = this.elements.sstvCanvas;
            const dataUrl = canvas.toDataURL('image/png');
            
            // 创建下载链接
            const link = document.createElement('a');
            link.href = dataUrl;
            link.download = `sstv_decoded_${new Date().toISOString().slice(0, 19).replace(/:/g, '-')}.png`;
            
            // 触发下载
            document.body.appendChild(link);
            link.click();
            document.body.removeChild(link);
            
            this.log('图像保存成功', 'success');
            
        } catch (error) {
            this.log(`保存图像失败: ${error.message}`, 'error');
        }
    }

    /**
     * 切换全屏模式
     */
    toggleFullscreen() {
        const canvasContainer = document.querySelector('.canvas-container');
        if (!canvasContainer) return;
        
        try {
            if (!document.fullscreenElement) {
                canvasContainer.requestFullscreen();
            } else {
                document.exitFullscreen();
            }
        } catch (error) {
            this.log(`全屏模式切换失败: ${error.message}`, 'error');
        }
    }

    /**
     * 更新UI状态
     */
    updateUI() {
        // 更新按钮状态
        if (this.elements.startBtn) {
            this.elements.startBtn.disabled = this.isRecording;
            this.elements.startBtn.textContent = this.isRecording ? '录音中...' : '开始录音解码';
        }
        
        if (this.elements.stopBtn) {
            this.elements.stopBtn.disabled = !this.isRecording;
        }
    }

    /**
     * 隐藏Canvas覆盖层
     */
    hideCanvasOverlay() {
        if (this.elements.canvasOverlay) {
            this.elements.canvasOverlay.style.display = 'none';
        }
    }

    /**
     * 显示Canvas覆盖层
     */
    showCanvasOverlay() {
        if (this.elements.canvasOverlay) {
            this.elements.canvasOverlay.style.display = 'flex';
        }
    }

    /**
     * 清空日志
     */
    clearLog() {
        if (this.elements.logMessages) {
            this.elements.logMessages.innerHTML = '';
        }
    }

    /**
     * 导出日志
     */
    exportLog() {
        try {
            const logContent = this.elements.logMessages?.textContent || '';
            const blob = new Blob([logContent], { type: 'text/plain' });
            const url = URL.createObjectURL(blob);
            
            const link = document.createElement('a');
            link.href = url;
            link.download = `sstv_decoder_log_${new Date().toISOString().slice(0, 19).replace(/:/g, '-')}.txt`;
            
            document.body.appendChild(link);
            link.click();
            document.body.removeChild(link);
            
            URL.revokeObjectURL(url);
            
            this.log('日志导出成功', 'success');
            
        } catch (error) {
            this.log(`导出日志失败: ${error.message}`, 'error');
        }
    }

    /**
     * 切换日志面板显示状态
     */
    toggleLogPanel() {
        const logContent = document.getElementById('logContent');
        const logToggle = document.getElementById('logToggle');
        
        if (logContent && logToggle) {
            const isVisible = logContent.style.display !== 'none';
            logContent.style.display = isVisible ? 'none' : 'block';
            logToggle.textContent = isVisible ? '▶' : '▼';
        }
    }

    /**
     * 记录日志消息
     */
    log(message, type = 'info') {
        const timestamp = new Date().toLocaleTimeString();
        const logMessage = `[${timestamp}] ${message}`;
        
        // 控制台输出
        switch (type) {
            case 'error':
                console.error(logMessage);
                break;
            case 'warn':
                console.warn(logMessage);
                break;
            case 'success':
                console.log(`✅ ${logMessage}`);
                break;
            default:
                console.log(logMessage);
        }
        
        // UI日志显示
        if (this.elements.logMessages) {
            const logContainer = document.getElementById('logMessagesContainer');
            const logElement = document.createElement('div');
            logElement.className = `log-message log-${type}`;
            logElement.textContent = logMessage;
            
            this.elements.logMessages.appendChild(logElement);
            
            // 【滚动修正】滚动外层容器
            const autoScroll = document.getElementById('autoScroll');
            if (autoScroll?.checked && logContainer) {
                logContainer.scrollTop = logContainer.scrollHeight;
            }
            
            // 限制日志数量
            const maxLogs = 1000;
            while (this.elements.logMessages.children.length > maxLogs) {
                this.elements.logMessages.removeChild(this.elements.logMessages.firstChild);
            }
        }
    }

    /**
     * 从PNG数据显示解码的图像
     */
    async displayDecodedImageFromPng(pngData, width, height) {
        try {
            // 将字节数组转换为Blob
            const blob = new Blob([new Uint8Array(pngData)], { type: 'image/png' });
            const imageUrl = URL.createObjectURL(blob);
            
            // 创建Image对象来加载PNG
            const img = new Image();
            
            return new Promise((resolve, reject) => {
                img.onload = () => {
                    const canvas = this.elements.sstvCanvas;
                    const ctx = canvas.getContext('2d');
                    
                    // 设置Canvas尺寸
                    canvas.width = width;
                    canvas.height = height;
                
                    // 绘制图像到Canvas
                    ctx.drawImage(img, 0, 0, width, height);
                    
                    // 清理临时URL
                    URL.revokeObjectURL(imageUrl);
                    
                    this.log('图像显示完成', 'success');
                    resolve();
                };
                
                img.onerror = () => {
                    URL.revokeObjectURL(imageUrl);
                    reject(new Error('图像加载失败'));
                };
                
                img.src = imageUrl;
            });
                    
        } catch (error) {
            this.log(`图像显示失败: ${error.message}`, 'error');
            throw error;
        }
    }

    /**
     * 【新增】显示完整的最终图像
     */
    displayFullImage(rgbData, width, height) {
        try {
            const canvas = this.elements.sstvCanvas;
            if (!canvas) return;
            const ctx = canvas.getContext('2d');

            // 确保canvas尺寸正确
            canvas.width = width;
            canvas.height = height;

            // 创建图像数据
            const imageData = ctx.createImageData(width, height);
            const targetData = imageData.data;
            const sourceData = new Uint8Array(rgbData);

            let j = 0; // sourceData的索引
            for (let i = 0; i < targetData.length; i += 4) {
                if (j + 2 < sourceData.length) {
                    targetData[i]     = sourceData[j];     // R
                    targetData[i + 1] = sourceData[j + 1]; // G
                    targetData[i + 2] = sourceData[j + 2]; // B
                    targetData[i + 3] = 255;               // A
                    j += 3;
                }
            }

            // 在Canvas上绘制完整图像
            ctx.putImageData(imageData, 0, 0);
            this.log('✅ 最终校正图像已成功绘制', 'success');

        } catch (error) {
            this.log(`绘制最终图像失败: ${error.message}`, 'error');
            console.error('displayFullImage error:', error);
        }
    }

    /**
     * 【新增】发送全局校正指令
     */
    runGlobalCorrection() {
        if (this.websocket && this.websocket.readyState === WebSocket.OPEN) {
            this.log('发送全局校正指令到服务器...', 'info');
            this.websocket.send(JSON.stringify({ type: 'runCorrection' }));

            if (this.elements.correctionBtn) {
                this.elements.correctionBtn.disabled = true;
                this.elements.correctionBtn.textContent = '校正中...';
            }
            this.elements.decoderStatus.textContent = '正在全局校正...';
        } else {
            this.log('无法发送校正指令：WebSocket未连接', 'error');
        }
    }
}

// 页面加载完成后初始化应用
document.addEventListener('DOMContentLoaded', async () => {
    const app = new SstvWebApp();
    await app.initialize();
    
    // 将应用实例暴露到全局，方便调试
    window.sstvApp = app;
});

function updateProgress(current, total, bufferInfo) {
    const progressText = document.getElementById('progressText');
    const progressBar = document.getElementById('progressBar');
    const bufferUsageText = document.getElementById('bufferUsageText');

    if (total > 0) {
        const percentage = total > 0 ? (current / total) * 100 : 0;
        progressText.textContent = `行 ${current}/${total} (${percentage.toFixed(1)}%)`;
        progressBar.style.width = `${percentage}%`;
    }

    if (bufferInfo) {
        bufferUsageText.textContent = bufferInfo;
    }
} 