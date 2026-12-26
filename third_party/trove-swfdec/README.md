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
