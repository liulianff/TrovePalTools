# =============================================================================
# TrovePal Tools (GPUI) - installer build (NSIS standalone script)
#
# Usage (from gpui-app dir):
#   .\scripts\release-installer.ps1                 build release + setup exe
#   .\scripts\release-installer.ps1 -SkipBuild      reuse target\release exe
#   .\scripts\release-installer.ps1 -Upload         scp setup to backend downloads
#
# Artifact: release\TrovePalTools-Setup-<ver>.exe
# (Naming follows the unified convention - the backend SetupFileNameRegex and the
#  ticketed /api/public/app/download endpoint pick it up with zero backend changes.
#  Binary artifact + dual sigs (.sig/.minisig) live in scripts\release-update.ps1;
#  the setup exe is for fresh installs and is not signed - the web /app page serves it.)
# =============================================================================
[CmdletBinding()]
param(
    [string]$Version = '',
    [string]$KeyPath = '',
    [string]$KeyPassword = '',
    [switch]$SkipBuild,
    [switch]$Upload,
    [string]$OutDir = '',
    [string]$DeployUser = 'root',
    [string]$DeployHost = '',
    [string]$BackendPath = ''
)

$ErrorActionPreference = 'Stop'

$AppRoot = Split-Path -Parent $PSScriptRoot
$RepoRoot = Split-Path -Parent $AppRoot

# 自动加载本地发版环境变量文件（已在 .gitignore 中忽略；已有环境变量不会被覆盖）
$ReleaseEnvFile = Join-Path $AppRoot '.env.release.ps1'
if (Test-Path -LiteralPath $ReleaseEnvFile) {
    . $ReleaseEnvFile
}

$NsiPath = Join-Path $AppRoot 'installer\trovepal-gpui.nsi'
$IcoPath = Join-Path $AppRoot 'crates\app\app.ico'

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
$MakensisExe = Join-Path $env:LOCALAPPDATA 'Programs\NSIS3\makensis.exe'
$TargetDir = if ($env:TROVEPAL_GPUI_TARGET_DIR) { $env:TROVEPAL_GPUI_TARGET_DIR } else { Join-Path $AppRoot 'target' }
$BuiltExe = Join-Path $TargetDir 'release\TrovePalTools.exe'

function Step([string]$msg) { Write-Host "  -> $msg" -ForegroundColor Cyan }
function Stop-Flow([string]$msg) {
    Write-Host ""
    Write-Host "  [x] $msg" -ForegroundColor Red
    Write-Host ""
    exit 1
}

if (-not $SkipBuild) {
    if ([string]::IsNullOrWhiteSpace($env:TROVEPAL_PRIMARY_URL) -or [string]::IsNullOrWhiteSpace($env:TROVEPAL_FALLBACK_URL)) {
        Stop-Flow "未设置 TROVEPAL_PRIMARY_URL / TROVEPAL_FALLBACK_URL，拒绝构建空后端安装包。`n        请复制 .env.release.ps1.example 为 .env.release.ps1 并填写，或在当前终端设置环境变量。"
    }
}

if (-not (Test-Path -LiteralPath $MakensisExe)) { Stop-Flow "makensis not found: $MakensisExe" }
if (-not (Test-Path -LiteralPath $IcoPath)) { Stop-Flow "icon not found: $IcoPath (run .tmp/gpui-ico/make_ico.py once)" }

# version from workspace Cargo.toml
$wsText = [System.IO.File]::ReadAllText((Join-Path $AppRoot 'Cargo.toml'), [Text.Encoding]::UTF8)
$verMatch = [regex]::Match($wsText, '(?m)^version\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) { Stop-Flow 'workspace version not found in Cargo.toml' }
$targetVersion = if ([string]::IsNullOrWhiteSpace($Version)) { $verMatch.Groups[1].Value } else { $Version.TrimStart('v') }
if ($targetVersion -notmatch '^\d+(\.\d+){1,3}$') { Stop-Flow "bad version: $targetVersion" }

Write-Host ""
Write-Host "  TrovePal Tools (GPUI) - installer build" -ForegroundColor White
Write-Host "  version : $targetVersion"
Write-Host "  out     : $OutDir"
Write-Host ""

if (-not $SkipBuild) {
    Step 'cargo build --release'
    $env:CARGO_TARGET_DIR = $TargetDir
    & $CargoExe build --profile release -p trovepal-app
    if ($LASTEXITCODE -ne 0) { Stop-Flow 'build failed' }
} else {
    Step 'SkipBuild: reuse existing release exe'
}
if (-not (Test-Path -LiteralPath $BuiltExe)) { Stop-Flow "built exe not found: $BuiltExe" }

if (-not (Test-Path -LiteralPath $OutDir)) { New-Item -ItemType Directory -Path $OutDir | Out-Null }
$outFile = Join-Path $OutDir "TrovePalTools-Setup-$targetVersion.exe"

Step 'makensis'
& $MakensisExe `
    "-DVERSION=$targetVersion" `
    "-DEXE_SRC=$BuiltExe" `
    "-DICON_SRC=$IcoPath" `
    "-DOUT_FILE=$outFile" `
    $NsiPath
if ($LASTEXITCODE -ne 0) { Stop-Flow 'makensis failed' }
if (-not (Test-Path -LiteralPath $outFile)) { Stop-Flow "setup not produced: $outFile" }

$sizeMb = [math]::Round((Get-Item -LiteralPath $outFile).Length / 1MB, 1)

# ---------------------------------------------------------------- minisign 签名（客户端卸载重装验签）
if (-not (Test-Path -LiteralPath $KeyPath)) {
    Stop-Flow "minisign 私钥不存在：$KeyPath"
}
$sigTmp = "$outFile.sig"
$minisigPath = "$outFile.minisig"
Step "minisign sign installer (--app-version=$targetVersion)"
& npx --yes @tauri-apps/cli@2 signer sign -f $KeyPath "--password=$KeyPassword" "--app-version=$targetVersion" $outFile
if ($LASTEXITCODE -ne 0) { Stop-Flow 'installer minisign failed' }
if (-not (Test-Path -LiteralPath $sigTmp)) { Stop-Flow "signature not produced: $sigTmp" }
$sigRaw = (Get-Content -LiteralPath $sigTmp -Raw).Trim()
if ([string]::IsNullOrWhiteSpace($sigRaw)) { Stop-Flow 'signature is empty' }
$sigInner = ''
try {
    $sigInner = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($sigRaw))
} catch {
    Stop-Flow "signature is not single-line base64: $($_.Exception.Message)"
}
if ($sigInner -notmatch 'untrusted comment: signature') {
    Stop-Flow 'decoded signature does not look like minisign format'
}
Move-Item -LiteralPath $sigTmp -Destination $minisigPath -Force

Write-Host ""
Write-Host "  Done: $outFile  ($sizeMb MB)" -ForegroundColor Green
Write-Host "        $minisigPath" -ForegroundColor Green
Write-Host ""

if ($Upload) {
    if ([string]::IsNullOrWhiteSpace($DeployHost)) { Stop-Flow '未指定 DeployHost，请传入 -DeployHost 或设置环境变量 DEPLOY_COM_HOST' }
    if ([string]::IsNullOrWhiteSpace($BackendPath)) { Stop-Flow '未指定 BackendPath，请传入 -BackendPath 或设置环境变量 DEPLOY_BACKEND_PATH' }
    $ScpExe = Join-Path $env:SystemRoot 'System32\OpenSSH\scp.exe'
    $remoteDir = "$BackendPath/downloads/tools"
    Step "upload setup -> ${DeployUser}@${DeployHost}:$remoteDir/"
    & $ScpExe $outFile "${DeployUser}@${DeployHost}:$remoteDir/"
    if ($LASTEXITCODE -ne 0) { Stop-Flow 'upload setup failed' }
    Step "upload setup .minisig -> ${DeployUser}@${DeployHost}:$remoteDir/"
    & $ScpExe $minisigPath "${DeployUser}@${DeployHost}:$remoteDir/"
    if ($LASTEXITCODE -ne 0) { Stop-Flow 'upload setup .minisig failed' }
} else {
    $displayHost = if ([string]::IsNullOrWhiteSpace($DeployHost)) { '<DEPLOY_HOST>' } else { $DeployHost }
    $displayPath = if ([string]::IsNullOrWhiteSpace($BackendPath)) { '<BACKEND_PATH>' } else { $BackendPath }
    Write-Host "  manual upload (if needed):" -ForegroundColor Gray
    Write-Host "    scp `"$outFile`" ${DeployUser}@${displayHost}:$displayPath/downloads/tools/" -ForegroundColor Gray
    Write-Host "    scp `"$minisigPath`" ${DeployUser}@${displayHost}:$displayPath/downloads/tools/" -ForegroundColor Gray
}
