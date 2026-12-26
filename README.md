# TrovePalTools

TrovePal Tools 桌面端仓库（当前活跃版本基于 Rust + [GPUI Kit](https://gpui-kit.com)）。

主要为方便安装Trove汉化，其他功能未仔细打磨。

## 目录结构

| 目录 | 说明 | 状态 |
|---|---|---|
| `gpui-app/` | **GPUI Kit 版桌面端**（含 `scripts/`、`installer/`） | **当前活跃** |
| `crates/trovepal-core/` | 共享域核心（tmod 解析、汉化更新、游戏目录探测、字体与配置、服务层） | 共享 |
| `crates/trovepal-swf/` | SWF 工具适配层（反编译、资源预览、SVG/XFL 导出） | 可选 feature（默认开启） |
| `third_party/trove-swfdec/` | 内置 SWF 解析/反编译核心库（`LGPL-3.0-or-later`） | 内置依赖 |

> 说明：
> - 仓库默认已通过 `.gitignore` 忽略 `TrovePalTools/`、`tauri-app/`、`mygo/`、`nsh/`、`gpui-app/docs/` 等历史/内部目录，不会随 Git 提交。
> - `trove-swfdec` 核心库已内置于 `third_party/trove-swfdec/`，克隆本仓库即可直接编译完整版本（含 SWF 工具），无需额外仓库依赖；如需精简构建可传入 `--no-default-features`。

## 从源码构建

### 1. 默认构建（未配置后端，不自动连接远端）

本仓库源码中不包含线上后端域名。直接构建时：

- **本地功能可正常使用**：游戏目录探测、本地模组扫描/启禁/导入、配置编辑与备份、本地字体管理、启动游戏等；
- **应用自更新可走 GitHub Releases**：`自动` 模式下默认优先检查 GitHub Releases（支持 `gh-proxy.com` 加速前缀 → 直连 GitHub，可通过 `TROVEPAL_GITHUB_PROXY` 自定义），失败且配置了后端域名时再回落官方/自定义后端；
- **依赖后端的功能会提示未配置**：汉化更新检查、在线字体下载、匿名统计上报与官网外链跳转。

```powershell
cd gpui-app
if (Test-Path .\.env.release.ps1) { . .\.env.release.ps1 }
.\scripts\check.ps1
cargo build --profile fast -p trovepal-app
```

> 说明：`gpui-app\scripts\check.ps1` 已默认自动加载本地 `.env.release.ps1`（若存在），确保本地构建注入 `TROVEPAL_PRIMARY_URL` / `TROVEPAL_FALLBACK_URL`。

也可以在运行时的配置文件中填写你自己的 `backend_url`（自建后端地址）。

### 2. 注入后端域名构建（可选）

编译期通过以下环境变量注入主/备用后端地址（`crates/trovepal-core/src/endpoints.rs` 使用 `option_env!` 读取）：

```powershell
$env:TROVEPAL_PRIMARY_URL = "https://your-primary.example.com"
$env:TROVEPAL_FALLBACK_URL = "https://your-fallback.example.com"

cd gpui-app
cargo build --profile fast -p trovepal-app
```

## 发版与上传（维护者）

首次使用先复制本地配置模板（`.env.release.ps1` 已在 `.gitignore` 中忽略，切勿提交）：

```powershell
cd gpui-app
Copy-Item .env.release.ps1.example .env.release.ps1
# 编辑 .env.release.ps1 填入你的域名与服务器地址
```

之后即可一条命令完成自更新包 + NSIS 安装包的构建、双签与上传：

```powershell
cd gpui-app
.\scripts\release.ps1 -Version <版本>           # 仅构建 + 签名
.\scripts\release.ps1 -Version <版本> -Upload   # 构建 + 签名 + 上传
.\scripts\release.ps1 -Version <版本> -DryRun   # 预检
```

也可以单独运行 `.\scripts\release-update.ps1` 或 `.\scripts\release-installer.ps1`。

> 说明：
> - 签名私钥位于本机用户目录（默认 `%USERPROFILE%\.trovepal\trovepal.key` 与 `%USERPROFILE%\.wails-updater\updater.key`），**切勿提交到仓库**。
> - 客户端验签公钥改为编译期通过环境变量 `TROVEPAL_UPDATE_PUBKEY` 注入，仓库中不再内置公钥。
> - 推送 `v*` tag 会由 `.github/workflows/release.yml` 自动构建并发布 `TrovePalTools.exe`、`TrovePalTools.exe.gz` 与 `TrovePalTools-Setup-<版本>.exe` 到 GitHub Releases。

### 生成与使用更新签名密钥（minisign）

自更新官方渠道使用 minisign 验签。如果你要自行分发带签名验证的更新包，首次在本地生成密钥对：

```powershell
# 生成私钥文件（默认保存到 %USERPROFILE%\.trovepal\trovepal.key），命令会同时打印对应的公钥
npx --yes @tauri-apps/cli@2 signer generate -w "$env:USERPROFILE\.trovepal\trovepal.key"
```

- **私钥**：仅保留在本机（如 `%USERPROFILE%\.trovepal\trovepal.key`），**切勿提交到仓库或上传到公开环境**；执行 `.\scripts\release.ps1` 时会自动读取并签名。
- **公钥**：将命令输出的公钥（单行 Base64）填入：
  - 本地：`gpui-app\.env.release.ps1` 中的 `$env:TROVEPAL_UPDATE_PUBKEY = "<公钥>"`；
  - GitHub Actions（可选）：仓库 **Settings → Secrets and variables → Actions** 中新增 `TROVEPAL_UPDATE_PUBKEY`。
- **说明**：未配置 `TROVEPAL_UPDATE_PUBKEY` 时不影响本地编译和使用，仅在走官方渠道执行签名校验时会拒绝安装未验签的更新包。
> - 未设置 `TROVEPAL_PRIMARY_URL` / `TROVEPAL_FALLBACK_URL` 时，发版脚本会在构建前直接拦截，防止误发空后端版本。
> - `DEPLOY_COM_HOST` / `DEPLOY_BACKEND_PATH` 未设置时，加 `-Upload` 会直接提示并终止，脚本中不保留硬编码服务器地址。
> - 双签脚本已内置于 `gpui-app/scripts/sign-update.ps1`；minisign 签名通过 `npx --yes @tauri-apps/cli@2 signer sign` 执行，不依赖旧版目录。

## 开源协议

本项目主体代码基于 [MIT License](LICENSE) 开源。`third_party/trove-swfdec/` 基于 `LGPL-3.0-or-later` 开源（行为参考 [JPEXS Free Flash Decompiler](https://github.com/jindrapetrik/jpexs-decompiler)）；`gpui-app/vendor/` 下包含少量上游 crate 的本地补丁副本，其权利与许可归各上游项目所有，请保留其原有许可证声明。
