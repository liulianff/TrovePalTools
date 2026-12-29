# gpui-app 一键校验
#
# 用法（在 gpui-app/ 或任意目录）：
#   powershell -ExecutionPolicy Bypass -File scripts/check.ps1
#   powershell -ExecutionPolicy Bypass -File scripts/check.ps1 -SkipTests
#   powershell -ExecutionPolicy Bypass -File scripts/check.ps1 -Profile dev
#   powershell -ExecutionPolicy Bypass -File scripts/check.ps1 -SkipClippy
#
# 做五件事：
#   1. vendor 补丁在位（拖动卡顿修复的前提，见 crates/app/src/vendor_patch_tests.rs）
#   2. i18n 双语键一致性 + 代码字面量键缺失扫描（纯 PowerShell）
#   3. `cargo rustc -D warnings` 编译 trovepal-app —— 零警告门槛
#   4. `cargo clippy --no-deps -- -D warnings` 检查 trovepal-core 与 trovepal-app
#   5. 三个 crate 的单元测试

param(
    [switch]$SkipTests,
    [switch]$SkipClippy,
    [string]$Profile = "fast"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$repoRoot = Split-Path -Parent $root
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

# 2. i18n 双语键一致性 + 字面量键检查
Step "i18n 键一致性检查" {
    $zhPath = Join-Path $repoRoot "crates/trovepal-core/locales/zh-Hans.json"
    $enPath = Join-Path $repoRoot "crates/trovepal-core/locales/en.json"
    $zhObj = Get-Content -LiteralPath $zhPath -Raw -Encoding UTF8 | ConvertFrom-Json
    $enObj = Get-Content -LiteralPath $enPath -Raw -Encoding UTF8 | ConvertFrom-Json
    $zhKeys = New-Object 'System.Collections.Generic.HashSet[string]'
    $enKeys = New-Object 'System.Collections.Generic.HashSet[string]'
    foreach ($p in $zhObj.PSObject.Properties) { [void]$zhKeys.Add($p.Name) }
    foreach ($p in $enObj.PSObject.Properties) { [void]$enKeys.Add($p.Name) }

    $onlyZh = @($zhKeys | Where-Object { -not $enKeys.Contains($_) } | Sort-Object)
    $onlyEn = @($enKeys | Where-Object { -not $zhKeys.Contains($_) } | Sort-Object)
    if ($onlyZh.Count -gt 0 -or $onlyEn.Count -gt 0) {
        Write-Host "  zh-Hans 与 en 键不一致: only_zh=$($onlyZh.Count) only_en=$($onlyEn.Count)" -ForegroundColor Red
        if ($onlyZh.Count -gt 0) { Write-Host "  only_zh: $($onlyZh -join ', ')" -ForegroundColor Red }
        if ($onlyEn.Count -gt 0) { Write-Host "  only_en: $($onlyEn -join ', ')" -ForegroundColor Red }
        $global:LASTEXITCODE = 1
        return
    }

    $scanDirs = @(
        (Join-Path $root "crates/app/src"),
        (Join-Path $repoRoot "crates/trovepal-core/src")
    )
    $rx = [regex]'\b(?:i18n::t[f]?|t_shared)\(\s*"([^"]+)"'
    $missing = New-Object 'System.Collections.Generic.HashSet[string]'
    foreach ($d in $scanDirs) {
        Get-ChildItem -LiteralPath $d -Recurse -Filter "*.rs" | ForEach-Object {
            $txt = Get-Content -LiteralPath $_.FullName -Raw -Encoding UTF8
            foreach ($m in $rx.Matches($txt)) {
                $k = $m.Groups[1].Value
                if (-not $zhKeys.Contains($k) -or -not $enKeys.Contains($k)) {
                    [void]$missing.Add($k)
                }
            }
        }
    }
    if ($missing.Count -gt 0) {
        $list = @($missing | Sort-Object)
        Write-Host "  代码引用了缺失的 i18n 键 ($($list.Count)): $($list -join ', ')" -ForegroundColor Red
        $global:LASTEXITCODE = 1
        return
    }
    Write-Host "  双语 $($zhKeys.Count) 键完全一致，字面量引用 0 缺失" -ForegroundColor DarkGray
    $global:LASTEXITCODE = 0
}

# 3. 编译（零警告）
Step "cargo rustc -D warnings (-p trovepal-app)" {
    cargo rustc -p trovepal-app --profile $Profile --bin TrovePalTools -- -D warnings
}

# 4. Clippy 零警告门禁
if (-not $SkipClippy) {
    Step "cargo clippy -p trovepal-core --lib --no-deps -- -D warnings" {
        Push-Location (Join-Path $repoRoot "crates/trovepal-core")
        try {
            cargo clippy --lib --no-deps -- -D warnings
        } finally {
            Pop-Location
        }
    }
    Step "cargo clippy -p trovepal-app --bin TrovePalTools --no-deps -- -D warnings" {
        cargo clippy -p trovepal-app --bin TrovePalTools --no-deps -- -D warnings
    }
}

if (-not $SkipTests) {
    # 5. 单元测试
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
