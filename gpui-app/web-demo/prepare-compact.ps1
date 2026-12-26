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
$gpui = @($packages | Where-Object { $_.name -eq 'gpui-pre' })
if ($gpui.Count -ne 1 -or $gpui[0].version -ne '0.3.12') {
    throw 'Review GPUI image features before updating the compact WASM build.'
}

$compact = Join-Path $PSScriptRoot 'target/compact'
$source = Split-Path $gpui[0].manifest_path
$copy = Join-Path $compact 'gpui-pre'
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
$svgDeps = [regex]'(?s)\[dependencies\.resvg\]\s+version = "0\.46\.0"\s+features = \[[^\]]+\]\s+default-features = false'
if ($svgDeps.Matches($trimmed).Count -ne 1) { throw 'Unexpected resvg dependency' }
$trimmed = $trimmed.Replace('[dependencies.resvg]', '[target.''cfg(not(target_family = "wasm"))''.dependencies.resvg]')
$trimmed += @'

[target.'cfg(target_family = "wasm")'.dependencies.resvg]
version = "0.46.0"
default-features = false
'@
[IO.File]::WriteAllText((Join-Path $copy 'Cargo.toml'), $trimmed)
$svg = Join-Path $copy 'src/svg_renderer.rs'
$renderer = [IO.File]::ReadAllText($svg)
$renderer = $renderer.Replace('sync::{Arc, LazyLock, OnceLock}', 'sync::Arc')
$renderer = $renderer.Remove($renderer.IndexOf('fn load_bundled_fonts('))
$renderer = $renderer.Remove($renderer.IndexOf('#[cfg(target_os = "macos")]'), $renderer.IndexOf('/// When rendering SVGs') - $renderer.IndexOf('#[cfg(target_os = "macos")]'))
$renderer = [regex]::Replace($renderer, '(?s)static SYSTEM_FONT_DB:.*?(?=Self \{\s+asset_source,)', 'let options = usvg::Options::default(); ')
if ($renderer.Contains('fontdb') -or !$renderer.Contains('let options = usvg::Options::default();')) {
    throw 'Unexpected GPUI SVG text renderer'
}
[IO.File]::WriteAllText($svg, $renderer)

$platform = Join-Path $copy 'src/platform.rs'
$code = [IO.File]::ReadAllText($platform)
$code = $code.Replace('use image::codecs::{gif::GifDecoder, webp::WebPDecoder};', '').Replace('DynamicImage, Frame, Rgba','DynamicImage, Frame')
$animated = [regex]'(?s)fn decode_animated_frames.*?(?=impl Hash for Image )'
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
$web = @($packages | Where-Object { $_.name -eq 'gpui-pre-web' })
if ($web.Count -ne 1 -or $web[0].version -ne '0.3.12') { throw 'Review GPUI web text rendering' }
$webCopy = Join-Path $compact 'gpui-pre-web'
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
$code = $ctor.Replace($code, $dom).Replace('OffscreenCanvasRenderingContext2d','CanvasRenderingContext2d').Replace('OffscreenCanvas','HtmlCanvasElement')
[IO.File]::WriteAllText($textFile, $code)

$manifest = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'Cargo.toml'))
$manifest = $manifest.Replace('[lib]', "[lib]`npath = `"../../src/lib.rs`"")
$manifest += "`n[patch.crates-io]`ngpui-pre = { path = `"gpui-pre`" }`n"
$manifest += "gpui-pre-web = { path = `"gpui-pre-web`" }`n"
[IO.File]::WriteAllText((Join-Path $compact 'Cargo.toml'), $manifest)

# The registry package was resolved with --locked above. Only its local copy
# has a different source identity. Keep all other pins and use --locked again.
$lock = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'Cargo.lock'))
$registry = [regex]'(name = "gpui-pre(?:-web)?"\r?\nversion = "0\.3\.12"\r?\n)source = "registry\+[^"]+"\r?\nchecksum = "[a-f0-9]{64}"\r?\n'
if ($registry.Matches($lock).Count -ne 2) { throw 'Expected locked GPUI registry entries' }
[IO.File]::WriteAllText((Join-Path $compact 'Cargo.lock'), $registry.Replace($lock, '$1'))
