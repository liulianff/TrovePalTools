# GPUI Kit 版 TrovePal Tools

mygo（Go + 自绘）的界面迁移到 [GPUI Kit](https://gpui-kit.com) 的工程。
域逻辑不重写，直接复用 `tauri-app/src-tauri` 的 Rust 实现。

## 一、tauri 代码能复用多少（实测，不是估算）

| 项目 | 结论 |
|---|---|
| 域模块（23 个里的 22 个） | **原样复用，零改动** |
| 复用行数 | **6922 / 8969 行 = 77%** |
| 编译验证 | `cargo check -p trovepal-core` 通过，**不依赖 tauri** |
| 唯一耦合点 | `selfupdate.rs`（556 行）依赖 `tauri-plugin-updater`，未搬 |
| 需要重写的 | `lib.rs` 的 67 个 `#[tauri::command]` → 58 个服务方法（同一套逻辑，去掉 `State`/`AppHandle`） |

能这样搬的原因：22 个模块之间只通过 `crate::<module>` 互相引用，
`tauri::` 只出现在 `selfupdate.rs` 里。所以整棵域依赖树可以平移到新 crate，
模块名不变，`crate::util` 这类路径继续成立。

## 二、工程结构

```
gpui-app/
├── Cargo.toml                 # workspace
├── scripts/release-update.ps1 # 发版：改版本 → 构建 → 命名 → minisign 签名 →（可选）上传
├── crates/core/               # trovepal-core：域 + 服务层 + 平台能力，不依赖任何 UI 框架
│   ├── src/*.rs               # 22 个模块原样搬自 tauri
│   ├── src/service.rs         # 服务层：58 个方法 + 事件队列
│   ├── src/tray.rs            # 托盘 / 气泡 / 主窗口显示隐藏
│   ├── src/nav.rs             # 单实例转交 + trovepal:// 协议
│   ├── src/selfupdate.rs      # 检查 / 下载 / 验签 / 拉起辅助进程
│   ├── assets/tray.ico        # 托盘图标（内嵌）
│   └── locales/*.json         # i18n 词条（include_str! 相对路径，必须同 crate 内）
└── crates/app/                # trovepal-app：GPUI Kit 界面
    ├── src/main.rs            # 主题 / 窗口 / 根视图 / 单实例
    ├── src/shell.rs           # 侧栏、状态栏、后台时钟、操作
    ├── src/overlay.rs         # 弹窗视觉基础（遮罩 / 面板 / 标题 / 按钮行）
    ├── src/prompts.rs         # 6 个弹窗 + toast 队列
    ├── src/thumbs.rs          # 缩略图与大图解码（降采样）
    └── src/pages/             # home / mods / settings / about
```

分层遵守 GPUI Kit 的 Coding Guides：域与服务在 `core`，界面在 `app`；
`app` 只依赖 `core`，`core` 不知道 GPUI 的存在。

### 域层与 UI 的解耦方式

tauri 版用 `app.emit("state", ...)` 把后台进度推给前端。这里是事件队列：

```rust
pub enum Event { State(State), NewVersion(String), GameConfirm(String), ModsChanged(String) }
```

UI 每 400ms 从 `Service::drain_events()` 取一次（`State` 只保留最新一条），
同时比对 `Service::state()` 的相位。**域层不回调 UI**，避免后台线程碰 UI 上下文。
托盘事件走同一套模式（`tray::drain()`）。

## 三、完成度

功能层面 **mygo 有的都搬完了**，服务层 58 个方法全部接到界面。

| 组 | 项 |
|---|---|
| 汉化更新 | 状态徽标、当前/最新版本、进度条、检查、下载、`wait-game` 的继续/取消、安装目标切换、游戏语言、字体摘要 |
| 模组管理 | 101 行搜索、启禁、删除（行内二次确认）、冲突标记、缩略图、大图预览、配置编辑（对话框内 Textarea）、配置备份/恢复/删除、打开目录、拖放 `.tmod`/`.cfg`/压缩包导入、游戏运行门 |
| 字体 | 15 个内置字体下载/启用/删除、拖入 `.ttf/.otf/.ttc`、待选字体浮层、**字体预览**（字节注册进文本系统后渲染样例） |
| 语言 | 切换（带游戏运行确认）、删除空语言包 |
| 设置 | 主题、界面动画、目标切换、自定义 Live/PTS 路径、自动获取目录、开机自启、用户数据、Inno 旧版卸载、Go/Wails 残留卸载 |
| 关于 | 版本、后端线路、外链、**应用内自更新** |
| 交互 | 6 个弹窗（退出/下载前游戏/切语言前游戏/危险确认/更新提示/首启门）、toast 队列、切页动画、Ctrl+1..4 与 Ctrl+T |
| 平台 | 系统托盘（含右键菜单）、托盘气泡通知、关窗收到托盘、单实例转交、`trovepal://` 协议唤起 |

## 四、平台能力怎么实现的

GPUI 不提供这些，所以都在 `crates/core` 里自己写：

| 能力 | 实现 | 文件 |
|---|---|---|
| 托盘 + 菜单 + 气泡 | 独立隐藏窗口 + 自己的消息循环线程，`Shell_NotifyIconW` 挂上去；点击/菜单项 push 到队列，UI 的 400ms 时钟去取 | `tray.rs` |
| 显示/隐藏主窗口 | GPUI 拿不到 HWND，按「本进程 + 非托盘窗口 + 有标题」枚举顶层窗口并缓存 | `tray.rs` |
| 关窗收到托盘 | `window.on_window_should_close` 返回 false 并 `ShowWindow(SW_HIDE)`，同时 `suspend_mods_watch` | `shell.rs` |
| 单实例转交 | 互斥体 + 约定文件 `%LOCALAPPDATA%\TrovePalTools\nav-pending.txt`，第二个实例写目标后退出 | `nav.rs` |
| `trovepal://` 唤起 | `HKCU\Software\Classes\trovepal` + 启动参数解析（`trovepal://mods`、`--page=mods`） | `nav.rs` |
| 自更新 | `/api/public/app/gpui/latest` → 下载 → SHA-256 + minisign 验签 → 落盘 → 拉起辅助进程换文件重启 | `selfupdate.rs`、`update_helper.rs` |

## 五、自更新与发版

信任链与 tauri 版相同：制品由 minisign 私钥签名，公钥内嵌在应用里
（`selfupdate.rs` 的 `PUBKEY_B64`，与 `tauri.conf.json` 的 `pubkey` 是同一把），
服务器只转发 `.sig` 文件。制品走独立通道 `app/gpui/*`，不会覆盖 Wails / Tauri 的制品。

```
cd gpui-app
.\scripts\release-update.ps1 -Version 1.0.3            # 改版本 + 构建 + 签名
.\scripts\release-update.ps1 -Version 1.0.3 -Upload    # 顺带 scp 上传（先 exe 后 sig）
.\scripts\release-update.ps1 -SkipBuild                # 只重签名
```

脚本会同时改 `Cargo.toml` 的 `workspace.package.version` 与 `service.rs` 的
`APP_VERSION`（客户端用它比较版本），签名后立刻校验 `.sig` 是「单行 base64」——
客户端只吃这个形态（minisign 原文也接受，两种都兼容）。

## 六、已知问题与近似项

1. 缩略图仍是「进模组页后一次性排全部解码任务」，没做「只解码可见范围」；
   浏览中后段滚动时会有一次 CPU 尖峰。
2. 正式 `release`（full LTO）构建超过 30 分钟，发版前单独跑；日常用 `fast`。
3. 拖放安装、待选字体浮层只做了编译验证——自动化只能模拟点击，拖拽与「真实装一次语言包」没有覆盖。
4. **与 mygo 的形态差异（GPUI 能力边界）**：
   - 无 transform：贴纸风倾斜（品牌 logo/贴纸徽章/装饰图标块）、下拉箭头旋转、
     硬阴影的悬停位移 (-1,-1) 与按压位移 (+2,+2) 均略去（阴影本身保留）；
   - **Snap Layouts 已支持（11-13）**：标题栏拖动区/最小化/最大化按钮经 gpui 的
     `window_control_area()` 标成原生控制区（HTCAPTION/HTMINBUTTON/HTMAXBUTTON）——
     悬停最大化出 Win11 Snap 面板、拖动走系统通道（拖到屏幕边缘分屏、双击原生最大化）；
     ✕ 与主题钮保持 client 点击（✕=ask_quit 二选一弹窗，主题=切换明暗）
   - 无样式过渡：悬停/按压 120ms 颜色与阴影插值改为状态直切；开关旋钮滑动、
     进度条宽度 320ms 过渡直接就位；主题切换 460ms 圆形揭幕未做（直接换肤）；
   - toast 文本不可选中；下拉菜单（模组状态/分类）用分段控件与 chips 等价替代；
   - 自定义路径保留显式「保存」按钮（GPUI Input 无防抖事件回调，mygo 是键入即存）；
   - 应用自更新无下载进度事件，Installing 阶段用不定态进度条近似；
   - mygo 的 `settings.currentTargetDesc` 等键已对齐；`GetAppReleases` 后端方法未接（mygo UI 亦未调用）。
5. 模组页状态/分类筛选用分段控件 + 分类 chips 替代 mygo 的下拉菜单——功能一致
   （全部/已启用 n/已禁用 n、全部+7 分类、冲突片、排序翻转、作者筛选、清除筛选全都有）。

## 七、构建与调试

桌面端使用 GPUI Kit 1.0.0 和 GPUI 0.3.0。请从 `gpui-app` 目录运行 Cargo，
让 rustup 选用 Rust 1.100.1。上游宏使用了 Rust 1.99.1 尚未稳定的 `str::trim_prefix`。
升级时需同步 `vendor/gpui_platform_windows` 的移动窗口和文件拖入补丁，
以及 `vendor/gpui-base` 的配置编辑器高亮补丁。运行 `scripts/check.ps1` 检查。

`web-demo` 是独立工作区，沿用 GPUI Kit 0.9.1、Rust 1.99.1 和 wasm-bindgen 0.2.130。
修改共享控件时请分别检查桌面端和 WASM 目标。

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cd gpui-app
cargo build -p trovepal-app                 # 调试版（带控制台）
cargo build --profile fast -p trovepal-app  # GUI 子系统 + thin LTO，用于截图 / 测内存 / 发版
cargo test -p trovepal-core                 # 8 个单元测试
```

调试/截图钩子（都只读环境变量，不影响正常启动）：

| 变量 | 作用 |
|---|---|
| `TROVEPAL_START=mods` / `settings` / `about` | 直接落在某个页面 |
| `TROVEPAL_EXPAND=<模组名>` | 启动即展开该行（含配置备份列表） |
| `TROVEPAL_DEMO=quit` / `confirm` / `gate` / `update` / `game` | 启动即打开对应弹窗 |
| `TROVEPAL_FONT=<字体文件名>` | 启动即打开该字体的预览浮层 |

## 八、实测（`fast` profile，单进程，3 轮中位）

| 项 | GPUI 版 | mygo 对照 | 差异 |
|---|---|---|---|
| 出窗耗时 | 344 ms | 220 ms | +124 ms |
| 主页工作集 | **63.1 MB** | 106.5 MB | **−41%** |
| 主页私有提交 | 71.1 MB | 141.3 MB | −50% |
| 模组页工作集 | **92.3 MB** | 128.7 MB | **−28%** |
| 模组页私有提交 | 104.5 MB | 171.8 MB | −39% |
| 线程 | 39 | 81 | |
| 10 秒 CPU（主页） | 0.52–0.69 s | 0.67 s | 相当 |

模组页比主页多 29 MB：101 张缩略图的 GPU 纹理 + 列表行元素。出窗慢 124 ms 来自
D3D 设备与 shader 初始化。

## 九、样式与皮肤

`crates/app/src/theme.rs` 维护与 mygo `palette.go` 逐项对齐的 4 套色板
（refined 暗金细线 / prism 紫贴纸 × 明暗），启动与切换时整套覆盖框架 `Theme`
（颜色、圆角、字号，含 `tokens` 同步——组件绘制读的是 tokens）。

- **侧栏**：品牌头 + 彩虹条（prism）+ 导航行（图标 / 标题 / 副标题 / 快捷键，选中左侧金条）+ 底部四项
- **标题栏**：系统标题栏已去掉（`appears_transparent: true`），38px 自绘：
  logo + 应用名 + 页面名 + 最小化/最大化/关闭；空白处拖动，双击最大化
- **皮肤切换**：设置页「外观与语言 → 界面皮肤」分段（默认风格 / 贴纸风格），
  持久化到 `%LOCALAPPDATA%\TrovePalTools\gpui-ui.json`（不写三版共用的 configure.ini）
- **进度条**：自绘（轨道 + accent 填充），不再用组件默认的 20% 透明轨道
- **tone 体系**：`Tone` 枚举 + `tone_colors()`（文字/边框/淡底三件套），相位徽章、
  状态点、弹窗图标全部走它；prism 下自动换成 tint 积木色
- **卡片**：对齐 mygo `panel()`——refined 圆角 8 细线；prism 圆角 20 + 2px 描边 + 4px 硬阴影
- **状态栏**：忙碌相位状态点 1.2s 三角波脉冲（prism 8px+描边）、竖分隔线、mono 版本号、
  「发现新版本 vX」可点提示（启动 30s 后静默检查应用更新）；prism 32px 高 + 2px 上边
- **widgets.rs（P2 组件基座）**：逐值复刻 mygo `widgets.go`——按钮四种（refined 30/26px、
  prism 36/32px + 2px 描边 + 3px 硬阴影）、徽章/数字角标/贴纸徽章、分段控件、自绘 Switch
  （绕开 gpui-kit Switch 滚动容器 bug）、进度条（refined 4px / prism 15px + 不定态）、
  骨架屏、空态、图标按钮、链接、键帽
- **assets.rs（图标）**：移植 mygo `icons.go` 全套 SVG（24 网格；refined 统一 1.5 线宽、
  prism 原始线宽），自实现 `AssetSource` 挂 `appicon/*`；注意 GPUI 的 `svg()` 不继承祖先
  文字色，每个调用点都要显式 `.text_color()`
- **弹窗/Toast（P3）**：面板 per-skin（refined r10+柔和投影 / prism r20+8px 硬阴影），
  进场 遮罩 200ms+面板 320ms；toast 最多 6 条、TTL 3440/6000ms、底部计时条 3.6s 收缩、
  进场右滑/离场右移淡出、refined 左类型色条 / prism 2px 描边+前导色块
- **字族**：Segoe UI Variable Text/Display + Consolas（mygo 三栈的 GPUI 单族近似）；
  字重按 mygo 数值直填（550/650/800/900）

## 十、profile

| profile | 用途 | LTO | 实测构建时长 |
|---|---|---|---|
| `dev` | 迭代调试（带控制台） | 无 | ~16 s 增量 |
| `fast` | 截图 / 测内存 / 发版 | thin | ~45 s 全量 |
| `release` | 极致体积（strip + full LTO） | full | >30 min |

发版脚本默认用 `fast`：它与 `release` 的差别只在 LTO 策略与 strip，
常驻内存一致，构建快 40 倍。
