# trove-swfdec

用 Rust 实现的 SWF 解析、导出与反编译库，参考 [JPEXS Free Flash Decompiler](https://github.com/jindrapetrik/jpexs-decompiler) 的行为实现，已内置为 `TrovePalTools` 的依赖（由 `crates/trovepal-swf` 调用）。

## 结构

- `crates/swfdec-core`：容器解压（含 Harman）、tag 保真层及图像/形状/字体/文本/按钮/显示列表解码
- `crates/swfdec-abc`：AVM2（ABC）解析、反汇编与汇编
- `crates/swfdec-as3`：AS3 源码级反编译
- `crates/swfdec-avm1`：AVM1 解析、反汇编与汇编
- `crates/swfdec-xfl`：XFL/FLA 工程导出（编译期嵌入 `crates/playerglobal.swf`）
- `crates/trove-swfdec`：独立 CLI
- `crates/trove-swfdec-app`：独立 GPUI 桌面应用

## 单独构建与测试

```bash
cargo build --release
cargo test
```

> 语料库 round-trip 测试为可选本地测试，需自备测试 SWF。

## 开源协议

[LGPL-3.0-or-later](Cargo.toml)

## 用 Adobe Compc 验证 AS3 源码

在本目录运行以下命令。输出路径必须是新文件。省略 `--flex-sdk` 时沿用标准 Animate 配置。

```powershell
python tools/verify_compc.py ./export/src ./build/movie.swc --animate "D:/Adobe/Animate" --flex-sdk D:/src/flex-sdk
```

`--flex-sdk` 指向 [Apache Flex SDK 源码目录](https://github.com/apache/flex-sdk/tree/1e1208c132df629bf76377844f1c7c91592dc1fa)。脚本从 `frameworks/projects` 下的 `src` 和 `bundles` 查找导出的 IconFile 和 ResourceBundle 元数据所需的文件。缺失的 PNG 只复制到临时源码副本，原始导出保持不变。资源缺失或匹配多个文件时报告错误。

默认使用 `en_US`。如果所有对应的语言资源类都已导出，脚本保留这些类并关闭同名资源生成。只存在部分同名类时，请用 `--locale zh_CN` 等其他可用语言单独验证。标准配置与补充 SDK 配置应分别统计。
