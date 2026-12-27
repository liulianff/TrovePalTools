# TrovePal Tools GPUI 浏览器演示

独立 Rust workspace，只复用桌面绘制模块。所有模组、汉化和启动操作都是内存模拟；不访问游戏目录、不写配置、不调用生产接口。刷新恢复初始状态。网站工具栏与演示侧栏共享同一个 iframe，切页保留状态。刷新或另开窗口会启动新会话。

## 本地运行

先准备 Rust 1.100.1 和 wasm-bindgen-cli 0.2.130。在本目录打开 PowerShell：

~~~
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
./check.ps1
python -m http.server 18941 --bind 127.0.0.1 --directory pkg
~~~

访问 http://127.0.0.1:18941/?page=mods&theme=dark 。page 允许 main、mods、online、launch、settings、about。原有 page=fonts 链接自动显示 main，其他未知值回到 mods；theme=light 显示浅色，lang=en 切英文。内嵌 Noto Sans 使用随包许可，中文通过系统 Canvas 字体回退。

check.ps1 检查格式、WASM 运行时依赖，再用固定的工具链构建 pkg/ 并写出 SHA-256 和大小。Windows 宿主的 embed-resource 构建依赖可能带 winreg，不链接到 WASM。构建只对 wasm_thread 临时设置 RUSTC_BOOTSTRAP，并恢复进程环境。

## 界面字体

汉化更新页默认模拟已更新至 3.6.4。三个安装目标各自保留语言、模拟下载和导入的字体，上传按钮只添加内存示例，不访问文件选择器。模拟检查成功后刷新本地时间。没有独立的预览页。网页界面嵌入 NotoSans-UI.ttf，保留拉丁字母、组合音标、常用希腊和西里尔字母、标点及源码用到的原字体字符。中文仍用 Canvas 回退。少见音标、历史字母等未收录字符在自由输入时可能缺字。

原始 NotoSans-Regular.ttf 和 NotoSans-LICENSE 保留用于再生成。在本目录用安装了 fonttools 4.64.0 的 Python 执行 python subset-font.py 可重新生成。新增语言或特殊字符后要检查字形覆盖，并随源码一起更新 NotoSans-UI.ttf。常规构建直接使用生成好的字体，无需 Python。

## 网站本地预览

完成上面的 WASM 构建后，从仓库的 web/ 目录运行：

~~~
npm run build
npm run preview -- --host 127.0.0.1 --port 18940 --strictPort
~~~

打开 http://127.0.0.1:18940/app#appd-demo 可切换六页截图。只有点击「开始实机演示」才挂载 GPUI 并下载 WASM，初始页面沿用当前截图。刷新后恢复截图模式。首页使用静态截图，点击预览会通过 /app?page=online#appd-demo 等链接直达对应页面。手机、平板和宽度不超过 900px 的窗口显示可放大的六页截图。桌面加载失败时可以重试。

网站的 npm run dev 和 npm run build 都会验证并复制 pkg 到 web/public/app-demo-gpui。没有 pkg/manifest.json 时脚本会通过 pwsh 调用 build.ps1，需要上述工具链。也可以先将 CI 产物解压到 pkg。修改演示源码后先重新运行 check.ps1，已有清单只校验包内文件的一致性。

安装包由后端提供，目前仅支持 Windows 10 / 11 x64。是否展示安装包取决于设备和系统，与截图断点分开判断。浏览器可能隐去架构信息，无法确认架构时 Windows 安装包不标记为推荐。

## 传输压缩和缓存

发布构建采用 Rust `opt-level = "z"`、跨 crate LTO 和单代码生成单元。完整构建耗时会增加。更换编译参数后应比较压缩体积、截图和真实交互。

通过 `check.ps1` 或 `build.ps1` 构建发布包。`prepare-compact.ps1` 使用 Cargo 锁定的 `gpui` 0.3.0 源码在 `target/compact` 生成局部副本，品牌图仅保留 PNG 解码，SVG 仅使用矢量路径，禁用 SVG 内嵌的位图及文本解析。网页字形由 `gpui_platform_web` 0.3.0 的本地副本通过不挂载到页面的 DOM Canvas 2D 绘制，兼容缺少 OffscreenCanvas 的浏览器。启动先检查字形像素能否读回。两个副本只在构建目录生效，桌面依赖和 Cargo 注册表保持原样。直接运行 cargo build 会绕过这些网页适配。升级 GPUI 或引入新图片格式时，应复核这个列表并重新验证网页截图。

演示 HTML 并行加载版本化 JS 和 WASM，将唯一的 fetch 响应交给 wasm-bindgen 初始化。网站构建为版本化的 JS 和 WASM 生成原文件、`.gz` 与 `.br`。预算检查会分别解压核对内容。Vite 预览或 Python 静态服务不保证协商压缩。

根目录 `deploy.ps1` 先上传版本目录，再更新清单和入口。发布前先运行上面的 WASM 构建，网站构建会校验包内文件。旧版本目录保留以兼容缓存页面。

服务器按浏览器的 `Accept-Encoding` 协商同一 URL，优先提供 Brotli，保留 gzip 和原始响应。响应设置 `Vary: Accept-Encoding` 和对应的 `Content-Encoding`，未压缩时省略后者。保持 WASM 的 `Content-Type: application/wasm`。只对哈希目录设置长缓存和 immutable，入口与清单重新验证。支持 gzip_static 的源站可直接使用 gzip 版本，Brotli 需静态 Brotli 模块或相应 CDN 配置。

## 复测及发布前检查

- CI：构建后可直接运行 `node test-browser.cjs`，脚本用随机本地端口托管 `pkg/`，验证 WASM MIME、软件 WebGL2 和无可用图形后端时的错误提示。使用预装 Chrome 时可设 `DEMO_BROWSER=chrome`；托管 CI 固定 Playwright 版本及其 Headless Shell。可传入 `auto`、`webgl` 或 `none` 单独跑一项。
- 发布包体积：在 `web/` 下构建并压缩 GPUI 资源后，运行 `node scripts/check-perf-budget.mjs --gpui-only`。CI 可独立执行这项检查，不要求安装网站的外部本地源码依赖。
- 画布：本目录运行 node smoke.cjs。测试使用固定 1160×730 视口；需要可解析的 playwright-core，可通过 PLAYWRIGHT_CORE_PATH 指向已装模块。DEMO_GRAPHICS=webgl 强制回退，none 验证初始化失败。
- 网站：在 web/ 运行 node scripts/smoke-app-demo-gpui.cjs。DEMO_BROWSER=msedge 复测 Edge；DEMO_TIMEOUT=1 实测 20 秒超时。
- 正式部署前确认 WASM MIME 是 application/wasm。先发布完整的内容哈希资源（含 gzip）再打开入口，保留旧版和截图。版本目录长缓存，index.html 和清单短缓存。不要对外暴露本地预览服务。
- Windows Playwright Firefox 和 WebKit 的兼容性检查包含真实字形读回、单次 WASM 请求、禁用 2D 后阻止就绪、切页、重试和窄屏回退。在 web/ 运行 node scripts/smoke-app-demo-browser-compat.cjs firefox ready 和 node scripts/smoke-app-demo-browser-compat.cjs webkit ready。真实 Safari、中文输入法组合和完整键盘／屏幕阅读器操作仍待验收。

## 源站发布前验收

本项目的部署预设只有生产 `.cn` / `.com`；不要用它们代替独立测试站点。从 `web/` 目录指向已部署**同一份构建**的测试源站：

~~~powershell
node scripts/verify-app-demo-gpui.mjs https://<staging-origin> dist --matrix
~~~

`--matrix` 分别发出 Brotli 优先、仅 gzip 和未压缩三种请求。要求提供 Brotli 的端点加 `--require-brotli`；只支持静态 gzip 的端点可回退为 gzip。脚本是只读的；核对本地与远端清单、解压后 SHA-256、MIME、压缩协商、入口短缓存、版本目录一年缓存，以及缺失 WASM 确实返回 404。逐个检查独立源站和其 CDN 边缘，不把回环测试当成线上 CDN 结果。

### Nginx / OpenResty 配置参考

在测试站已有的站点根目录和 `types` 表下合并下面规则。确认 `.wasm` 为 `application/wasm`，不要用片段替换完整的 MIME 表。仅装有静态 Brotli 模块的站点启用 `brotli_static on`；没有模块时保留 `gzip_static on`。合并前还要保留站点已有安全响应头：Nginx 的位置内 `add_header` 可能覆盖继承的上层头。确保没有更优先的位置把此目录回退到网站 HTML。

~~~nginx
# gzip_static on;
# gzip_vary on;
# brotli_static on; # Only with the module loaded.
location = /app-demo-gpui/index.html {
    try_files $uri =404;
    add_header Cache-Control "no-cache";
}
location = /app-demo-gpui/manifest.json {
    try_files $uri =404;
    add_header Cache-Control "no-cache";
}
location ~ "^/app-demo-gpui/[a-f0-9]{20}/(?:trovepal_web_demo[.]js|trovepal_web_demo_bg[.]wasm|NotoSans-LICENSE)$" {
    try_files $uri =404;
    add_header Cache-Control "public, max-age=31536000, immutable";
    add_header Vary Accept-Encoding always;
}
location /app-demo-gpui/ { return 404; }
~~~

限制 CDN 长缓存到版本目录；入口、清单要重新验证或不超过 60 秒。先上传新版本目录并保留旧目录，再发布入口。测试站确认通过后才准备生产切换；需要回退时恢复上一份完整网站构建及其匹配的演示入口。

## 在线模组与本地列表联动

1. 在汉化更新页选择安装目标，默认 Steam Live。模组管理页的目标切换只影响查看的库。
2. 进入在线模组，模拟下载星界图集或月影界面。成功后点「在模组管理中查看」，会定位到目标库并搜索该模组。新装模组默认停用。
3. 清空搜索可查看整个库。尝试启用、配置、删除和重新安装。重置只影响当前查看的库。取消、失败或安装过程中离页不会加入模组。

## 桌面视觉基线

桌面端升级至 GPUI Kit 1.0.0 后，已核对两套皮肤、深浅主题的六个页面及退出和冲突弹窗，
并更新 `source` 中受影响的文件记录。`captures` 和 `scaled` 仍保存 0.9.1 演示版的历史截图摘要。
当前桌面侧栏和关于页已加入反馈入口，复拍还会受鼠标悬停和样例目录路径影响。
对照新版桌面时请单独审阅这些差异。

在本目录运行 python check-desktop.py 校验桌面绘制源码，换行符统一为 LF。Windows 隔离测试程序生成的 32 张原始截图可通过 python check-desktop.py --shots <目录> 复核，另用 --scaled <目录> 校验已更新首页、DPI 及切换后的 16 张截图，可同时指定两个目录。像素比较依赖 Pillow。基线文件为 desktop-baseline.json。CI 默认只做源码检查，无法代替在相同系统、字体和缩放下的截图比较。

有意修改桌面 UI 时，先用相同数据对照旧版，审阅两个皮肤的深浅色、六页及退出和冲突弹窗，再更新受影响的基线条目。网页改动请限定在 web-demo 目录或网站代码中。不要为通过检查而整批重写哈希。
