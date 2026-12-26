# 对自更新制品生成 sidecar 签名文件(<artifact>.sig,JSON 数组,含 digest+Ed25519ph 签名)。
# 私钥位置:%USERPROFILE%\.wails-updater\updater.key(wails3 updater genkey 产出,绝不入库/上服务器)。
# 用法: powershell -File scripts\sign-update.ps1 <制品路径...>
param([Parameter(Mandatory = $true)][string[]]$Files)

$ErrorActionPreference = 'Stop'
$key = Join-Path $env:USERPROFILE '.wails-updater\updater.key'
if (-not (Test-Path $key)) { throw "签名私钥不存在: $key" }

$wails3 = 'wails3'
if (-not (Get-Command $wails3 -ErrorAction SilentlyContinue)) {
  $cand = "$env:USERPROFILE\go\bin\wails3.exe"
  if (Test-Path $cand) { $wails3 = $cand } else { throw 'wails3 不在 PATH' }
}

foreach ($f in $Files) {
  $resolved = (Resolve-Path $f).Path
  if (-not $resolved) { throw "制品不存在: $f" }
  $json = & $wails3 updater sign -key $key $resolved | Out-String
  $sigPath = "$resolved.sig"
  # wails3 sign 输出为 JSON 数组;原样落盘为 sidecar(后端按 filename 匹配条目)
  [System.IO.File]::WriteAllText($sigPath, $json.Trim())
  Write-Output "signed -> $sigPath"
}
