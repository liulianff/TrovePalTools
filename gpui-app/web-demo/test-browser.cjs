// CI entry point: serve only the built demo, on a private ephemeral loopback port.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { readFile } = require('node:fs/promises');
const { createServer } = require('node:http');
const { once } = require('node:events');
const { join } = require('node:path');

const files = new Map([
  ['/index.html', 'text/html; charset=utf-8'],
  ['/trovepal_web_demo.js', 'application/javascript; charset=utf-8'],
  ['/trovepal_web_demo_bg.wasm', 'application/wasm'],
]);

async function test(url, mode) {
  const child = spawn(process.execPath, [join(__dirname, 'smoke.cjs')], {
    stdio: 'inherit',
    env: { ...process.env, DEMO_CANVAS_URL: url, DEMO_GRAPHICS: mode },
  });
  const [code, signal] = await once(child, 'exit');
  assert.equal(code, 0, 'browser smoke failed (' + mode + '): ' + (signal || code));
}

async function main() {
  const mode = process.argv[2] || 'all';
  assert(['auto', 'webgl', 'none', 'all'].includes(mode), 'expected auto, webgl, none, or all');
  const assets = new Map(await Promise.all([...files].map(async ([path, mime]) =>
    [path, [mime, await readFile(join(__dirname, 'pkg', path.slice(1)))]])));
  const server = createServer((req, res) => {
    if (req.method !== 'GET') { res.writeHead(405).end(); return; }
    const path = req.url.split('?')[0];
    const asset = assets.get(path === '/' ? '/index.html' : path);
    if (!asset) { res.writeHead(404).end(); return; }
    const [mime, bytes] = asset;
    res.writeHead(200, { 'Content-Type': mime, 'Content-Length': bytes.length,
      'Cache-Control': 'no-store', 'X-Content-Type-Options': 'nosniff' }).end(bytes);
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  try {
    const base = 'http://127.0.0.1:' + server.address().port;
    const wasm = await fetch(base + '/trovepal_web_demo_bg.wasm', { method: 'GET' });
    assert.equal(wasm.status, 200);
    assert.equal(wasm.headers.get('content-type'), 'application/wasm');
    await wasm.body.cancel();
    for (const graphics of mode === 'all' ? ['webgl', 'none'] : [mode]) await test(base + '/', graphics);
  } finally {
    server.close();
    server.closeAllConnections();
  }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
