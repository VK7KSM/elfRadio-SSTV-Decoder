#!/usr/bin/env node

/**
 * 依赖检查脚本
 * 检查所需的工具和环境是否正确安装
 */

const { execSync } = require('child_process');
const fs = require('fs');
const path = require('path');

console.log('🔍 检查SSTV网页解码器项目依赖...\n');

const checks = [
    {
        name: 'Node.js',
        command: 'node --version',
        required: true,
        minVersion: '14.0.0'
    },
    {
        name: 'NPM',
        command: 'npm --version', 
        required: true
    },
    {
        name: 'Rust',
        command: 'rustc --version',
        required: true,
        minVersion: '1.70.0'
    },
    {
        name: 'Cargo',
        command: 'cargo --version',
        required: true
    },
    {
        name: 'wasm-pack',
        command: 'wasm-pack --version',
        required: true,
        install: 'cargo install wasm-pack'
    },
    {
        name: 'Python',
        command: 'python --version',
        required: false,
        fallback: 'python3 --version',
        note: '用于本地开发服务器'
    }
];

let allPassed = true;

function checkVersion(current, required) {
    const currentParts = current.split('.').map(Number);
    const requiredParts = required.split('.').map(Number);
    
    for (let i = 0; i < Math.max(currentParts.length, requiredParts.length); i++) {
        const curr = currentParts[i] || 0;
        const req = requiredParts[i] || 0;
        
        if (curr > req) return true;
        if (curr < req) return false;
    }
    return true;
}

for (const check of checks) {
    try {
        let result;
        try {
            result = execSync(check.command, { encoding: 'utf8', stdio: 'pipe' });
        } catch (e) {
            if (check.fallback) {
                result = execSync(check.fallback, { encoding: 'utf8', stdio: 'pipe' });
            } else {
                throw e;
            }
        }

        const version = result.trim().match(/\d+\.\d+\.\d+/)?.[0];
        
        if (check.minVersion && version) {
            if (checkVersion(version, check.minVersion)) {
                console.log(`✅ ${check.name}: ${version} (满足要求 >= ${check.minVersion})`);
            } else {
                console.log(`❌ ${check.name}: ${version} (需要 >= ${check.minVersion})`);
                allPassed = false;
            }
        } else {
            console.log(`✅ ${check.name}: ${result.trim()}`);
        }

        if (check.note) {
            console.log(`   📝 ${check.note}`);
        }

    } catch (error) {
        if (check.required) {
            console.log(`❌ ${check.name}: 未安装`);
            if (check.install) {
                console.log(`   💡 安装命令: ${check.install}`);
            }
            allPassed = false;
        } else {
            console.log(`⚠️  ${check.name}: 未安装 (可选)`);
            if (check.note) {
                console.log(`   📝 ${check.note}`);
            }
        }
    }
}

console.log('\n🔍 检查项目文件结构...');

const requiredFiles = [
    'Cargo.toml',
    'src/lib.rs',
    'web/index.html',
    'web/app.js', 
    'web/styles.css'
];

for (const file of requiredFiles) {
    if (fs.existsSync(file)) {
        console.log(`✅ ${file}`);
    } else {
        console.log(`❌ ${file}: 文件不存在`);
        allPassed = false;
    }
}

console.log('\n' + '='.repeat(50));

if (allPassed) {
    console.log('🎉 所有检查通过！可以开始构建项目。');
    console.log('\n📋 构建步骤:');
    console.log('1. npm run build    # 构建WASM模块');
    console.log('2. npm run serve    # 启动开发服务器');
    console.log('3. 访问 http://localhost:8000');
} else {
    console.log('❌ 存在问题，请解决后重试。');
    process.exit(1);
} 