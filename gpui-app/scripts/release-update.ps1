# =============================================================================
# TrovePal Tools (GPUI Kit) · 自更新发版流程
#
# 一条命令走完：改版本号 → 构建 → 制品命名 → minisign 签名 → 自检 →（可选）上传
#
# 用法（在 gpui-app 目录下）：
#   .\scripts\release-update.ps1 -Version 1.0.3        改版本 + 构建 + 签名
#   .\scripts\release-update.ps1 -Version 1.0.3 -Upload
#   .\scripts\release-update.ps1 -SkipBuild            复用上次构建产物，只重签名
#   .\scripts\release-update.ps1 -DryRun               只做预检
#
# 产物（release/，已在 .gitignore 中排除），命名沿用统一裸主程序惯例：
#   TrovePalTools-windows-amd64-<ver>.exe          GPUI 主程序本体
#   TrovePalTools-windows-amd64-<ver>.exe.minisig  minisign 签名（本应用信任链）
#   TrovePalTools-windows-amd64-<ver>.exe.sig      wails JSON 签名（Ed25519ph，
#                                                  在野旧 Wails 客户端直升用）
#
# 后端 GET /api/public/app/latest 只在 .sig 与 .minisig **同时存在**时才对外发布，
# 所以上传顺序必须是「先 exe，后两把签名」。
#
# 双签名流程：先 tauri signer 出 .sig（minisign 单行 base64）→ 改名 .minisig，
# 再用 wails 私钥出 .sig（JSON）—— 后者必须最后落位，别被 minisign 覆盖。
#
# 三个必须由脚本统一处理的坑：
#   1. PowerShell 5.1 会丢掉空字符串实参，`-p ""` 会变成 `-p <文件路径>`；
#      统一用 `--password=<值>` 的等号形式。
#   2. 必须带 `--app-version=<ver>`：签名里写进版本号，客户端才能识破
#      「新版本号 + 旧制品」的错配。
#   3. 客户端只吃「单行 base64」的 .minisig（后端原样转发该文件内容），
#      这里签完立刻校验一遍，别等用户机器上验签时才炸。
# =============================================================================

[CmdletBinding()]
param(
    [string]$Version = '',
    [string]$KeyPath = '',
    [string]$KeyPassword = '',
    [string]$OutDir = '',
    [switch]$SkipBuild,
    [switch]$DryRun,
    [switch]$Upload,
    [string]$DeployUser = 'root',
    [string]$DeployHost = '',
    [string]$BackendPath = '',
    [string]$Profile = 'release'
)

$ErrorActionPreference = 'Stop'

$AppRoot = Split-Path -Parent $PSScriptRoot
$RepoRoot = Split-Path -Parent $AppRoot

# 自动加载本地发版环境变量文件（已在 .gitignore 中忽略；已有环境变量不会被覆盖）
$ReleaseEnvFile = Join-Path $AppRoot '.env.release.ps1'
if (Test-Path -LiteralPath $ReleaseEnvFile) {
    . $ReleaseEnvFile
}

if ([string]::IsNullOrWhiteSpace($OutDir)) { $OutDir = Join-Path $AppRoot 'release' }
if ([string]::IsNullOrWhiteSpace($KeyPath)) {
    $KeyPath = Join-Path $env:USERPROFILE '.trovepal\trovepal.key'
}
if ([string]::IsNullOrWhiteSpace($DeployHost)) {
    $DeployHost = $env:DEPLOY_COM_HOST
}
if ([string]::IsNullOrWhiteSpace($BackendPath)) {
    $BackendPath = $env:DEPLOY_BACKEND_PATH
}

$CargoExe = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
$WorkspaceToml = Join-Path $AppRoot 'Cargo.toml'
# 2026-12 起域核心搬到仓库根 crates/trovepal-core（原 gpui-app/crates/core），
# 版本号写的是它的 service.rs，别再用旧路径。
$ServiceRs = Join-Path $RepoRoot 'crates\trovepal-core\src\service.rs'
$CoreCargoToml = Join-Path $RepoRoot 'crates\trovepal-core\Cargo.toml'
$TargetDir = if ($env:TROVEPAL_GPUI_TARGET_DIR) { $env:TROVEPAL_GPUI_TARGET_DIR } else { Join-Path $AppRoot 'target' }
if ([string]::IsNullOrWhiteSpace($Profile)) { $Profile = 'release' }
$BinName = 'TrovePalTools.exe'

$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Stop-Flow([string]$msg) {
    Write-Host ""
    Write-Host "  [x] $msg" -ForegroundColor Red
    Write-Host ""
    exit 1
}

function Step([string]$msg) { Write-Host "  -> $msg" -ForegroundColor Cyan }

# ---------------------------------------------------------------- 版本号
$wsText = [System.IO.File]::ReadAllText($WorkspaceToml, [Text.Encoding]::UTF8)
$verMatch = [regex]::Match($wsText, '(?m)^version\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) { Stop-Flow 'Cargo.toml 里找不到 workspace.package.version' }
$currentVersion = $verMatch.Groups[1].Value

$targetVersion = if ([string]::IsNullOrWhiteSpace($Version)) { $currentVersion } else { $Version.TrimStart('v') }
if ($targetVersion -notmatch '^\d+(\.\d+){1,3}$') { Stop-Flow "版本号格式不对：$targetVersion（要 1.0.3 这种）" }

Write-Host ""
Write-Host "  TrovePal Tools (GPUI) · release" -ForegroundColor White
Write-Host "  version : $currentVersion -> $targetVersion"
Write-Host "  profile : $Profile"
Write-Host "  out     : $OutDir"
Write-Host ""

if (-not $SkipBuild) {
    if ([string]::IsNullOrWhiteSpace($env:TROVEPAL_PRIMARY_URL) -or [string]::IsNullOrWhiteSpace($env:TROVEPAL_FALLBACK_URL)) {
        Stop-Flow "未设置 TROVEPAL_PRIMARY_URL / TROVEPAL_FALLBACK_URL，拒绝构建空后端更新包。`n        请复制 .env.release.ps1.example 为 .env.release.ps1 并填写，或在当前终端设置环境变量。"
    }
}

if (-not (Test-Path -LiteralPath $KeyPath)) {
    Stop-Flow "私钥不存在：$KeyPath`n        生成：npx tauri signer generate -w `"$KeyPath`"（只需一次，私钥绝不可入库）"
}

if ($DryRun) {
    Step 'DryRun：只做预检，不写文件'
    Write-Host "  - 将写入 $WorkspaceToml 与 service.rs 的版本号为 $targetVersion"
    Write-Host "  - cargo build --profile $Profile"
    Write-Host "  - 制品 TrovePalTools-windows-amd64-$targetVersion.exe (+ .sig + .minisig 双签名)"
    if ($Upload) { Write-Host "  - 上传 -> ${DeployUser}@${DeployHost}:$BackendPath/downloads/tools/" }
    exit 0
}

# ---------------------------------------------------------------- 写版本号
if ($currentVersion -ne $targetVersion) {
    Step "更新版本号 -> $targetVersion"
    $newWs = [regex]::Replace($wsText, '(?m)^version\s*=\s*"[^"]+"', "version = `"$targetVersion`"")
    [System.IO.File]::WriteAllText($WorkspaceToml, $newWs, $Utf8NoBom)

    $svc = [System.IO.File]::ReadAllText($ServiceRs, [Text.Encoding]::UTF8)
    $newSvc = [regex]::Replace($svc, 'pub const APP_VERSION: &str = "[^"]+";', "pub const APP_VERSION: &str = `"$targetVersion`";")
    if ($newSvc -notmatch [regex]::Escape($targetVersion)) { Stop-Flow 'service.rs 的 APP_VERSION 未改成功' }
    [System.IO.File]::WriteAllText($ServiceRs, $newSvc, $Utf8NoBom)

    if (Test-Path -LiteralPath $CoreCargoToml) {
        $coreText = [System.IO.File]::ReadAllText($CoreCargoToml, [Text.Encoding]::UTF8)
        $newCore = [regex]::Replace($coreText, '(?m)^version\s*=\s*"[^"]+"', "version = `"$targetVersion`"", 1)
        [System.IO.File]::WriteAllText($CoreCargoToml, $newCore, $Utf8NoBom)
    }
}

# ---------------------------------------------------------------- 构建
$builtExe = Join-Path $TargetDir "$Profile\$BinName"
if (-not $SkipBuild) {
    Step "cargo build --profile $Profile（full LTO 的 release 会跑很久，发版前单独跑）"
    $env:CARGO_TARGET_DIR = $TargetDir
    & $CargoExe build --profile $Profile -p trovepal-app
    if ($LASTEXITCODE -ne 0) { Stop-Flow '构建失败' }
} else {
    Step 'SkipBuild：复用上次产物'
}
if (-not (Test-Path -LiteralPath $builtExe)) { Stop-Flow "找不到构建产物：$builtExe" }

# ---------------------------------------------------------------- 制品命名
if (-not (Test-Path -LiteralPath $OutDir)) { New-Item -ItemType Directory -Path $OutDir | Out-Null }
$artifact = Join-Path $OutDir "TrovePalTools-windows-amd64-$targetVersion.exe"
$gzPath = "$artifact.gz"
$minisigPath = "$artifact.minisig"
$sigPath = "$artifact.sig"
Step "复制产物 -> $(Split-Path -Leaf $artifact)"
Copy-Item -LiteralPath $builtExe -Destination $artifact -Force

# ---------------------------------------------------------------- 预压缩：.gz（新客户端压缩传输）
Step "生成 gzip 预压缩制品 -> $(Split-Path -Leaf $gzPath)"
$inStream = [System.IO.File]::OpenRead($artifact)
try {
    $outStream = [System.IO.File]::Create($gzPath)
    try {
        $gzStream = New-Object System.IO.Compression.GZipStream($outStream, [System.IO.Compression.CompressionLevel]::Optimal)
        try {
            $inStream.CopyTo($gzStream)
        } finally {
            $gzStream.Dispose()
        }
    } finally {
        $outStream.Dispose()
    }
} finally {
    $inStream.Dispose()
}
$gzMb = [math]::Round((Get-Item -LiteralPath $gzPath).Length / 1MB, 1)
Step "gzip 预压缩完成：$gzMb MB"

# ---------------------------------------------------------------- 签名一：minisign（本应用信任链）
Step "minisign 签名（--app-version=$targetVersion）"
& npx --yes @tauri-apps/cli@2 signer sign -f $KeyPath "--password=$KeyPassword" "--app-version=$targetVersion" $artifact
if ($LASTEXITCODE -ne 0) { Stop-Flow '签名失败（npx --yes @tauri-apps/cli@2 signer sign）' }
if (-not (Test-Path -LiteralPath $sigPath)) { Stop-Flow "签名文件未生成：$sigPath" }

$sigRaw = (Get-Content -LiteralPath $sigPath -Raw).Trim()
if ([string]::IsNullOrWhiteSpace($sigRaw)) { Stop-Flow '签名文件为空' }
$sigInner = ''
try {
    $sigInner = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($sigRaw))
} catch {
    Stop-Flow ".sig 不是单行 base64：$($_.Exception.Message)`n        客户端会拒绝该制品"
}
if ($sigInner -notmatch 'untrusted comment: signature') {
    Stop-Flow '.sig 解码后不像 minisign 签名，检查 CLI 输出格式'
}

# minisign 签名落位 .minisig（.sig 这个名字让给 wails JSON 签名）
Move-Item -LiteralPath $sigPath -Destination $minisigPath -Force
Step "minisign 签名 -> $(Split-Path -Leaf $minisigPath)"

# ---------------------------------------------------------------- 签名二：wails Ed25519ph（旧 Wails 客户端直升）
$wailsSign = Join-Path $PSScriptRoot 'sign-update.ps1'
if (-not (Test-Path -LiteralPath $wailsSign)) { Stop-Flow "找不到 wails 签名脚本：$wailsSign" }
Step "wails Ed25519ph 签名（sign-update.ps1，私钥 %USERPROFILE%\.wails-updater\updater.key）"
& powershell -NoProfile -ExecutionPolicy Bypass -File $wailsSign $artifact
if ($LASTEXITCODE -ne 0) { Stop-Flow 'wails 签名失败（sign-update.ps1）' }
if (-not (Test-Path -LiteralPath $sigPath)) { Stop-Flow "wails 签名未生成：$sigPath" }
try {
    $wailsJson = Get-Content -LiteralPath $sigPath -Raw | ConvertFrom-Json
    if (-not $wailsJson -or -not $wailsJson[0].signature) { Stop-Flow '.sig 内容不是 wails JSON 签名数组' }
} catch {
    Stop-Flow ".sig 不是合法 JSON（wails 签名格式变了？）：$($_.Exception.Message)"
}

$sizeMb = [math]::Round((Get-Item -LiteralPath $artifact).Length / 1MB, 1)
Write-Host ""
Write-Host "  完成：" -ForegroundColor Green
Write-Host "    $artifact  ($sizeMb MB)"
Write-Host "    $gzPath  ($gzMb MB)"
Write-Host "    $minisigPath"
Write-Host "    $sigPath"
Write-Host ""

# ---------------------------------------------------------------- 上传
if ($Upload) {
    if ([string]::IsNullOrWhiteSpace($DeployHost)) { Stop-Flow '未指定 DeployHost，请传入 -DeployHost 或设置环境变量 DEPLOY_COM_HOST' }
    if ([string]::IsNullOrWhiteSpace($BackendPath)) { Stop-Flow '未指定 BackendPath，请传入 -BackendPath 或设置环境变量 DEPLOY_BACKEND_PATH' }
    $ScpExe = Join-Path $env:SystemRoot 'System32\OpenSSH\scp.exe'
    $remoteDir = "$BackendPath/downloads/tools"
    Step "上传 exe（先）"
    & $ScpExe $artifact "${DeployUser}@${DeployHost}:$remoteDir/"
    if ($LASTEXITCODE -ne 0) { Stop-Flow '上传 exe 失败' }
    Step "上传 .gz（预压缩传输）"
    & $ScpExe $gzPath "${DeployUser}@${DeployHost}:$remoteDir/"
    if ($LASTEXITCODE -ne 0) { Stop-Flow '上传 .gz 失败' }
    Step "上传 .sig（wails JSON）"
    & $ScpExe $sigPath "${DeployUser}@${DeployHost}:$remoteDir/"
    if ($LASTEXITCODE -ne 0) { Stop-Flow '上传 .sig 失败' }
    Step "上传 .minisig（最后，决定该版本何时对外可见）"
    & $ScpExe $minisigPath "${DeployUser}@${DeployHost}:$remoteDir/"
    if ($LASTEXITCODE -ne 0) { Stop-Flow '上传 .minisig 失败' }
    Write-Host ""
    Write-Host "  已上传。清单缓存 120 秒，稍等后 /api/public/app/latest 才会返回新版本。" -ForegroundColor Yellow
} else {
    $displayHost = if ([string]::IsNullOrWhiteSpace($DeployHost)) { '<DEPLOY_HOST>' } else { $DeployHost }
    $displayPath = if ([string]::IsNullOrWhiteSpace($BackendPath)) { '<BACKEND_PATH>' } else { $BackendPath }
    Write-Host "  手工上传（顺序不能反）：" -ForegroundColor Gray
    Write-Host "    scp `"$artifact`" ${DeployUser}@${displayHost}:$displayPath/downloads/tools/" -ForegroundColor Gray
    Write-Host "    scp `"$gzPath`" ${DeployUser}@${displayHost}:$displayPath/downloads/tools/" -ForegroundColor Gray
    Write-Host "    scp `"$sigPath`" ${DeployUser}@${displayHost}:$displayPath/downloads/tools/" -ForegroundColor Gray
    Write-Host "    scp `"$minisigPath`" ${DeployUser}@${displayHost}:$displayPath/downloads/tools/" -ForegroundColor Gray
}
