# trovepal-core

这是 TrovePal Tools 的仓库级独立 Cargo 包。GPUI 和 NSH 桌面端通过 path dependency 复用它；本包不加入任一应用的 Cargo workspace，也不依赖 GPUI/NSH UI crate。

## 当前模块边界盘点

| 边界 | 当前模块 | 处理方向 |
| --- | --- | --- |
| 业务规则与应用服务 | `game*`、`tmod`、`mods`、`modconfig`、`modimport`、`modcatalog`、`updater`、`client`、`config`、`i18n`、`service` | 两个桌面前端继续共用；稳定跨 UI 的请求、事件和错误语义 |
| Windows 游戏/系统能力 | `gamedir`、`launch`、`hosts`、`native`、`dialog`、`modwatch`、`captcha_proxy`、`speedtest` | 逐项收窄系统接口；评估将 Win32/注册表依赖改为目标平台依赖或独立适配 crate |
| 桌面应用身份和进程生命周期 | `tray`、`nav`、`selfupdate`、`selfmigrate`、`update_helper`、`appdata`、`diag`、`APP_ICON`，以及 `service::APP_VERSION` | 后续迁入 GPUI/NSH 各自 shell 或共享的窄型桌面适配层；两版需保留不同的单实例、协议、数据目录、更新渠道和图标归属 |

这是迁移时的归属清单，不代表各模块已经拆分。当前 crate 仍直接依赖 `winreg` 与 `windows-sys`；NSH 试验版的身份隔离仍由 `nsh-desktop` 入口和配置实现。拆分模块前须检查公开 API、配置目录、注册表所有权、协议/文件关联、单实例及更新签名边界。

## 独立构建

从仓库根目录运行：

```powershell
cargo test --manifest-path crates/trovepal-core/Cargo.toml --locked
```

此包保持独立清单和锁文件；不要把 `gpui-app/`、`nsh-desktop/` 或 `nsh/` 合并为根 Cargo workspace。
