# MicaDeck

**更现代、更智能、完全开源的 Windows 效率工具箱。**

长按鼠标右键，MicaDeck 就会在光标旁打开。面板上方固定常用应用，下方的工具随当前窗口变化。你可以在 Chrome 或 Edge 里恢复刚关掉的标签页，在 Excel 里筛选数据，在文件资源管理器里复制路径。短按右键仍会打开原来的菜单。

MicaDeck 是用 Rust 和 Win32 编写的原生 Windows 应用，提供简体中文界面，无需账户、管理员权限或额外的 Web 运行时。

## 下载 v0.2.0 · Windows 10 / 11 x64

- **[下载 EXE](https://github.com/Kris-2023/MicaDeck/releases/download/v0.2.0/micadeck.exe)**　直接运行 `micadeck.exe`，无需安装。
- **[下载免安装 ZIP](https://github.com/Kris-2023/MicaDeck/releases/download/v0.2.0/MicaDeck-0.2.0-Windows-x64.zip)**　解压后运行其中的 `micadeck.exe`。

两种下载方式提供相同的程序。此版本未签名，可对照 [v0.2.0 发布页](https://github.com/Kris-2023/MicaDeck/releases/tag/v0.2.0) 核验所下载文件的 SHA-256。

[查看最新版本](https://github.com/Kris-2023/MicaDeck/releases/latest) · [Windows 构建](https://github.com/Kris-2023/MicaDeck/actions/workflows/windows.yml) · [实机测试清单](docs/compatibility.md)

## 开始使用

如果正在运行 v0.1，请先从旧版托盘菜单退出。MicaDeck 会等旧版退出后再接管长按右键的操作。在此之前，你仍可从托盘打开新版面板。

1. 在目标窗口里长按右键约 350 毫秒，等面板出现后松手。
2. 用鼠标左键点击上方的应用图标，或选择下方的工具。
3. 按 `Esc` 或点击右上角的关闭按钮即可收起面板。未钉住时，点击面板外部也可收起。要完全退出，请使用系统托盘右键菜单。

## 让面板适应工作

| 位置 | 操作 |
| --- | --- |
| 上方应用区 | 每页 8 格，滚轮或下方圆点切换两页。首次启动从本机探测常用程序，实际图标与排列会因安装情况而异。 |
| 中间栏 | 点场景名称临时切换，点锁固定场景。右侧箭头只切换下半区。锁定不会改变快捷键的目标窗口。 |
| 下方动作区 | 每个场景有两页，独立保存页码。浏览器第二页为店铺运营。其他程序回退到通用场景。 |
| 顶部放大镜 | 面板内按 Ctrl + K，搜索面板项、内置动作和开始菜单应用。按 ↑ ↓ 查看预览，回车执行。 |
| 顶部加号 | 进入编辑模式。点空位添加，点已有项编辑或替换。再次点对勾完成。可把本机 EXE 或可信的程序快捷方式拖入格位。 |
| 图标 | 拖动换位，右键编辑，F2 改名，Delete 从面板移除。提示条或 Ctrl + Z 撤销上一步编辑。不会删除应用文件。 |
| 图钉 | 保持面板置顶，切换应用时自动跟随。拖动标题可移动面板。未钉住时，本次显示的场景保持不变。 |
| 设置 | 调整长按时间、移动容差、松手执行、深浅主题、紧凑布局、显示名称、自动跟随和本地诊断。点关闭保存，Esc 放弃。 |

**松手执行默认关闭。** 启用后，等面板出现，再从呼出点明显滑到已填充的格位上，松开右键即可执行。提前移出容差会交还右键拖动。已按下修饰键、交换了左右键、无法安全回放的高权限窗口等情况会跳过长按。

## 35 个内置动作

- **Chrome 和 Edge** 支持恢复标签、查找、标签搜索、刷新、下载记录、收藏等操作。按前台应用进程与窗口类别匹配，不读取网页内容或地址。
- **店铺运营** 可打开 Shopify Admin 和 Amazon Seller Central，清理商品链接、计算美元折后价、将英寸尺寸换算成厘米。输入和结果在本地处理，只有明确选择“复制结果”才写入剪贴板。
- **Excel** 支持选择性粘贴、筛选、求和、单元格格式、图表、查找、新建工作簿、打印预览。部分快捷键会直接改变工作簿。
- **文件管理器** 支持复制路径、重命名、上级目录、新建文件夹、预览窗格、最近使用、新窗口、属性。复制路径使用 Windows 11 的 Ctrl + Shift + C。
- **通用工具** 包括区域截图、剪贴板历史、计算器、记事本、显示桌面、系统设置和任务管理器等。

链接清理仅移除常见的 `utm_*`、`gclid`、`fbclid` 和 `msclkid`，保留其他字段顺序、重复参数和锚点。只用于公开商品链接。对于临时签名、授权和支付链接，请保留原链接。内置敏感模式检查只能识别其中一部分。

快捷键执行前会复核应用、窗口、进程身份和焦点。原目标丢失或不匹配会停止执行。各应用版本、键盘布局和自定义快捷键会影响实际结果。当前版本未接入 AI 服务、脚本引擎或多步骤工作流。

## 本地数据与升级

- 配置写入 `%APPDATA%\MicaDeck\config.json`，包括免安装 ZIP 版。首次检测到 v0.1 配置时，会先在新目录备份为 `config.v1.backup.json`，再将原 16 格及空位按顺序迁移到上方两页。原文件不变，旧版之后的编辑不会同步。配置异常时保留原文件并提示修复。
- 搜索时读取本机开始菜单内指向本机程序的快捷方式。仅添加可信来源的应用和快捷方式。打开快捷方式会使用它原有的启动参数。网络路径、脚本文件和部分商店应用不支持。
- 默认关闭诊断。可选的 `diagnostics.log` 只记录时间和事件类别。排错时请勿公开配置、个人路径或真实业务链接。
- 与其他鼠标手势软件冲突时，可先从托盘暂停长按。移除程序时先退出，再删除 EXE 或解压目录。个人设置会保留在上述配置目录。

## 从源码构建

安装 Git、稳定版 Rust（MSVC 工具链）、Visual Studio C++ 桌面开发工具和 Windows SDK，然后在 x64 Developer PowerShell 中运行以下命令。

```powershell
git clone https://github.com/Kris-2023/MicaDeck.git
Set-Location MicaDeck
cargo build --locked --release
.\target\release\micadeck.exe
```

也支持 Rust GNU x64 工具链与 MinGW-w64 的 `windres`。GNU 链接器无法识别非 ASCII 路径时，可将工具链和编译输出目录放在纯英文路径下。若使用 Rust 自带的 MinGW 链接库，设置 `$env:RUSTFLAGS = '-C link-self-contained=yes'` 后构建。

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

桌面集成测试需要交互式 Windows 桌面，请先退出运行中的实例。运行 `cargo test --locked -- --include-ignored` 可同时验证鼠标消息线程和真实窗口。测试使用临时配置和一次性测试程序，不会向其他应用发送鼠标或键盘操作。测试窗口消息不能代替实体鼠标的兼容性验收，详见 [手工测试清单](docs/compatibility.md)。

## 开源许可

项目通过公开的 Windows 接口独立开发，与 Quicker 等第三方软件没有官方关联。应用图标来自本机程序。面板标识由[生成脚本](scripts/generate-icon.mjs)绘制。

项目自有代码、文档和图标可按 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 许可使用。第三方组件见 [NOTICE](NOTICE)。参与开发请参阅 [贡献指南](CONTRIBUTING.md) 和 [安全报告说明](SECURITY.md)。
