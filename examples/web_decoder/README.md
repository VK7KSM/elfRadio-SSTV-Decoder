# SSTV解码器 - 网页版

基于 WebAssembly 和 Rust 技术开发的高性能 SSTV（慢扫描电视）解码器网页应用。

## ✨ 特性

- 🎵 **实时音频解码**: 支持麦克风录音实时解码
- 📁 **文件解码**: 支持 WAV、MP3 等音频文件解码
- 🎯 **多模式支持**: 自动识别 Martin M1/M2、Scottie S1/S2/DX、Robot36/72、PD120 等主流SSTV模式
- 🖼️ **实时显示**: 逐行解码并实时显示图像
- 💾 **图像保存**: 支持将解码结果保存为PNG图像
- 📱 **响应式设计**: 支持桌面和移动设备
- 🌐 **无需安装**: 纯网页应用，无需安装任何软件

## 🛠️ 技术栈

- **前端**: HTML5, CSS3, JavaScript (ES6+)
- **后端处理**: Rust + WebAssembly (WASM)
- **音频处理**: Web Audio API
- **图像渲染**: Canvas 2D API
- **构建工具**: wasm-pack, cargo

## 🚀 快速开始

### 环境要求

- Rust 1.70+ 
- wasm-pack 0.12+
- Python 3.6+ (用于开发服务器)
- 现代浏览器 (Chrome 70+, Firefox 79+, Safari 14+)

### 构建步骤

1. **克隆项目**
   ```bash
   # 如果你在主项目中
   cd examples/web_decoder
   ```

2. **安装 Rust 和 wasm-pack**
   ```bash
   # 安装 Rust (如果尚未安装)
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   
   # 安装 wasm-pack
   curl https://rustwasm.github.io/wasm-pack/installer/init.sh -sSf | sh
   ```

3. **构建项目**
   ```bash
   # 运行构建脚本
   chmod +x build.sh
   ./build.sh
   ```

4. **启动开发服务器**
   ```bash
   # 使用内置的 Python 服务器
   cd web
   python3 serve.py
   
   # 或者使用 npm 脚本
   npm run serve
   ```

5. **访问应用**
   
   打开浏览器访问 `http://localhost:8000`

## 📖 使用指南

### 实时录音解码

1. 点击 "开始录音解码" 按钮
2. 允许浏览器访问麦克风权限
3. 播放 SSTV 音频信号
4. 等待自动检测和解码
5. 查看实时解码的图像

### 文件解码

1. 点击 "选择音频文件解码" 按钮
2. 选择 WAV、MP3 等音频文件
3. 等待自动处理和解码
4. 查看解码结果

### 设置调整

- **采样率**: 建议使用 16kHz 以获得最佳性能
- **缓冲区大小**: 根据系统性能调整
- **调试模式**: 启用后显示详细的性能信息

## 🎯 支持的 SSTV 模式

| 模式 | VIS码 | 图像尺寸 | 传输时间 | 支持状态 |
|------|-------|----------|----------|----------|
| Martin M1 | 44 | 320×256 | ~115s | ✅ 完全支持 |
| Martin M2 | 40 | 320×256 | ~58s | ✅ 完全支持 |
| Scottie S1 | 60 | 320×256 | ~110s | ✅ 完全支持 |
| Scottie S2 | 56 | 320×256 | ~71s | ✅ 完全支持 |
| Scottie DX | 76 | 320×256 | ~270s | ✅ 完全支持 |
| Robot 36 | 8 | 320×240 | ~36s | ✅ 完全支持 |
| Robot 72 | 12 | 320×240 | ~72s | ✅ 完全支持 |
| PD 120 | 95 | 640×496 | ~120s | ✅ 完全支持 |

## 🔧 开发说明

### 项目结构 

examples/web_decoder/
├── src/
│ └── lib.rs # WASM 绑定实现
├── web/
│ ├── index.html # 主页面
│ ├── app.js # JavaScript 应用逻辑
│ ├── styles.css # 样式文件
│ ├── pkg/ # WASM 编译输出 (构建后生成)
│ └── serve.py # 开发服务器
├── Cargo.toml # Rust 项目配置
├── build.sh # 构建脚本
├── package.json # npm 脚本配置
└── README.md # 本文档

### 构建流程

1. `wasm-pack` 将 Rust 代码编译为 WebAssembly
2. 生成 JavaScript 绑定和 TypeScript 类型定义
3. 复制编译结果到 `web/pkg/` 目录
4. Python 服务器提供正确的 MIME 类型支持

### 自定义开发

```javascript
// 创建解码器实例
const decoder = new SstvWebDecoder();

// 初始化 Canvas
await decoder.init_canvas('sstvCanvas');

// 启动解码
await decoder.start_decoding();

// 处理音频数据
decoder.process_audio_data(audioData);

// 获取状态
const status = decoder.get_status();
const progress = decoder.get_progress();
```

## 🐛 故障排除

### 常见问题

1. **WASM 加载失败**
   - 确保使用 HTTP/HTTPS 协议访问 (不是 file://)
   - 检查服务器是否正确设置了 WASM MIME 类型

2. **麦克风权限被拒绝**
   - 检查浏览器权限设置
   - 确保使用 HTTPS 或 localhost

3. **解码性能问题**
   - 降低采样率到 16kHz
   - 减小缓冲区大小
   - 关闭其他占用CPU的应用

4. **音频文件解码失败**
   - 确保文件格式受支持 (WAV, MP3)
   - 检查文件是否包含有效的 SSTV 信号

### 调试技巧

- 启用调试模式查看详细信息
- 使用浏览器开发者工具查看控制台输出
- 检查网络面板确保 WASM 文件正确加载

## 🤝 贡献指南

欢迎提交 Bug 报告、功能请求和代码贡献！

1. Fork 项目
2. 创建功能分支
3. 提交更改
4. 发起 Pull Request

## 📄 许可证

本项目基于 MIT 许可证开源 - 查看 [LICENSE](../../LICENSE) 文件了解详情。

## 🙏 致谢

- 感谢 SSTV 社区的技术分享
- 感谢 Rust 和 WebAssembly 社区
- 感谢所有贡献者和测试用户

## 📞 联系方式

- 项目主页: https://github.com/elfradio/elfRadio-SSTV-Decoder
- 问题反馈: GitHub Issues
- 作者: elfRadio VK7KSM

---

🎉 **享受 SSTV 解码的乐趣！**

