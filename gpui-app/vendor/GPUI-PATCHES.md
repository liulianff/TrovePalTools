# GPUI 核心补丁

`gpui` 和 `gpui_renderer_d3d11` 都来自 crates.io 0.3.0 发布包。两份包的上游源码版本均为 `531fd5df2f7fb9c6f8406f885c5254dfa5755ba9`，各目录保留 Apache 2.0 许可证。工作区通过 `[patch.crates-io]` 选择本地实现。应用、组件和平台层继续共用同一份 GPUI 类型。

## 与发布包的差异

本地副本保留编译所需的源码、构建脚本、资源和 README。省略 Cargo 缓存标记、独立锁文件、示例、测试素材及示例目标声明。下列文件经过本项目修改。

| 文件 | 行为及限制 |
| --- | --- |
| gpui/src/window.rs | 鼠标分发按事件类型预筛选。区域外的点先排除，保留命中遮挡规则。合并相邻的同视图动画请求，用户回调隔开时保持原顺序。文本样式在进入作用域时解析，退出时回退。 |
| gpui/src/view.rs | 缓存命中时借用已解析样式比对，保留整体刷新、脏视图、边界、裁剪和透明度检查。 |
| gpui/src/elements/list.rs | 已就绪行的测量值全部不变时复用高度索引。可见行照常渲染，未就绪的行继续更新索引。 |
| gpui/src/elements/div.rs | 只对有悬停状态的元素注册监听，同元素与组的悬停变化合并为一次通知。 |
| gpui/src/elements/animation.rs | 最终帧到达后撤销仍在等待的定时任务。保留原时长、缓动、限帧和减少动态效果设置。 |
| gpui/src/scene.rs | 按绘制顺序和图元类型选出两个最小键，保留原有批次边界与相同深度时的顺序。 |
| gpui/src/text_system/line_layout.rs | 复用范围内没有单行或换行布局时提前返回。 |
| gpui_renderer_d3d11/src/directx_atlas.rs | 整张独占纹理的图像使用动态纹理和 WRITE_DISCARD，按 RowPitch 逐行复制。共享图集及字形仍走 UpdateSubresource。上传失败回收槽位，避免缓存未初始化图像。 |
| gpui_renderer_d3d11/src/directx_renderer.rs | 每帧独立记录上次深度区间，每类精灵只复用最近一次纹理视图。帧间不持有额外引用，设备恢复和图集回收沿用原逻辑。 |

## 升级与验证

升级时从同一发行版本重新导入两个包，在对照上游差异后重放仍然需要的补丁。用 `cargo tree --locked -p trovepal-app` 确认两份路径指向 vendor，随后运行 `pwsh -NoProfile -File scripts/check.ps1 -Profile dev`。应用内的 `gpui_batch_order_matches_full_sort` 会对比 512 种图元组合和完整排序的结果。

上游单元测试在独立副本中运行。还原发布包内的 examples/image 和 Cargo.lock，并从上述上游版本还原 assets/fonts 下的 ibm-plex-sans/IBMPlexSans-Regular.ttf 和 lilex/Lilex-Regular.ttf。使用上游 crates/gpui、crates/gpui_renderer_d3d11 目录结构，各包添加独立工作区，渲染器测试指向同一份本地 gpui。分别运行 `cargo test --lib --features test-support` 和 `cargo test --lib`。

对照测试固定应用提交 `40b7c8c`，只切换上述两份补丁，沿用已有 Windows 平台层与 gpui-base 补丁。比较同一窗口尺寸、主题、动画偏好和模组集下的渲染结果。交互回放需覆盖滚动、悬停、通知期间的列表操作、动画开关和隐藏恢复。CPU 进程周期无法直接换算成显示帧率。
