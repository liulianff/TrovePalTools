# 按 DoABC 导出 AS3

在 SWF 工具中打开 SWF 或选择 TMOD 内的 SWF，点击“按 DoABC 导出”。适配器对应
`Document::export(parent, Output::ByDoAbc, None)`。需要原有单目录布局时仍可选择“导出全部源码”。

扩展名为 SWF 但文件头不受支持时，界面可只读预览前 4 KiB 的十六进制内容。
这类资源不计入 SWF 解析成功数。已知签名的损坏文件仍显示解析错误。
`Document::preview` 保持与文件导出相同的换行，编辑器使用 `preview_for_editor`。

标准回编以 Player 10.3 的编译库为基准。FD 对新版 MouseEvent 右键常量及显示容器的
`removeChildren` 保留运行时属性查找。运行时仍需提供相应 API。
跨 DoABC 的公开方法调用若实参数量与唯一可确认的声明不符，FD 可通过绑定函数
保留原始实参。播放器仍可能抛出原有的参数错误。

每个主时间轴上的 DoABC 标签对应一个独立源码根，包括没有可导出源码的标签。
目录以从零开始的时间轴标签索引命名。即使标签名为空或重复，也能区分两份同名类。

```text
movie/
  doabc.json
  doabc/000026/src/fl/livepreview/LivePreviewParent.as
  doabc/000027/src/fl/livepreview/LivePreviewParent.as
```

## 修改一个 AS3 类并另存完整 SWF

1. 打开原始 SWF 或 TMOD 中的 SWF，点“按 DoABC 导出”或“导出并回编”。
2. 用编辑器修改 `doabc/标签编号/src/` 内的一个公开类，保存为 UTF-8。可以同时修改该类的多个已有方法体。
   保留包、导入、成员声明、方法签名和方法起止行的 FD 格式。不要修改 `build/sources` 副本。
3. 保持同一个原始 SWF 和引擎，点“写回新 SWF”，选刚才编辑的 .as 文件。
   编译工具、候选库及 SDK 配置沿用“导出并回编”。成功后在 doabc.json 旁得到 `rebuilt.swf`。
   已有同名文件时自动编号。原始 SWF、TMOD 及导出源码均不会被覆盖。
4. 打开新 SWF 检查修改。每次操作只导入所选文件，其余文件从当前打开的 SWF 重新导出。
   要累计修改多个类，请打开上一步的新 SWF 并重新导出。应用不会自动运行未知 SWF。

Rust API 为 `doc.write_back(edited_as_path, optional_animate_path)`。返回新文件路径。
工具重新验证清单和标签归属，将 Compc 生成的改动方法逐一迁回原 ABC，追加常量，
重新计算分支和异常表偏移，保留未改方法的原始编码。写出前重新解析并逐标签核对。
压缩容器会重新压缩，字节保真以解压后的标签和 ABC 记录为准。

不支持改变字段或继承结构、增删方法、修改签名、跨类联动或新增闭包。
遇到无法定位的私有作用域、跨 ABC 的方法索引、歧义实现或不兼容的激活记录会拒绝写回。
若构造器只导出 `super();`，可在其后追加简单代码。工具保留原有隐藏帧脚本注册，
无法确认安全插入位置时停止。结构核验不能保证任意用户代码的运行结果。

### 完整电影运行测试

只对可信的 FFDec 26.5.0 测试数据运行。在 gpui-app 目录设置 `SWFDEC_TESTDATA`、
`SWF_ANIMATE` 和 `SWF_AIR_SDK`，再运行
`cargo test -p trovepal-swf --test writeback -- --ignored --test-threads=1`。
测试通过 AIR ADL 加载完整电影，对照计分逻辑、首帧脚本、变形动画及私有成员。
另一个测试分别修改两个同名实现，并比较其他标签及未修改的方法记录。

## 从桌面端导出并回编

在 SWF 工具中打开可信的 SWF 或 TMOD 内的 SWF，点“导出并回编”，选择输出目录。
如果尚未设置 `SWF_ANIMATE`，再选择包含 `jre` 和 `Common` 的 Adobe Animate 安装目录。
应用会在后台调用随程序打包的验证脚本。需要本机 Python 3.10 或更高版本。
普通“按 DoABC 导出”不调用编译器。

Rust 调用方可用 `doc.export_project(parent, animate)` 指定安装目录，或设置
`SWF_ANIMATE` 后调用 `doc.export(parent, Output::Project, None)`。
构建成功后，源码旁的 `build/` 包含 SWC 和 `build.json`。所有实现校验成功才发布整个目录。
若目标名已存在，会生成带序号的新目录。失败时可以改用“按 DoABC 导出”检查源码。

下面的可选变量由启动应用的进程提供。请使用绝对路径，依赖库由用户指定，应用不会联网下载。

| 变量 | 用途 |
| --- | --- |
| `SWF_PYTHON` | Python 可执行文件，默认使用 PATH 中的 python |
| `SWF_PROVIDERS` | 候选 SWC 和平铺共享源码根，Windows 上用分号分隔 |
| `SWF_FLEX_SDK`、`SWF_LOCALE` | Apache Flex SDK 源码目录和资源语言，默认 en_US |
| `SWF_AIRGLOBAL`、`SWF_AIR_PLAYER` | airglobal.swc 路径和 AIR 编译目标，默认 30.0 |
| `SWF_FFDEC_CLASSPATH` | FFDec 26.5.0 类路径，需 JDK 17+。启用特殊链接的原始 AVM2 核验 |
| `SWF_ALLOW_LATE_BINDING` | 设置为 1 才允许特殊链接为未解析的局部类型启用晚绑定 |

特殊链接使用打开时的原始字节，包括从 TMOD 读取的内容。临时 SWF 不随结果发布，
清单用 `verifiedAgainstOpenedMovie` 记录核验。桌面入口不自动启用方法保真模式。

`build.json` 中每份产物有独立的 `buildMode`。汇总时以 SWF 为单位，双实现只计一个样本。
仅 `standard` 计入默认单根严格构建。其他值依次区分多根单库（`indexed-roots`）、
多实现（`separate-implementation`）、补充依赖（`supplemental`）、特殊链接（`avm2-link`）
和显式方法保真（`method-fidelity`）。原始平铺源码的标准回编仍单独运行并报告。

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

## 验证完整的 DoABC 源码集

将按 DoABC 导出的清单所在目录作为输入，指定尚不存在的输出目录。以下命令从仓库根目录运行。

```powershell
python -B third_party/trove-swfdec/tools/verify_doabc.py $export $output --animate $animate
```

当多个标签定义相同的公开类时，工具为每个冲突标签分别编译一份 SWC。每一份都包含
其他标签中无冲突的源码和清单中的空包目录。标签 52 和 65 的两个同名实现会分别生成
`tag-000052.swc` 和 `tag-000065.swc`。两者保留同一个 QName，应分别加载，不能在同一
应用域内用先后加载顺序验证两份实现。若多组重复路径的所属标签集合不同，工具停止并
报告需要明确绑定顺序，避免拼出未经验证的组合。

工具不改写源文件。它在临时目录编译，校验 SWC 的 CRC 和本地公开类及接口的目录项，
全部通过后才发布输出。`build.json` 记录每份 SWC 的标签、输入文件哈希、外部依赖和
大小写冲突。按标签产生的多份 SWC 和单目录标准回编应分开计数。

同名类或大小写冲突时，输出目录中的 `sources` 会保留可再次编译的完整源码集。
`compilerRoots` 列出每份 SWC 使用的本地源码根，`sourceBindings` 把原始标签内的磁盘路径
映射到该实现的编译文件，两者都相对于输出目录。没有冲突时这两项为空。
每个实现单独使用自己的全部根，同时传给 `-source-path` 和 `-include-sources`。
例如在 PowerShell 中读取每份实现的根路径

```powershell
$builds = Get-Content -Raw (Join-Path $output 'build.json') | ConvertFrom-Json
foreach ($build in $builds) {
    $roots = @($build.compilerRoots | ForEach-Object { Join-Path $output $_ })
    if ($roots.Count) {
        $paths = $roots -join ','
        Write-Output "$($build.output) -source-path=$paths -include-sources=$paths"
    }
}
```

同一实现的多个根仍编译成一份 SWC，与单根构建、按标签分离构建分别统计。
SDK 资源和 AVM2 临时链接视图不会写入这些可编辑源码。
可用 `--source-path` 指定真实的依赖目录，或用 `--external-swc` 提供外部库。

## 为完整源码集提供 SDK 与依赖

`verify_doabc.py` 将以下选项应用于每一份完整源码集，并写入 `build.json`。
默认目标仍为 Player 10.3。使用外部库、AIR 或额外资源的结果要与标准回编分开记录。

- 游戏共享按钮可指定 `--source-path $shared --require-dep btn_console_rb`。
- 视频组件可指定 `--external-swc $video --require-dep fl.video:UIManager --require-dep fl.video:VideoEvent`。
  `--require-dep` 校验 SWC 目录中的依赖名，区分大小写，不能证明宿主运行时已加载该库。
- Flex 使用 `--flex-sdk $flex --locale zh_CN`。编译后逐字节核对图标和外部语言包。
  已嵌入的资源类按公开定义校验。临时资源目录不会写回导出的源码。
- AIR 桌面组件可指定 `--airglobal $airglobal --player 30.0`，也可以同时提供 Flex SDK。

FD 对 Player 库缺少的 System 公开静态方法保留运行时查找。直接由 File 或 FileStream
无参构造器初始化的临时局部变量可在运行时解析 AIR 类。运行这些代码仍要求宿主提供
相应 API。公开字段、参数类型和返回类型仍按原声明编译。

## 大小写冲突和嵌入类的回编

在 Windows 上，`XpMeter.as` 和 `xpMeter.as` 会占用同一路径。导出器保留两个类名，为后一个
文件分配数字后缀。两个包名仅大小写不同时，目录也可能合并。编译工具按公开声明还原
文件名和包目录，逐层比较路径拼写，将大小写冲突的文件分到不同根。原始导出保持不变。
Compc 在每个根内检查文件名与类名、目录与包名。完全相同的公开定义需要按 DoABC 分开编译。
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
同名定义可能覆盖本地类。验证工具会检查本地公开类是否仍在输出目录中。背包模组调用
`_kiwi.Util.HighlightUtil` 时，FD 可通过 `getDefinitionByName` 在运行时解析缺失的静态
调用接收者。宿主仍需提供该类。字段和参数声明中的外部类型仍需在编译时提供。

## AIR、运行时名称与 AVM2 链接

`verify_compc.py` 默认执行严格 Compc 编译。以下参数用于单独验证有特殊要求的源码根。

* `--airglobal <AIR SDK>/frameworks/libs/air/airglobal.swc --player 30.0` 用指定的 AIR API 替换
  playerglobal。桌面 Flex 应用还需 `--flex-sdk <Flex 源码目录>` 提供资源包和图标。
* `--late-binding` 显式启用 Compc 的 `-compiler.strict=false`，适用于原始 AVM2 使用
  `getlex`、`findproperty` 等运行时查找的模组。工具继续检查公开类的 SWC 目录项。
  成功生成 SWC 不能证明运行环境提供了所有属性或外部类。
* `--link-avm2 "<FFDec classpath>"` 需要 PATH 中的 JDK 17+ 和 FFDec 26.5.0
  的 Java 类及依赖。Windows 上 classpath 可用分号连接 FFDec 编译目录、资源目录和 `lib/*`。
  支持 FD 标准布局中普通实例方法顶层的单条无参 `super();`，以及声明为 void 却有带值返回的实例方法。
  默认保持严格编译。链接时保留调用之前的语句。非动态类使用临时的 Object 转型，
  仅在识别出完整的接收者和转型指令后才替换，遇到多个调用或不符合预期的指令则停止。
  外部类型未绑定时，可用 `--late-binding --late-type package.Type` 显式指定在本地变量初始化或 for each 中需要恢复的
  外部类型转换。运行时仍需提供这个类型。

`verify_compc.py` 和 `verify_doabc.py` 均可在链接时追加 `--original-swf $swf`。
工具按包、类和实例方法核对原文件中的链接点，遇到缺失或歧义就停止。
`verify_doabc.py` 在每份实现的 `build.json` 记录中区分严格编译、延迟绑定和 AVM2 链接。
需要链接的产物单独统计。匹配链接点无法保证整个方法通过 AVM2 验证器或具有相同行为。

链接工具仅在临时目录建立编译视图，用 FFDec 把临时调用还原成 `constructsuper 0` 或
`coerce`，恢复 void 签名，然后重新读取 library.swf 检查指令和方法归属，更新新建无签名
SWC 的目录摘要。每个受支持的方法只能有一个链接点。保留原始 SWF 和导出的 AS3。
例如，手工汇编测试中存在普通 AS3 无法直接表达的字节码，可用以下命令单独验证。

```powershell
python third_party/trove-swfdec/tools/verify_compc.py $src $output --animate $animate --late-binding --link-avm2 $ffdecClasspath --late-type somens.SomeClass
```

### 指定 AVM2 方法保真

`verify_compc.py` 和 `verify_doabc.py` 支持重复指定 `--preserve-method 包名:类名.方法名`。
默认包使用 `:类名.方法名`。必须同时提供 `--link-avm2` 与 `--original-swf`。
例如，针对可信的 FFDec 手工汇编测试，在 PowerShell 中运行

```powershell
$sites = 'TestIncrement','TestSetSlotFindProperty','TestDup','TestSwapAssignment','TestForEachCoerced'
$keep = foreach ($name in $sites) { '--preserve-method'; "tests:$name.run" }
python third_party/trove-swfdec/tools/verify_doabc.py $split $output --animate $animate --late-binding --link-avm2 $ffdecClasspath --original-swf $swf --late-type somens.SomeClass @keep
```

Compc 先编译整份源码。链接器再将指定的原始方法反汇编到 FFDec P-code，
在目标 ABC 的常量池中重新汇编并回读，核对方法体、栈和寄存器限制、作用域、标志及跳转位置。
同名方法有歧义时停止。当前仅支持公开、无参、返回 void 的实例方法，不支持直接引用
ABC 内部方法或类索引的指令。保真会覆盖指定方法的源码修改，也可能保留原文件的验证器错误。
`build.json` 中的 `preservedMethods` 标明这些方法，产物单独统计，不计入标准回编。
方法级比对不能证明整个 SWF 可运行。

按名称调用或重新绑定原始时间轴资源时，注意不同脚本中同名的默认包私有类会带有
`$private<命名空间索引>`，不同包命名空间的重名字段会带有 `$package<命名空间索引>`。
这些名称是源码区分标识符，不能视为原始字节码中的 QName。

### 自动选择回编依赖

对可信的 DoABC 导出运行一次严格编译。以下命令中的候选库和 SDK 只会在首轮诊断命中时启用。

```powershell
python -B third_party/trove-swfdec/tools/verify_project.py $export $output --animate $animate --provider $sharedSources --provider $videoSwc --airglobal $airglobal --flex-sdk $flexSdk
```

- `--provider` 可以重复指定平铺源码根或 SWC。工具按报错文件的导入和公开定义匹配，
  遇到多个候选时停止。共享库和本地类重名时优先提供共享源码目录，避免整份 SWC 遮蔽本地类。
- AIR 默认目标为 30.0，可用 `--air-player` 调整。资源包默认使用 en_US，可用 `--locale` 指定。
- 特殊链接需要同时提供 `--link-avm2 $classpath --original-swf $original`。
  仅当原始字节码可以验证链接点时才发布。未解析的局部强制类型还需要显式传入
  `--allow-late-binding`。单独的方法保真模式仍通过 verify_doabc.py 的 `--preserve-method` 启用。
- 每份实现独立尝试一次默认编译，按需重试一次。build.json 的 initialErrors 记录触发重试的诊断，
  requiredDependencies 列出必须在产物目录中出现的引用。统计时分开计算多根、外部依赖、
  SDK、链接和保真构建。只使用受信任的源码、库和工具链。
