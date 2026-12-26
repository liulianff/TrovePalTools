const assert = require('node:assert/strict');
const { chromium } = require(process.env.PLAYWRIGHT_CORE_PATH || 'playwright-core');
const launch = process.env.DEMO_CANVAS_URL || 'http://127.0.0.1:18941/';
const channel = process.env.DEMO_BROWSER || 'chrome';
const mode = process.env.DEMO_GRAPHICS || 'auto';
const software = process.env.DEMO_SOFTWARE_GPU === '1';

(async () => {
  const browser = await chromium.launch({
    ...(channel === 'playwright' ? {} : { channel }),
    headless: true, args: ['--no-proxy-server',
    ...(mode === 'auto' ? [] : ['--disable-webgpu', '--enable-unsafe-swiftshader']),
    ...(software ? ['--use-angle=swiftshader'] : []),
  ] });
  try {
    const page = await browser.newPage({ viewport: { width: 1160, height: 730 } });
    const external = [], backends = [];
    // Verify actual editor text without touching the operating system clipboard.
    await page.addInitScript(() => {
      if (typeof Clipboard !== 'undefined') {
        Object.defineProperty(Clipboard.prototype, 'writeText', {
          value(text) { window.__demoCopiedText = text; return Promise.resolve(); },
        });
      }
    });
    page.on('request', request => { if (new URL(request.url()).origin !== new URL(launch).origin) external.push(request.url()); });
    page.on('console', msg => { if (/webgpu|webgl/i.test(msg.text())) backends.push(msg.text().split(', limits=')[0]); });
    if (mode !== 'auto') await page.addInitScript(noGraphics => {
      Object.defineProperty(navigator, 'gpu', { value: undefined });
      if (noGraphics) {
        const get = HTMLCanvasElement.prototype.getContext;
        HTMLCanvasElement.prototype.getContext = function (kind, ...args) {
          return /webgl|webgpu/.test(kind) ? null : get.call(this, kind, ...args);
        };
      }
    }, mode === 'none');
    const click = (x, y) => page.mouse.click(x, y);
    const check = substring => page.waitForFunction(s =>
      document.querySelector('#demo-summary').textContent.includes(s), substring, { timeout: 5000 })
        .catch(async error => { throw new Error('Expected '+substring+'; got '+await page.locator('#demo-summary').textContent(), {cause:error}); });
    const load = async name => {
      await page.goto(launch + '?lang=en&theme=dark&page=' + name);
      await page.locator('#status').waitFor({ state: 'detached', timeout: 22000 }); await page.waitForTimeout(150);
    };
    if (mode === 'none') {
      await page.goto(launch);
      await page.waitForFunction(() => document.querySelector('#status')?.textContent.includes('无法加载'), null, { timeout: 22000 });
      assert.deepEqual(external, []);
      assert.equal(await page.locator('#demo-summary').textContent(), '');
      console.log('No WebGPU/WebGL2: error shown, no false ready');
      return;
    }
    const canvasSize = async (width, height) => {
      await page.waitForFunction(({ width, height }) => {
        const canvas = document.querySelector('canvas');
        if (!canvas) return false;
        const rect = canvas.getBoundingClientRect();
        return rect.width === width && rect.height === height && document.documentElement.scrollHeight === height;
      }, { width, height }, { timeout: 5000 });
    };
    await load('unrecognized');
    await canvasSize(1160, 730);
    await page.setViewportSize({ width: 1200, height: 810 }); await canvasSize(1200, 810);
    await page.setViewportSize({ width: 1160, height: 730 }); await canvasSize(1160, 730);
    await check('Showing 8/8 · Enabled 4');
    await click(371, 140); await check('SteamPTS');
    await click(295, 140); await check('SteamLive');
    await click(1068, 216); await check('· date');
    await click(1015, 216); await check('· name');
    await click(483, 250); await check('Showing 1/8');
    await click(273, 250); await check('Showing 8/8');
    await click(758, 216); await check('Showing 2/8');
    await click(758, 216); await check('Showing 8/8');
    await click(341, 216); await page.keyboard.type('loot'); await check('Showing 1/8');
    await click(1056, 336); await check('Enabled 5');
    await click(72, 124); await check('Translations');
    await click(73, 236); await check('Showing 1/8 · Enabled 5');
    await click(341, 216); await page.keyboard.press('Control+a'); await page.keyboard.insertText('地图');
    await check('Showing 1/8 · Enabled 5');
    await page.keyboard.press('Control+a'); await page.keyboard.insertText('none');
    await check('Showing 0/8');
    await click(1112, 216); await check('Showing 8/8 · Enabled 4');
    const expectNoDialog = async label => page.waitForFunction(s =>
      !document.querySelector('#demo-summary').textContent.includes(s), label, { timeout: 5000 });
    const clickSettled = async (x, y) => { await click(x, y); await page.waitForTimeout(390); };
    const editorText = async (x, y) => {
      await page.evaluate(() => { delete window.__demoCopiedText; });
      await click(x, y);
      await page.keyboard.press('Control+a');
      await page.keyboard.press('Control+c');
      await page.waitForFunction(() => typeof window.__demoCopiedText === 'string', null, { timeout: 5000 });
      return page.evaluate(() => window.__demoCopiedText);
    };
    await click(1056, 402); await check('Enabled 5');
    await clickSettled(1056, 599); await check('Conflict confirmation: hud / map');
    await page.keyboard.press('Escape');
    await expectNoDialog('Conflict confirmation'); await check('Enabled 5');
    await clickSettled(1056, 599); await check('Enabled 5');
    await click(732, 435); await check('Enabled 6'); await expectNoDialog('Conflict confirmation');
    await click(1076, 680); await check('Enabled 5');

    await clickSettled(969, 65); await check('Configuration manager');
    await clickSettled(832, 244); await check('Configuration editor: map');
    await page.keyboard.press('Escape'); await check('Configuration manager');
    await page.keyboard.press('Escape'); await expectNoDialog('Configuration manager');
    await clickSettled(980, 336); await check('Configuration editor: type · Saved · Backups 0');
    const stock = await editorText(393, 344);
    assert.match(stock, /scale=1\.0/);
    await page.keyboard.insertText('visible=false; scale=2.0'); await check('Unsaved');
    const edited = await editorText(393, 344);
    assert.equal(edited, 'visible=false; scale=2.0');
    await click(850, 496); await check('Saved · Backups 1');
    await clickSettled(333, 496);
    await click(834, 478); await check('Saved · Backups 2');
    assert.equal(await editorText(393, 300), stock);
    await page.keyboard.insertText('unsaved'); await check('Unsaved');
    await page.keyboard.press('Escape'); await expectNoDialog('Configuration editor');
    await clickSettled(980, 336); await check('Saved · Backups 2');
    assert.equal(await editorText(393, 344), stock);
    await page.keyboard.press('Escape'); await expectNoDialog('Configuration editor');

    await clickSettled(1092, 336); await check('Delete confirmation: type');
    // Clicking a sidebar item through the scrim must only dismiss the dialog.
    await click(71, 125); await expectNoDialog('Delete confirmation'); await check('Showing 8/8');
    await clickSettled(1092, 336); await check('Delete confirmation: type');
    await click(750, 436); await check('Showing 7/7 · Enabled 5');
    await click(372, 140); await check('Showing 8/8 · Enabled 4 · SteamPTS');
    await click(294, 140); await check('Showing 7/7 · Enabled 5 · SteamLive');
    await page.reload(); await check('Showing 8/8 · Enabled 4');

    await load('main');
    await click(1000, 154); await check('SteamPTS');
    await click(326, 549); await check('SteamPTS · 1');
    await click(1072, 220); await check('Simulation ');
    await click(1072, 220); await check('cancelled');
    await click(1075, 289); await check('Simulated failure');
    await click(1072, 220); await check('Simulation complete');
    await click(1072, 220); await click(72, 185); await check('Launcher');
    await click(72, 124); await check('Ready');
    await page.waitForTimeout(1000); await check('Ready');
    await click(850, 549); await check('Game font 2');
    await click(850, 515); await check('Game font 1');
    await click(1096, 474); await check('Game font 5');
    await click(910, 154); await check('SteamLive · 0 · Game font 1');
    await click(1000, 154); await check('SteamPTS · 1 · Game font 5');
    await load('fonts'); await check('Translations');
    assert.equal(await page.locator('#demo-summary').getAttribute('data-page'), 'main');

    await load('online'); await check('Showing 2');
    await click(314,175); await check('Showing 1');
    await click(264,175); await check('Showing 2');
    await click(650,139); await page.keyboard.type('HUD'); await check('Showing 1');
    await page.keyboard.press('Control+a'); await page.keyboard.press('Backspace'); await check('Showing 2');
    await page.waitForTimeout(150);
    await click(1090,285); await page.waitForTimeout(150);
    await click(976,336); await check('Simulated failure');
    await click(896,336); await check('Simulation complete');
    await click(1054,251); await check('already installed');
    await click(1024,336); await check('Showing 1/9 · Enabled 4 · SteamLive');
    await click(1056,336); await check('Showing 1/9 · Enabled 5');
    await click(372,140); await check('Showing 0/8 · Enabled 4 · SteamPTS');
    await click(294,140); await check('Showing 1/9 · Enabled 5 · SteamLive');
    await clickSettled(1092,336); await check('Delete confirmation: atlas');
    await click(750,436); await check('Showing 0/8 · Enabled 4');
    await click(73,296); await check('Showing 2');
    await click(1054,251); await check('Simulation complete');
    await click(1024,336); await check('Showing 1/9 · Enabled 4');
    await click(1112,216); await check('Showing 8/8 · Enabled 4');
    await click(73,296); await check('Showing 2');
    await click(1080,173); await check('The catalog is empty');
    await click(1080,173); await check('Showing 2');

    // Set the install destination independently of the local library tab.
    await click(72,124); await check('Translations');
    await click(1000,154); await check('SteamPTS');
    await click(73,296); await check('Showing 2');
    await click(1054,251); await check('Simulation complete');
    await click(1024,336); await check('Showing 1/9 · Enabled 4 · SteamPTS');
    await click(294,140); await check('Showing 0/8 · Enabled 4 · SteamLive');
    await load('launch');
    await click(785,183); await check('Sample B / Default');
    await click(929,183); await check('Sample B / Windowed');
    await click(1061,183); await check('Simulation complete');
    await click(1058,422); await check('· install');
    await load('settings');
    await check('refined · Dark');
    await check('· general');
    await click(354,141); await check('· accel');
    await click(528,141); await check('· install');
    await click(598,141); await check('· data');
    await click(441,141); await check('· look');
    await click(1104,401); await check('refined · Light');
    await click(1091,343); await check('prism · Light');
    await page.reload(); await check('refined · Dark');
    await check('· general');

    await load('about');
    await click(844,270); await check('Simulation complete');

    for (const skin of ['refined', 'prism']) {
      for (const name of ['main','mods','online','launch','settings','about']) {
        await page.goto(launch + '?page=' + name + '&theme=dark&skin=' + skin);
        await page.locator('#status').waitFor({state:'detached',timeout:22000});
        await canvasSize(1160,730);
        assert.equal(await page.locator('#demo-summary').getAttribute('data-page'),name);
        if (process.env.DEMO_SCREENSHOTS) await page.screenshot({path:
          require('node:path').join(process.env.DEMO_SCREENSHOTS,'parity-'+channel+'-'+mode+'-'+skin+'-'+name+'.png')});
      }
    }
    assert.deepEqual(external, []);
    if (mode === 'webgl') assert(backends.some(log => /selected=Gl\b|initialized successfully with Gl\b/.test(log)),
      'Forced fallback did not report a WebGL2 renderer: ' + backends.join('; '));
    console.log(JSON.stringify({ channel, mode, backends: [...new Set(backends)],
      cases: ['unknown page', 'canvas size and resize', 'target', 'sort', 'conflict filter', 'tags', 'English and Chinese search', 'empty results', 'toggle', 'cross-page state', 'reset', 'conflict cancel and confirm', 'configuration manager and editor', 'real editor text backup/restore', 'unsaved discard', 'delete cancel and confirm', 'target isolation', 'undo', 'cancel', 'retry', 'leave page', 'install to local library', 'installed mod toggle/delete/reinstall/reset', 'duplicate', 'empty catalog', 'launcher', 'settings tabs', 'about update', 'inline fonts and old link','all pages in both skins', 'skin', 'theme', 'refresh reset', 'no external requests'] }));
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
