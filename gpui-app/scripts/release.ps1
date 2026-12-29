# =============================================================================
# TrovePal Tools (GPUI Kit) · 一键发版入口
#
# 依次执行：
#   1. scripts\release-update.ps1     改版本 → release 构建 → .gz → 双签 →（可选）上传
#   2. scripts\release-installer.ps1  release 构建 → NSIS 安装包 → minisign →（可选）上传
#
# 用法（在 gpui-app 目录下）：
#   .\scripts\release.ps1 -Version 1.1.2           仅构建 + 签名
#   .\scripts\release.ps1 -Version 1.1.2 -Upload   构建 + 签名 + 上传
#   .\scripts\release.ps1 -Version 1.1.2 -DryRun   预检
#
# 环境配置：
#   首次使用请复制 .env.release.ps1.example 为 .env.release.ps1 并填写域名与服务器地址
#   （已在 .gitignore 中忽略），或在当前终端/CI 提前设置环境变量。
# =============================================================================
[CmdletBinding()]
param(
    [string]$Version = '',
    [string]$KeyPath = '',
    [string]$KeyPassword = '',
    [string]$OutDir = '',
    [switch]$SkipBuild,
    [switch]$SkipUpdate,
    [switch]$SkipInstaller,
    [switch]$DryRun,
    [switch]$Upload,
    [string]$DeployUser = 'root',
    [string]$DeployHost = '',
    [string]$BackendPath = '',
    [string]$Profile = ''
)

$ErrorActionPreference = 'Stop'

$AppRoot = Split-Path -Parent $PSScriptRoot
$ReleaseEnvFile = Join-Path $AppRoot '.env.release.ps1'
if (Test-Path -LiteralPath $ReleaseEnvFile) {
    . $ReleaseEnvFile
}

if (-not $SkipBuild) {
    if ([string]::IsNullOrWhiteSpace($env:TROVEPAL_PRIMARY_URL) -or [string]::IsNullOrWhiteSpace($env:TROVEPAL_FALLBACK_URL)) {
        Write-Host ""
        Write-Host "  [x] 未设置 TROVEPAL_PRIMARY_URL / TROVEPAL_FALLBACK_URL，已中止发版。" -ForegroundColor Red
        Write-Host "      请复制 .env.release.ps1.example 为 .env.release.ps1 并填写，或在当前终端设置环境变量。" -ForegroundColor Yellow
        Write-Host ""
        exit 1
    }
}

$common = @{}
if (-not [string]::IsNullOrWhiteSpace($Version))     { $common['Version']     = $Version }
if (-not [string]::IsNullOrWhiteSpace($KeyPath))     { $common['KeyPath']     = $KeyPath }
if ($KeyPassword -ne '')                             { $common['KeyPassword'] = $KeyPassword }
if (-not [string]::IsNullOrWhiteSpace($OutDir))      { $common['OutDir']      = $OutDir }
if ($SkipBuild)                                      { $common['SkipBuild']   = $true }
if ($Upload)                                         { $common['Upload']      = $true }
if (-not [string]::IsNullOrWhiteSpace($DeployUser))  { $common['DeployUser']  = $DeployUser }
if (-not [string]::IsNullOrWhiteSpace($DeployHost))  { $common['DeployHost']  = $DeployHost }
if (-not [string]::IsNullOrWhiteSpace($BackendPath)) { $common['BackendPath'] = $BackendPath }

if (-not $SkipUpdate) {
    Write-Host "=== [1/2] release-update.ps1 ===" -ForegroundColor Cyan
    $updateParams = $common.Clone()
    if (-not [string]::IsNullOrWhiteSpace($Profile)) { $updateParams['Profile'] = $Profile }
    if ($DryRun) { $updateParams['DryRun'] = $true }
    & (Join-Path $PSScriptRoot 'release-update.ps1') @updateParams
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

if (-not $SkipInstaller) {
    if ($DryRun) {
        Write-Host "=== [2/2] release-installer.ps1 (DryRun: skipped) ===" -ForegroundColor Cyan
    } else {
        Write-Host "=== [2/2] release-installer.ps1 ===" -ForegroundColor Cyan
        & (Join-Path $PSScriptRoot 'release-installer.ps1') @common
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
}

Write-Host ""
Write-Host "  全部发版步骤已完成。" -ForegroundColor Green
Write-Host ""
