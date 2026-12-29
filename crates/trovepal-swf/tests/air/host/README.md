# Trove UI 的 AIR 宿主回归

只使用可信的 Trove 原版资源。测试会在 Adobe AIR 中执行 ActionScript。
从 gpui-app 目录运行以下命令。

```powershell
cargo test --locked -p trovepal-swf --test ui_host -- --ignored --nocapture
```

运行前设置以下环境变量。

- `SWF_FIXTURES` 指向解包的游戏 ui 目录，包含 fixtures.json 中的原版 SWF 以及 uixbshared.swf。
- `SWF_SHARED_SWC` 指向从 uixbshared.swf 回编的共享库。
- `SWF_PROVIDERS` 包含共享库的源码根。其余依赖解析选项与正式工程导出相同。
- `SWF_ANIMATE` 和 `SWF_AIR_SDK` 分别指向 Animate 安装目录和带有 ADL 的 AIR SDK。
- `SWF_OUT` 指向已有的测试输出目录。每轮使用新的目录，避免混用历史输出。
- `SWF_PYTHON` 可选，默认使用 python。

## 两层校验

1. ui_host.rs 调用正式导出和写回 API，将指定组件的透明度设置为 0.5。
   测试断言仅目标 DoABC 标签变化。各用例的 movie/rebuilt.swf 保留正式写回结果。
2. 为原始与写回文件分别生成临时 before.swf 和 after.swf，加载相同的测试宿主。
   只有收到加载完成事件、能读取根显示对象和组件、事件计数为 1、没有捕获异常，
   且两个 JSON 除目标透明度外完全相同时才通过。结果见每个用例的 pair.json。

## 适配范围

- 在测试副本中将 flash.external 命名空间指向 probe.external。宿主记录调用名称、
  保留注册的回调，外部调用返回 null。测试不连接游戏服务器。
- 对 SymbolClass 绑定类放开动态属性，允许时间轴给未声明的子项赋值。
  在指令宽度允许时将 stage 读取接到宿主舞台，支持控件构造期间的事件注册。
- TabHeader 的空标签使用空字符串。CommunityLeaderboard 的标题按时间轴的实际类型绑定，
  并在挂载前通过其公开 API 载入五条测试记录。
- fixtures.json 中的 bindings 为缺失的初始帧控件提供实例。已存在的控件保持原样。
  pair.json 的 supplied 列出实际提供的字段。
- 适配只在测试中执行。临时副本不用于发布或写入 TMOD。测试不能证明游戏客户端中的
  网络交互、回调业务逻辑、后续全部帧或像素渲染一致。
