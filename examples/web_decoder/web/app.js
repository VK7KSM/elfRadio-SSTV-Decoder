/**
 * SSTV解码器网页应用主类
 * 
 * 负责协调WASM解码器、音频处理、UI更新等功能
 */
export class SstvWebApp {
    constructor(SstvWebDecoder) {
        // 核心组件
        this.SstvWebDecoder = SstvWebDecoder; // 存储WASM解码器类
        this.decoder = null;
        this.audioContext = null;
        this.mediaStream = null;
        this.audioWorklet = null;
        this.fileReader = null;
        this.eventPollInterval = null; // 1. 添加轮询器ID
        
        // 状态管理
        this.isRecording = false;
        this.isDecoding = false;
        this.startTime = null;
        this.decodedLines = 0;
        this.lastUIUpdate = 0;
        
        // UI元素引用
        this.elements = {};
        
        // 设置
        this.config = {
            sampleRate: 16000,
            bufferSize: 32768,
            enableDebug: false
        };
        
        // 音频缓冲
        this.audioChunks = [];
        
        // 性能监控
        this.performanceMetrics = {
            audioProcessingTime: 0,
            wasmCallTime: 0,
            uiUpdateTime: 0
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
            
            // 创建WASM解码器（保留流式解码器用于实时录音）
            this.decoder = new this.SstvWebDecoder();
            await this.decoder.init_canvas('sstvCanvas');
            
            // 绑定事件处理器
            this.bindEventHandlers();
            
            // 初始化音频上下文
            await this.initializeAudioContext();
            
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
            'saveImageBtn', 'fullscreenBtn', 'clearLogBtn', 'exportLogBtn',
            'decoderStatus', 'detectedMode', 'decodingProgress', 'bufferUsage',
            'progressFill', 'imageSize', 'decodedLines', 'decodeTime',
            'sampleRate', 'bufferSize', 'enableDebug', 'autoScroll',
            'logMessages', 'canvasOverlay', 'logHeader'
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
        
        // 文件选择
        this.elements.audioFile?.addEventListener('change', (e) => this.handleFileSelection(e));
        
        // 图像控制
        this.elements.saveImageBtn?.addEventListener('click', () => this.saveImage());
        this.elements.fullscreenBtn?.addEventListener('click', () => this.toggleFullscreen());
        
        // 日志控制
        this.elements.clearLogBtn?.addEventListener('click', () => this.clearLog());
        this.elements.exportLogBtn?.addEventListener('click', () => this.exportLog());
        this.elements.logHeader?.addEventListener('click', () => this.toggleLogPanel());

        // 设置变化
        this.elements.sampleRate?.addEventListener('change', (e) => {
            this.config.sampleRate = parseInt(e.target.value);
            this.log(`采样率设置为: ${this.config.sampleRate} Hz`, 'info');
        });
        
        this.elements.bufferSize?.addEventListener('change', (e) => {
            this.config.bufferSize = parseInt(e.target.value);
            this.log(`缓冲区大小设置为: ${this.config.bufferSize} 样本`, 'info');
        });
        
        this.elements.enableDebug?.addEventListener('change', (e) => {
            this.config.enableDebug = e.target.checked;
            this.log(`调试模式: ${this.config.enableDebug ? '启用' : '禁用'}`, 'info');
        });
        
        // 键盘快捷键
        document.addEventListener('keydown', (e) => this.handleKeyboard(e));
        
        // 窗口事件
        window.addEventListener('beforeunload', (e) => this.handlePageUnload(e));
        
        // 全屏事件
        document.addEventListener('fullscreenchange', () => this.handleFullscreenChange());
    }

    /**
     * 初始化音频上下文
     */
    async initializeAudioContext() {
        try {
            // 创建AudioContext
            const AudioContextClass = window.AudioContext || window.webkitAudioContext;
            this.audioContext = new AudioContextClass({
                sampleRate: this.config.sampleRate
            });
            
            this.log(`音频上下文初始化完成，采样率: ${this.audioContext.sampleRate} Hz`, 'info');
            
        } catch (error) {
            this.log(`音频上下文初始化失败: ${error.message}`, 'error');
            throw error;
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
            
            // 恢复音频上下文
            if (this.audioContext.state === 'suspended') {
                await this.audioContext.resume();
            }
            
            // 创建音频处理节点
            await this.setupAudioProcessing();
            
            // 启动WASM解码器
            await this.decoder.start_decoding();
            
            // 更新状态
            this.isRecording = true;
            this.isDecoding = true;
            this.startTime = Date.now();
            this.decodedLines = 0;
            
            // 2. 启动事件轮询
            if (this.eventPollInterval) clearInterval(this.eventPollInterval);
            this.eventPollInterval = setInterval(() => this.pollEvents(), 50);

            // 更新UI
            this.updateUI();
            this.hideCanvasOverlay();
            
            this.log('录音和解码已启动', 'success');
            
        } catch (error) {
            // 3. 修复错误日志记录
            this.log(`启动录音失败: ${error}`, 'error');
            console.error('录音启动错误:', error);
        }
    }

    /**
     * 设置音频处理管道
     */
    async setupAudioProcessing() {
        try {
            // 创建媒体流源
            const source = this.audioContext.createMediaStreamSource(this.mediaStream);
            
            // 使用ScriptProcessorNode处理音频（AudioWorklet的兼容性替代）
            const bufferSize = 4096; // 固定缓冲区大小
            const processor = this.audioContext.createScriptProcessor(bufferSize, 1, 1);
            
            processor.onaudioprocess = (event) => {
                const performanceStart = performance.now();
                
                const inputBuffer = event.inputBuffer;
                const inputData = inputBuffer.getChannelData(0);
                
                // 将音频数据发送到WASM解码器
                this.processAudioChunk(inputData);
                
                // 更新性能指标
                this.performanceMetrics.audioProcessingTime = performance.now() - performanceStart;
            };
            
            // 连接音频节点
            source.connect(processor);
            processor.connect(this.audioContext.destination);
            
            // 保存引用
            this.audioWorklet = processor;
            
            this.log('音频处理管道设置完成', 'info');
            
        } catch (error) {
            this.log(`音频处理设置失败: ${error.message}`, 'error');
            throw error;
        }
    }

    /**
     * 处理音频数据块
     */
    processAudioChunk(audioData) {
        if (!this.isDecoding || !this.decoder) {
            return;
        }
        
        try {
            const wasmStart = performance.now();
            
            // 发送到WASM解码器
            this.decoder.process_audio_data(audioData);
            
            this.performanceMetrics.wasmCallTime = performance.now() - wasmStart;
            
            // 更新UI（节流更新）
            if (Date.now() - this.lastUIUpdate > 100) { // 每100ms更新一次
                this.updateDecodingStatus();
                this.lastUIUpdate = Date.now();
            }
            
        } catch (error) {
            this.log(`音频处理错误: ${error}`, 'error');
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
            
            // 4. 停止事件轮询
            if (this.eventPollInterval) {
                clearInterval(this.eventPollInterval);
                this.eventPollInterval = null;
            }
            
            // 断开音频处理
            if (this.audioWorklet) {
                this.audioWorklet.disconnect();
                this.audioWorklet = null;
            }
            
            // 停止WASM解码器
            if (this.decoder) {
                await this.decoder.stop_decoding();
            }
            
            // 更新状态
            this.isRecording = false;
            this.isDecoding = false;
            
            // 计算统计信息
            if (this.startTime) {
                const duration = (Date.now() - this.startTime) / 1000;
                this.log(`解码完成，总耗时: ${duration.toFixed(2)}秒`, 'success');
            }
            
            // 更新UI
            this.updateUI();
            
            // 启用保存按钮（如果有图像）
            if (this.decodedLines > 0) {
                this.elements.saveImageBtn.disabled = false;
            }
            
            this.log('录音和解码已停止', 'success');
            
        } catch (error) {
            this.log(`停止录音失败: ${error}`, 'error');
            console.error('停止录音错误:', error);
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
            
            // 重置WASM解码器
            if (this.decoder) {
                await this.decoder.reset();
            }
            
            // 重置状态
            this.decodedLines = 0;
            this.startTime = null;
            
            // 重置UI
            this.updateUI();
            this.showCanvasOverlay();
            this.elements.saveImageBtn.disabled = true;
            
            this.log('解码器重置完成', 'success');
            
        } catch (error) {
            this.log(`重置解码器失败: ${error}`, 'error');
        }
    }

    /**
     * 处理文件选择 - 修改为使用文件解码API
     */
    async handleFileSelection(event) {
        const file = event.target.files[0];
        if (!file) {
            return;
        }
        
        this.log(`选择文件: ${file.name} (${(file.size / 1024 / 1024).toFixed(2)} MB)`, 'info');
        this.elements.fileName.textContent = file.name;
        
        try {
            // 检查文件类型支持
            if (!this.decoder.check_file_support(file.name)) {
                throw new Error('不支持的文件格式，请选择WAV、MP3、OGG或FLAC文件');
            }
            
            // 读取文件为ArrayBuffer
            const arrayBuffer = await this.readFileAsArrayBuffer(file);
            
            // 解码音频文件
            await this.decodeAudioFileWithFileAPI(arrayBuffer, file.name);
            
        } catch (error) {
            this.log(`文件处理失败: ${error}`, 'error');
        }
    }

    /**
     * 使用文件解码API解码音频文件
     */
    async decodeAudioFileWithFileAPI(arrayBuffer, fileName) {
        try {
            this.log(`开始解码音频文件: ${fileName}`, 'info');
            this.hideCanvasOverlay();
            this.startTime = Date.now();
            
            // 显示处理进度
            this.elements.decoderStatus.textContent = '正在解码文件...';
            this.elements.progressFill.style.width = '50%';
            
            // 转换为Uint8Array
            const audioData = new Uint8Array(arrayBuffer);
            this.log(`文件数据大小: ${audioData.length} 字节`, 'info');
            
            // 调用WASM文件解码API
            const resultJson = this.decoder.decode_audio_file(audioData, fileName);
            const result = JSON.parse(resultJson);
            
            if (result.success) {
                this.log(`解码成功: ${result.mode}, 图像尺寸: ${result.image_width}x${result.image_height}`, 'success');
            
                // 更新图像尺寸
                this.image_width = result.image_width;
                this.image_height = result.image_height;
                
                // 重新初始化Canvas
                if (this.elements.sstvCanvas) {
                    this.elements.sstvCanvas.width = this.image_width;
                    this.elements.sstvCanvas.height = this.image_height;
                }
                
                // 显示解码结果
                await this.displayDecodedImage(result.image_data, result.image_width, result.image_height);
                
                // 更新UI状态
                this.elements.detectedMode.textContent = result.mode;
                this.elements.decoderStatus.textContent = '解码完成';
                this.elements.progressFill.style.width = '100%';
                this.elements.imageSize.textContent = `${result.image_width}x${result.image_height}`;
                
                // 计算解码时间
                if (this.startTime) {
                    const elapsed = (Date.now() - this.startTime) / 1000;
                    this.elements.decodeTime.textContent = `${elapsed.toFixed(2)}s`;
                }
                
                // 启用保存按钮
                if (this.elements.saveImageBtn) {
                    this.elements.saveImageBtn.disabled = false;
                }
                
                this.log('文件解码完成', 'success');
                
            } else {
                throw new Error(result.error || '解码失败');
            }
            
        } catch (error) {
            this.log(`文件解码失败: ${error}`, 'error');
            this.elements.decoderStatus.textContent = '解码失败';
            this.elements.progressFill.style.width = '0%';
            this.showCanvasOverlay();
            throw error;
        }
    }

    /**
     * 显示解码的图像数据
     */
    async displayDecodedImage(imageData, width, height) {
        try {
            const canvas = this.elements.sstvCanvas;
            const ctx = canvas.getContext('2d');
            
            // 确保Canvas尺寸正确
            canvas.width = width;
            canvas.height = height;
            
            // 将图像数据转换为RGBA格式
            const rgbaData = new Uint8ClampedArray(width * height * 4);
            for (let i = 0; i < imageData.length; i += 3) {
                const rgbaIndex = (i / 3) * 4;
                rgbaData[rgbaIndex] = imageData[i];     // R
                rgbaData[rgbaIndex + 1] = imageData[i + 1]; // G
                rgbaData[rgbaIndex + 2] = imageData[i + 2]; // B
                rgbaData[rgbaIndex + 3] = 255;          // A
            }
            
            // 创建ImageData并绘制到Canvas
            const imgData = new ImageData(rgbaData, width, height);
            ctx.putImageData(imgData, 0, 0);
            
            this.log('图像显示完成', 'success');
            
        } catch (error) {
            this.log(`图像显示失败: ${error}`, 'error');
            throw error;
        }
    }

    /**
     * 读取文件为ArrayBuffer
     */
    readFileAsArrayBuffer(file) {
        return new Promise((resolve, reject) => {
            const reader = new FileReader();
            reader.onload = () => resolve(reader.result);
            reader.onerror = () => reject(new Error('文件读取失败'));
            reader.readAsArrayBuffer(file);
        });
    }

    /**
     * 更新解码状态
     */
    updateDecodingStatus() {
        if (!this.decoder) return;
        
        try {
            const uiStart = performance.now();
            
            // 获取解码器状态
            const stats = JSON.parse(this.decoder.get_statistics());
            
            // 更新UI元素
            if (this.elements.decoderStatus) {
                this.elements.decoderStatus.textContent = stats.status;
            }
            
            if (this.elements.detectedMode) {
                this.elements.detectedMode.textContent = stats.current_mode;
            }
            
            if (this.elements.decodingProgress) {
                this.elements.decodingProgress.textContent = `${(stats.progress * 100).toFixed(1)}%`;
            }
            
            if (this.elements.bufferUsage) {
                this.elements.bufferUsage.textContent = `${(stats.buffer_usage * 100).toFixed(1)}%`;
            }
            
            if (this.elements.progressFill) {
                this.elements.progressFill.style.width = `${stats.progress * 100}%`;
            }
            
            // 更新解码时间
            if (this.startTime && this.elements.decodeTime) {
                const elapsed = (Date.now() - this.startTime) / 1000;
                this.elements.decodeTime.textContent = `${elapsed.toFixed(2)}s`;
            }
            
            this.performanceMetrics.uiUpdateTime = performance.now() - uiStart;
            
            // 调试模式下显示性能信息
            if (this.config.enableDebug) {
                this.logPerformanceMetrics();
            }
            
        } catch (error) {
            console.warn('更新UI状态失败:', error);
        }
    }

    /**
     * 更新文件处理进度
     */
    updateFileProcessingProgress(progress) {
        if (this.elements.progressFill) {
            this.elements.progressFill.style.width = `${progress * 100}%`;
        }
        
        if (this.elements.decodingProgress) {
            this.elements.decodingProgress.textContent = `${(progress * 100).toFixed(1)}%`;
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
        
        // 更新状态指示器
        if (this.elements.decoderStatus) {
            this.elements.decoderStatus.textContent = this.isDecoding ? '解码中' : '空闲';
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
     * 保存图像
     */
    async saveImage() {
        try {
            if (!this.decoder) {
                throw new Error('解码器未初始化');
            }
            
            // 获取图像数据URL
            const dataUrl = await this.decoder.export_image_blob();
            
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
            this.log(`保存图像失败: ${error}`, 'error');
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
            this.log(`全屏模式切换失败: ${error}`, 'error');
        }
    }

    /**
     * 处理全屏状态变化
     */
    handleFullscreenChange() {
        const isFullscreen = !!document.fullscreenElement;
        if (this.elements.fullscreenBtn) {
            this.elements.fullscreenBtn.innerHTML = isFullscreen 
                ? '<span class="btn-icon">🔍</span> 退出全屏'
                : '<span class="btn-icon">🔍</span> 全屏查看';
        }
    }

    /**
     * 处理键盘事件
     */
    handleKeyboard(event) {
        // 快捷键处理
        if (event.ctrlKey || event.metaKey) {
            switch (event.key) {
                case 's':
                    event.preventDefault();
                    if (!this.elements.saveImageBtn.disabled) {
                        this.saveImage();
                    }
                    break;
                case 'r':
                    event.preventDefault();
                    this.resetDecoder();
                    break;
            }
        }
        
        // 功能键处理
        switch (event.key) {
            case 'F11':
                event.preventDefault();
                this.toggleFullscreen();
                break;
            case 'Escape':
                if (document.fullscreenElement) {
                    document.exitFullscreen();
                }
                break;
        }
    }

    /**
     * 处理页面卸载
     */
    handlePageUnload(event) {
        if (this.isRecording) {
            event.preventDefault();
            event.returnValue = '正在进行SSTV解码，确定要离开吗？';
            return event.returnValue;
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
            const logElement = document.createElement('div');
            logElement.className = `log-message log-${type}`;
            logElement.textContent = logMessage;
            
            this.elements.logMessages.appendChild(logElement);
            
            // 自动滚动
            if (this.elements.autoScroll?.checked) {
                logElement.scrollIntoView({ behavior: 'smooth' });
            }
            
            // 限制日志数量
            const maxLogs = 1000;
            while (this.elements.logMessages.children.length > maxLogs) {
                this.elements.logMessages.removeChild(this.elements.logMessages.firstChild);
            }
        }
    }

    /**
     * 记录性能指标
     */
    logPerformanceMetrics() {
        const metrics = this.performanceMetrics;
        if (metrics.audioProcessingTime > 0) {
            console.log(`性能指标 - 音频处理: ${metrics.audioProcessingTime.toFixed(2)}ms, WASM调用: ${metrics.wasmCallTime.toFixed(2)}ms, UI更新: ${metrics.uiUpdateTime.toFixed(2)}ms`);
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
     * 事件轮询和处理函数
     */
    pollEvents() {
        if (!this.isDecoding || !this.decoder) return;
        
        try {
            const eventsJson = this.decoder.drain_events();
            if (eventsJson && eventsJson !== "[]") {
                const events = JSON.parse(eventsJson);
                if (Array.isArray(events) && events.length > 0) {
                    events.forEach(event => this.handleEvent(event));
                }
            }
        } catch (e) {
            console.error("事件轮询出错:", e);
        }
    }

    handleEvent(event) {
        try {
            if (event.type === "lineDecoded" && event.line_num !== undefined && event.rgb_data) {
                // 转换RGB数据为Uint8Array
                const rgbArray = new Uint8Array(event.rgb_data);
                
                // === 修改开始：优化Canvas更新逻辑 ===
                try {
                    // 调用WASM的Canvas更新函数
                    this.decoder.update_canvas_line(event.line_num, rgbArray);
                    
                    // 更新解码行数显示
                    if (this.elements.decodedLines) {
                        this.elements.decodedLines.textContent = `${event.line_num + 1}`;
                    }
                    
                    // 减少日志频率，仅每10行记录一次
                    if (event.line_num % 10 === 0) {
                        this.log(`已解码第 ${event.line_num + 1} 行`, 'info');
                    }
                    
                    // 更新总解码行数
                    this.decodedLines = Math.max(this.decodedLines, event.line_num + 1);
                    
                } catch (canvasError) {
                    console.error("Canvas更新失败:", canvasError);
                    this.log(`Canvas更新失败: ${canvasError}`, 'error');
                }
                // === 修改结束 ===
                    
            } else if (event.type === "statusUpdate" && event.status) {
                // 更新状态显示
                if (this.elements.decoderStatus) {
                    this.elements.decoderStatus.textContent = event.status;
                }
                
                // === 修改开始：改进模式检测显示 ===
                // 检查模式检测的多种格式
                const modePatterns = [
                    /检测到SSTV模式: (.+)/,
                    /检测到模式: (.+)/,
                    /Mode detected: (.+)/
                ];
                
                for (const pattern of modePatterns) {
                    const match = event.status.match(pattern);
                    if (match) {
                        const mode = match[1];
                        if (this.elements.detectedMode) {
                            this.elements.detectedMode.textContent = mode;
                        }
                        this.log(`检测到SSTV模式: ${mode}`, 'success');
                        break;
                    }
                }
                
                // 检查解码完成
                if (event.status.includes('解码完成') || event.status.includes('DecodingComplete')) {
                    this.log('SSTV解码完成！', 'success');
                    if (this.elements.saveImageBtn) {
                        this.elements.saveImageBtn.disabled = false;
                    }
                }
                // === 修改结束 ===
                
                this.log(`状态更新: ${event.status}`, 'info');
            }
        } catch (e) {
            console.error("事件处理失败:", e);
            this.log(`事件处理失败: ${e}`, 'error');
        }
    }
} 