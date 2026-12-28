# 按 DoABC 导出 AS3

在 SWF 工具中打开 SWF 或选择 TMOD 内的 SWF，点击“按 DoABC 导出”。适配器对应
`Document::export(parent, Output::ByDoAbc, None)`。需要原有单目录布局时仍可选择“导出全部源码”。

每个主时间轴上的 DoABC 标签对应一个独立源码根，包括没有可导出源码的标签。
目录以从零开始的时间轴标签索引命名。即使标签名为空或重复，也能区分两份同名类。

```text
movie/
  doabc.json
  doabc/000026/src/fl/livepreview/LivePreviewParent.as
  doabc/000027/src/fl/livepreview/LivePreviewParent.as
```

## 清单格式 v1

`doabc.json` 使用 UTF-8，路径用正斜杠分隔。`movie` 记录输入文件名，`engine` 为
`fd` 或 `legacy`。`roots` 按标签顺序列出各源码根。

| 字段 | 含义 |
| --- | --- |
| `tagIndex` | 主时间轴标签索引，计入非 ABC 标签 |
| `tagCode`、`name` | 标签类型和原始名称。72 没有名称，值为 null。82 可以是空字符串 |
| `sourceRoot` | 相对清单目录的源码根 |
| `files` | 相对该源码根的实际文件路径 |
| `packageDirs` | 为通配导入补建的包目录，路径相对当前源码根 |
| `originalPaths` | 当文件系统合并不同大小写的目录时，从实际路径映射到原始源码索引路径 |

顶层 `duplicatePaths` 将跨根重复的源码索引路径映射到标签索引数组。读取时先按
`tagIndex` 找到根，再用 `sourceRoot` 和 `files` 定位文件。不要把标签名称用作路径。

## 编译边界

分别把每个 `sourceRoot` 传给 Compc 的 `-source-path` 和 `-include-sources`，每个根使用独立的
SWC 输出路径。不要把含有同名定义的源码根一起传给编译器。跨标签引用仍可能需要额外的
SWC 或 SDK 依赖。拆分只隔离不同标签，同一标签内部沿用原来的文件名冲突处理规则。

Compc 会根据源码路径上的目录解析通配导入。某些包仅出现在 AVM2 命名空间集合中，
例如视频预览组件的 `fl.stage.util.*`。全部源码和按 DoABC 导出会保留导入并创建对应目录，
不会生成占位类。打包或复制源码时请保留空目录。如工具忽略了空目录，可按清单中的
`packageDirs` 在各自的 `sourceRoot` 下重建。实际引用的外部类型仍需提供相应依赖。

## 大小写冲突和嵌入类的回编

在 Windows 上，`XpMeter.as` 和 `xpMeter.as` 会占用同一路径。导出器保留两个类名，为后一个
文件分配数字后缀。两个包名仅大小写不同时，目录也可能合并。此时对每个根单独使用
`-include-sources`，不要再把该根加入 `-source-path`。后者会让 Compc 按磁盘路径校验类名和包名。
`third_party/trove-swfdec/tools/verify_compc.py` 会根据声明检测这两类冲突，并核对 SWC 中的
区分大小写的定义。依赖目录仍可通过 `--source-path` 传入，外部库用可重复的 `--external-swc`。

FD 遇到默认包内由编译器生成的嵌入类（美元符号、32 位十六进制摘要和负十进制后缀）
时，把减号转义成 `$minus`，遇到已有标识符时追加 `$`。原始 QName 保留在文件首行的
`// Original AVM2 QName: ` 注释和导出诊断中。类声明、构造器、同一 ABC 中的 QName 引用
和文件名使用相同的转义。原始 ABC 字符串和 Legacy 输出不变。重新编译的 SWC 使用转义名，
按原名动态查找类或重新链接资源前需要核对该映射。

例如，视频皮肤引用 `fl.video.UIManager` 时，可向验证工具传入
`--external-swc "<Animate>/Common/Configuration/Components/Video/FLVPlaybackAS3_2.5.swc"`。
游戏按钮可用 `--source-path` 指向原版 `uixbshared.swf` 的导出目录。若把整个按钮库作为外部 SWC，
同名定义可能覆盖本地类。验证工具会检查本地公开类是否仍在输出目录中。库存模组所需的
`_kiwi.Util.HighlightUtil` 可从原版 `inventory.swf` 单独编成 SWC，再用 `--external-swc` 引入。
