@echo off
setlocal enabledelayedexpansion

echo 🚀 开始构建 SSTV Web Decoder (Windows)...

REM 检查 Rust 是否安装
where cargo >nul 2>nul
if %errorlevel% neq 0 (
    echo ❌ 错误: Rust/Cargo 未安装或不在 PATH 中
    echo 请访问 https://rustup.rs/ 安装 Rust
    pause
    exit /b 1
)

REM 检查 wasm-pack 是否安装
where wasm-pack >nul 2>nul
if %errorlevel% neq 0 (
    echo 🔧 wasm-pack 未安装，正在安装...
    cargo install wasm-pack
    if !errorlevel! neq 0 (
        echo ❌ wasm-pack 安装失败
        pause
        exit /b 1
    )
)

echo 🔍 检查构建工具...
echo ✅ Rust/Cargo: 已安装
echo ✅ wasm-pack: 已安装

REM 获取当前目录
set SCRIPT_DIR=%~dp0
cd /d "%SCRIPT_DIR%"

echo 📁 当前目录: %SCRIPT_DIR%

REM 清理之前的构建
echo 🧹 清理之前的构建...
if exist pkg rmdir /s /q pkg
if exist web\pkg rmdir /s /q web\pkg

REM 使用 wasm-pack 构建
echo 🔨 编译 Rust 代码为 WebAssembly...
wasm-pack build --target web --out-dir pkg --out-name sstv_web_decoder

if %errorlevel% neq 0 (
    echo ❌ WebAssembly 编译失败
    pause
    exit /b 1
)

REM 将编译结果复制到 web 目录
echo �� 复制构建结果到 web 目录...
if not exist "web\pkg" mkdir "web\pkg"
xcopy /Y "pkg\*" "web\pkg\"

REM 创建 Python 服务器脚本
echo 🌐 创建开发服务器脚本...
(
echo #!/usr/bin/env python3
echo """
echo 简单的开发服务器，支持 WASM 文件的正确 MIME 类型
echo """
echo import http.server
echo import socketserver
echo import mimetypes
echo import os
echo.
echo # 添加 WASM MIME 类型
echo mimetypes.add_type('application/wasm', '.wasm'^)
echo.
echo class WASMHandler(http.server.SimpleHTTPRequestHandler^):
echo     def end_headers(self^):
echo         # 添加 CORS 头部以支持本地开发
echo         self.send_header('Cross-Origin-Embedder-Policy', 'require-corp'^)
echo         self.send_header('Cross-Origin-Opener-Policy', 'same-origin'^)
echo         super(^).end_headers(^)
echo.
echo PORT = 8000
echo.
echo if __name__ == '__main__':
echo     os.chdir(os.path.dirname(os.path.abspath(__file__^)^)^)
echo     with socketserver.TCPServer(("", PORT^), WASMHandler^) as httpd:
echo         print(f"🌐 开发服务器启动在 http://localhost:{PORT}"^)
echo         print("📝 打开浏览器访问上述地址查看 SSTV 解码器"^)
echo         print("⏹️  按 Ctrl+C 停止服务器"^)
echo         try:
echo             httpd.serve_forever(^)
echo         except KeyboardInterrupt:
echo             print("\\n🛑 服务器已停止"^)
) > web\serve.py

echo ✅ 构建完成！
echo.
echo 🎯 使用方法:
echo   1. 运行开发服务器: 
echo      方法一: npm run serve:http
echo      方法二: cd web ^&^& python serve.py
echo      方法三: cd web ^&^& python -m http.server 8000
echo   2. 打开浏览器访问: http://localhost:8000
echo   3. 重新构建: build.bat 或 npm run build
echo.
echo 📝 注意事项:
echo   - 需要使用支持 WebAssembly 的现代浏览器
echo   - 需要 HTTPS 或 localhost 才能访问麦克风
echo   - 建议使用 Chrome/Firefox 等主流浏览器
echo.
echo 🎉 准备就绪！开始体验 SSTV 网页解码器吧！
pause 