#!/bin/bash

# SSTV Web Decoder 构建脚本
# 使用 wasm-pack 编译 Rust 代码为 WebAssembly

set -e

echo "正在构建SSTV网页解码器项目..."

# 检查wasm-pack是否安装
if ! command -v wasm-pack &> /dev/null; then
    echo "错误: 未找到wasm-pack，请先安装: cargo install wasm-pack"
    exit 1
fi

# 构建WASM模块
echo "正在编译WASM模块..."
wasm-pack build --target web --out-dir pkg --out-name sstv_web_decoder

# 复制文件到web目录
echo "正在复制文件..."
mkdir -p web/pkg
cp -r pkg/* web/pkg/

echo "构建完成！"
echo "运行: cd web && python3 -m http.server 8000"
echo "然后在浏览器中访问: http://localhost:8000"

# 创建简单的开发服务器脚本
cat > web/serve.py << 'EOF'
#!/usr/bin/env python3
"""
简单的开发服务器，支持 WASM 文件的正确 MIME 类型
"""
import http.server
import socketserver
import mimetypes

# 添加 WASM MIME 类型
mimetypes.add_type('application/wasm', '.wasm')

class WASMHandler(http.server.SimpleHTTPRequestHandler):
    def end_headers(self):
        # 添加 CORS 头部以支持本地开发
        self.send_header('Cross-Origin-Embedder-Policy', 'require-corp')
        self.send_header('Cross-Origin-Opener-Policy', 'same-origin')
        super().end_headers()

PORT = 8000

with socketserver.TCPServer(("", PORT), WASMHandler) as httpd:
    print(f"🌐 开发服务器启动在 http://localhost:{PORT}")
    print("📝 打开浏览器访问上述地址查看 SSTV 解码器")
    print("⏹️  按 Ctrl+C 停止服务器")
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        print("\n🛑 服务器已停止")
EOF

chmod +x web/serve.py

# 创建 package.json 用于 npm 脚本
cat > package.json << 'EOF'
{
  "name": "sstv-web-decoder",
  "version": "0.1.0",
  "description": "SSTV解码器网页版",
  "scripts": {
    "build": "./build.sh",
    "serve": "cd web && python3 serve.py",
    "dev": "npm run build && npm run serve",
    "clean": "rm -rf pkg/ web/pkg/"
  },
  "keywords": ["sstv", "webassembly", "rust", "audio", "decoder"],
  "author": "elfRadio VK7KSM",
  "license": "MIT"
}
EOF

echo "✅ 构建完成！"
echo ""
echo "🎯 使用方法:"
echo "  1. 运行开发服务器: npm run serve 或 cd web && python3 serve.py"
echo "  2. 打开浏览器访问: http://localhost:8000"
echo "  3. 重新构建: npm run build 或 ./build.sh"
echo ""
echo "📝 注意事项:"
echo "  - 需要使用支持 WebAssembly 的现代浏览器"
echo "  - 需要 HTTPS 或 localhost 才能访问麦克风"
echo "  - 建议使用 Chrome/Firefox 等主流浏览器"
echo ""
echo "🎉 准备就绪！开始体验 SSTV 网页解码器吧！" 