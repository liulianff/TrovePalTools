$ErrorActionPreference = 'Stop'
$previousPath = $env:PATH
Push-Location $PSScriptRoot
try {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        $env:PATH = "$(Join-Path $env:USERPROFILE '.cargo/bin');$env:PATH"
    }
    cargo fmt --all --check
    if ($LASTEXITCODE) { throw 'WASM formatting check failed' }

    # build.ps1 checks the target graph of the exact compact manifest it compiles.
    & ./build.ps1
} finally {
    $env:PATH = $previousPath
    Pop-Location
}
