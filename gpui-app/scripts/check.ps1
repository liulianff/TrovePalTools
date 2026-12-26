# gpui-app 一键校验
#
# 用法（在 gpui-app/ 或任意目录）：
#   powershell -ExecutionPolicy Bypass -File scripts/check.ps1
#   powershell -ExecutionPolicy Bypass -File scripts/check.ps1 -SkipTests
#
# 做三件事：
#   1. vendor 补丁在位（拖动卡顿修复的前提，见 crates/app/src/vendor_patch_tests.rs）
#   2. `cargo rustc -D warnings` 编译 src/app —— 零警告门槛
#   3. 两个 crate 的单元测试
#
# 为什么用 `cargo rustc -- -D warnings` 而不是全局 RUSTFLAGS：
# 设 $env:RUSTFLAGS 会让**所有依赖**按新 flags 重编一遍（30+ 分钟）；
# cargo rustc 只把参数传给目标 crate，依赖继续用缓存（约 1 分钟）。

param(
    [switch]$SkipTests,
    [string]$Profile = "fast"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
$failed = @()

# 若存在本地域名/发版配置，自动加载，避免本地构建遗漏后端域名
$envFile = Join-Path $root ".env.release.ps1"
if (Test-Path -LiteralPath $envFile) {
    . $envFile
    Write-Host "已加载本地配置: .env.release.ps1" -ForegroundColor DarkGray
    Write-Host "  TROVEPAL_PRIMARY_URL  = $env:TROVEPAL_PRIMARY_URL" -ForegroundColor DarkGray
    Write-Host "  TROVEPAL_FALLBACK_URL = $env:TROVEPAL_FALLBACK_URL" -ForegroundColor DarkGray
} else {
    Write-Host "未找到 .env.release.ps1，将以未配置后端域名方式构建" -ForegroundColor Yellow
}

# cargo 常常不在 PowerShell 的 PATH 里（只有 bash 侧配过），这里补一次
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
    if (Test-Path $cargo) {
        $env:PATH = "$(Split-Path $cargo);$env:PATH"
    } else {
        Write-Host "找不到 cargo：请先安装 Rust 或把 ~/.cargo/bin 加进 PATH" -ForegroundColor Red
        exit 1
    }
}

function Step($name, $block) {
    Write-Host ""
    Write-Host "=== $name ===" -ForegroundColor Cyan
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    # cargo 把 "Compiling ..." 写到 stderr，配合 ErrorActionPreference=Stop 会被当成
    # 错误记录中断脚本。这里只以退出码为准，stderr 照常显示。
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    & $block
    $code = $LASTEXITCODE
    $ErrorActionPreference = $prev
    if ($code -ne 0) {
        $script:failed += $name
        Write-Host "  FAILED ($($sw.Elapsed.TotalSeconds.ToString('0.0'))s)" -ForegroundColor Red
    } else {
        Write-Host "  ok ($($sw.Elapsed.TotalSeconds.ToString('0.0'))s)" -ForegroundColor Green
    }
}

# 1. vendor 补丁
Step "vendor 补丁" {
    $f = "vendor/gpui_platform_windows/src/events.rs"
    if (-not (Test-Path $f)) { Write-Host "  缺少 $f" -ForegroundColor Red; $global:LASTEXITCODE = 1; return }
    # 显式 UTF8：PowerShell 5.1 默认按 ANSI 读无 BOM 文件，中文会乱码导致误判
    $src = Get-Content $f -Raw -Encoding UTF8
    if ($src -notmatch "TrovePal 本地补丁") {
        Write-Host "  WM_MOVE 补丁丢失：升级 gpui-kit 后必须重新同步 vendor 并打补丁" -ForegroundColor Red
        $global:LASTEXITCODE = 1
        return
    }
    $global:LASTEXITCODE = 0
}

# 2. 编译（零警告）
Step "cargo rustc -D warnings (-p trovepal-app)" {
    cargo rustc -p trovepal-app --profile $Profile --bin TrovePalTools -- -D warnings
}

if (-not $SkipTests) {
    # 3. 单元测试
    Step "cargo test -p trovepal-app" { cargo test -p trovepal-app --quiet }
    Step "cargo test -p trovepal-swf" { cargo test -p trovepal-swf --quiet }
    Step "cargo test -p trovepal-core" { cargo test -p trovepal-core --quiet }
}

Pop-Location
Write-Host ""
if ($failed.Count -gt 0) {
    Write-Host "校验失败：$($failed -join '、')" -ForegroundColor Red
    exit 1
}
Write-Host "全部通过" -ForegroundColor Green
