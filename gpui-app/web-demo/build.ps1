$ErrorActionPreference = 'Stop'
$previous = $env:RUSTC_BOOTSTRAP
$previousPath = $env:PATH
Push-Location $PSScriptRoot
try {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        $env:PATH = "$(Join-Path $env:USERPROFILE '.cargo/bin');$env:PATH"
    }
    if ((rustc --version) -notmatch '^rustc 1\.99\.1 ') {
        throw 'Use pinned Rust 1.99.1 for this demo.'
    }
    if ((wasm-bindgen --version) -ne 'wasm-bindgen 0.2.130') {
        throw 'Use pinned wasm-bindgen CLI 0.2.130 for this demo.'
    }
    # wasm_thread 0.3.3 uses stdarch_wasm_atomic_wait even in single-threaded builds.
    $env:RUSTC_BOOTSTRAP = 'wasm_thread'
    & ./prepare-compact.ps1
    $manifest = 'target/compact/Cargo.toml'
    $tree = cargo tree --manifest-path $manifest --locked --offline --target wasm32-unknown-unknown --edges normal --prefix none
    if ($LASTEXITCODE) { throw 'Could not resolve the compact WASM dependency graph' }
    if ($tree -match '^(trovepal-core|winreg|gpui-pre-windows|gpui_platform_windows|exr|tiff|rustybuzz|image-webp|zune-jpeg|gif)\s') {
        throw 'Unexpected desktop or image dependency in the WASM build'
    }
    cargo build --manifest-path $manifest --target-dir target/compact-build --locked --offline --target wasm32-unknown-unknown --release
    if ($LASTEXITCODE) { throw 'WASM compilation failed' }
    wasm-bindgen --remove-name-section --target web --out-dir pkg target/compact-build/wasm32-unknown-unknown/release/trovepal_web_demo.wasm
    if ($LASTEXITCODE) { throw 'wasm-bindgen failed' }
    Copy-Item index.html,NotoSans-LICENSE -Destination pkg
    $files = 'index.html','NotoSans-LICENSE','trovepal_web_demo.js','trovepal_web_demo_bg.wasm' | ForEach-Object {
        $file = Get-Item -LiteralPath (Join-Path 'pkg' $_)
        [ordered]@{ file = $file.Name; bytes = $file.Length; sha256 = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant() }
    }
    [ordered]@{ rust = '1.99.1'; wasmBindgen = '0.2.130'; files = @($files) } |
        ConvertTo-Json -Depth 4 | Set-Content -LiteralPath pkg/manifest.json -Encoding utf8
} finally {
    $env:RUSTC_BOOTSTRAP = $previous
    $env:PATH = $previousPath
    Pop-Location
}
