# GPUI requests all image codecs directly. Cargo features are additive, so
# default-features = false in the demo alone cannot remove those decoders.
# Build from a private copy of the locked crate, never change the registry.
$ErrorActionPreference = 'Stop'
# Cargo writes UTF-8 JSON, including absolute paths. Decode the stream directly
# instead of using the Windows shell code page (which can corrupt Chinese paths).
$cargoInfo = [Diagnostics.ProcessStartInfo]::new(
    (Get-Command cargo -CommandType Application -ErrorAction Stop).Source,
    'metadata --format-version 1 --locked --filter-platform wasm32-unknown-unknown'
)
$cargoInfo.WorkingDirectory = $PSScriptRoot
$cargoInfo.UseShellExecute = $false
$cargoInfo.RedirectStandardOutput = $true
$cargoInfo.StandardOutputEncoding = [Text.Encoding]::UTF8
$cargoProcess = [Diagnostics.Process]::Start($cargoInfo)
try {
    $metadata = $cargoProcess.StandardOutput.ReadToEnd()
    $cargoProcess.WaitForExit()
    if ($cargoProcess.ExitCode) { throw 'Could not resolve locked GPUI sources' }
} finally {
    $cargoProcess.Dispose()
}
$packages = ($metadata | ConvertFrom-Json).packages
$gpui = @($packages | Where-Object { $_.name -eq 'gpui' })
if ($gpui.Count -ne 1 -or $gpui[0].version -ne '0.3.0') {
    throw 'Review GPUI image features before updating the compact WASM build.'
}

$compact = Join-Path $PSScriptRoot 'target/compact'
if (Test-Path -LiteralPath $compact) {
    Remove-Item -LiteralPath $compact -Recurse -Force
}
$source = Split-Path $gpui[0].manifest_path
$copy = Join-Path $compact 'gpui'
New-Item -ItemType Directory -Path $copy -Force | Out-Null
foreach ($file in 'src', 'build.rs', 'README.md', 'LICENSE-APACHE', 'resources') {
    Copy-Item -LiteralPath (Join-Path $source $file) -Destination $copy -Recurse -Force
}

$upstream = [IO.File]::ReadAllText($gpui[0].manifest_path)
$features = [regex]'(?s)(\[dependencies\.image\]\s+version = "0\.25\.1"\s+features = )\[[^\]]+\](?=\s+default-features = false)'
if ($features.Matches($upstream).Count -ne 1) { throw 'Unexpected GPUI image dependency' }
# The demo only uses PNG and SVG. Keep GPUI's internal entry points for other formats.
$trimmed = $features.Replace($upstream, '$1["png"]')
# Our icons use vector paths only. Keep the native feature set in the graph so
# Cargo can still validate the original cross-platform lockfile with --locked.
$svgDeps = [regex]'(?s)\[dependencies\.resvg\]\s+version = "0\.49"\s+features = \[[^\]]+\]\s+default-features = false'
if ($svgDeps.Matches($trimmed).Count -ne 1) { throw 'Unexpected resvg dependency' }
$trimmed = $trimmed.Replace('[dependencies.resvg]', '[target.''cfg(not(target_family = "wasm"))''.dependencies.resvg]')
$trimmed += @'

[target.'cfg(target_family = "wasm")'.dependencies.resvg]
version = "0.49"
default-features = false
'@
[IO.File]::WriteAllText((Join-Path $copy 'Cargo.toml'), $trimmed)
$svg = Join-Path $copy 'src/svg_renderer.rs'
$renderer = [IO.File]::ReadAllText($svg)
$renderer = $renderer.Replace("    path::Path,`r`n", '').Replace("    path::Path,`n", '')
$renderer = $renderer.Replace('sync::{Arc, LazyLock, OnceLock}', 'sync::Arc')
$renderer = $renderer.Replace("use gpui_util::collections::FxHashMap;`r`n", '').Replace("use gpui_util::collections::FxHashMap;`n", '')
$renderer = $renderer.Replace("use parking_lot::Mutex;`r`n", '').Replace("use parking_lot::Mutex;`n", '')
$renderer = $renderer.Remove($renderer.IndexOf('fn load_bundled_fonts('))
$underlineBlock = [regex]'(?s)fn underline_width\(.*?\n\}'
if ($underlineBlock.Matches($renderer).Count -ne 1) { throw 'Unexpected GPUI underline_width helper' }
$renderer = $underlineBlock.Replace($renderer, 'fn underline_width(_group: &usvg::Group) -> f32 { 0. }')
$fontDbBlock = [regex]'(?s)const MAX_OWNED_FONT_BYTES:.*?(?=fn underline_width\()'
if ($fontDbBlock.Matches($renderer).Count -ne 1) { throw 'Unexpected GPUI FontDatabase block' }
$renderer = $fontDbBlock.Replace($renderer, '')
$emojiBlock = [regex]'(?s)#\[cfg\(target_os = "macos"\)\].*?(?=/// When rendering SVGs)'
if ($emojiBlock.Matches($renderer).Count -ne 1) { throw 'Unexpected GPUI emoji font block' }
$renderer = $emojiBlock.Replace($renderer, '')
$renderer = [regex]::Replace($renderer, '(?s)static SYSTEM_FONT_DB:.*?(?=Self \{\s+asset_source,)', 'let options = usvg::Options::default(); ')
if ($renderer.Contains('fontdb') -or !$renderer.Contains('let options = usvg::Options::default();')) {
    throw 'Unexpected GPUI SVG text renderer'
}
[IO.File]::WriteAllText($svg, $renderer)

$platform = Join-Path $copy 'src/platform.rs'
$code = [IO.File]::ReadAllText($platform)
$code = $code.Replace('use image::codecs::{gif::GifDecoder, webp::WebPDecoder};', '').Replace('DynamicImage, Frame, Rgba', 'DynamicImage, Frame')
$animated = [regex]'(?s)fn decode_animated_frames.*?(?=#\[derive\(Default\)\]\s+struct ImageAssetClaims)'
if ($animated.Matches($code).Count -ne 1) { throw 'Unexpected animated image support' }
$stubs = @'
pub(crate) fn decode_gif_image(_: &[u8]) -> Result<SmallVec<[Frame; 1]>> {
    anyhow::bail!("GIF not supported in browser demo")
}
pub(crate) fn decode_webp_image(_: &[u8]) -> Result<SmallVec<[Frame; 1]>> {
    anyhow::bail!("WebP not supported in browser demo")
}

'@
[IO.File]::WriteAllText($platform, $animated.Replace($code, $stubs))

# Render the atlas on an unattached canvas, including on WebKit without OffscreenCanvas.
$web = @($packages | Where-Object { $_.name -eq 'gpui_platform_web' })
if ($web.Count -ne 1 -or $web[0].version -ne '0.3.0') { throw 'Review GPUI web text rendering' }
$webCopy = Join-Path $compact 'gpui_platform_web'
New-Item -ItemType Directory -Path $webCopy -Force | Out-Null
foreach ($file in 'src', 'LICENSE-APACHE') {
    Copy-Item -LiteralPath (Join-Path (Split-Path $web[0].manifest_path) $file) -Destination $webCopy -Recurse -Force
}
$deps = [IO.File]::ReadAllText($web[0].manifest_path).Replace('"OffscreenCanvasRenderingContext2d"', '"CanvasRenderingContext2d"')
[IO.File]::WriteAllText((Join-Path $webCopy 'Cargo.toml'), $deps)
$textFile = Join-Path $webCopy 'src/canvas_text.rs'
$code = [IO.File]::ReadAllText($textFile)
$ctor = [regex]'(?s)let canvas = OffscreenCanvas::new\(1, 1\).*?;'
if ($ctor.Matches($code).Count -ne 1) { throw 'Unexpected text renderer' }
$dom = @'
let canvas = web_sys::window().and_then(|w| w.document()).context("missing document")?
            .create_element("canvas").map_err(|_| anyhow!("creating text canvas"))?
            .dyn_into::<HtmlCanvasElement>().map_err(|_| anyhow!("invalid text canvas"))?;
        canvas.set_width(1);
        canvas.set_height(1);
'@
$code = $ctor.Replace($code, $dom).Replace('OffscreenCanvasRenderingContext2d', 'CanvasRenderingContext2d').Replace('OffscreenCanvas', 'HtmlCanvasElement')
[IO.File]::WriteAllText($textFile, $code)

$manifest = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'Cargo.toml'))
$manifest = $manifest.Replace('[lib]', "[lib]`npath = `"../../src/lib.rs`"")
$manifest += "`n[patch.crates-io]`ngpui = { path = `"gpui`" }`n"
$manifest += "gpui_platform_web = { path = `"gpui_platform_web`" }`n"
[IO.File]::WriteAllText((Join-Path $compact 'Cargo.toml'), $manifest)

# The registry package was resolved with --locked above. Only its local copy
# has a different source identity. Keep all other pins and use --locked again.
$lock = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'Cargo.lock'))
$registry = [regex]'(name = "gpui(?:_platform_web)?"\r?\nversion = "0\.3\.0"\r?\n)source = "registry\+[^"]+"\r?\nchecksum = "[a-f0-9]{64}"\r?\n'
if ($registry.Matches($lock).Count -ne 2) { throw 'Expected locked GPUI registry entries' }
[IO.File]::WriteAllText((Join-Path $compact 'Cargo.lock'), $registry.Replace($lock, '$1'))
