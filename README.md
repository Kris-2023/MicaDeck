# Kris Quick Panel

**长按右键，把常用应用带到鼠标旁。**

A small Windows launcher built in Rust. Hold the right mouse button to open a customizable 4×4 panel next to the pointer. Local settings, no account or telemetry.

Kris Quick Panel 0.1.0 是 Windows 10 / 11 x64 的开源应用启动器。它用原生 Windows 窗口显示 16 个固定位置，方便在浏览器、文件管理器和办公软件之间打开常用工具。当前版本为早期预览，界面为简体中文。

## 第一次使用

从 [Windows x64 构建记录](https://github.com/Kris-2023/kris-quick-panel/actions/workflows/windows.yml) 选择成功的构建，在 Artifacts 中下载 `kris-quick-panel-windows-x64`，解压后双击 `kris-quick-panel.exe`。也可以按下方说明自行编译。当前程序没有代码签名，建议使用普通用户权限运行。

启动后面板会直接显示。首次运行会检查一小组已知程序路径和 Windows 注册的应用路径，自动填入找到的程序。点空白格选择本机 `.exe`，右键点击已有图标可重命名、替换或移除。移除只会清空该格，保留磁盘上的程序。

| 操作 | 结果 |
| --- | --- |
| 按住右键约 350 毫秒 | 在指针所在屏幕打开面板，松手后面板保留 |
| 短按右键 | 将一次右键点击交给当前应用 |
| 左键点击应用 | 启动程序并收起面板 |
| 点击齿轮 | 设置长按时间、移动容差、暂停和本地诊断 |
| 方向键或 Tab、Enter、F2 | 选择位置、打开应用、修改名称 |
| Esc、点击外部或右上角关闭 | 收起面板，继续驻留托盘 |
| 单击托盘图标，或再次运行程序 | 重新显示面板 |
| 右键点击托盘图标 | 打开设置、暂停或恢复长按、完全退出 |

使用其他右键手势工具时，可先在托盘菜单暂停长按。完全退出后会解除鼠标监听。程序不设置开机启动。卸载时先退出，再删除可执行文件。希望同时清除设置时可自行移走配置目录。

## 右键如何工作

只有符合条件的单独右键按下才会进入计时。默认长按 350 毫秒，移动容差为 8 个物理像素。设置可调整到 200–1000 毫秒和 2–32 像素。

- 短按通过 Windows `SendInput` 补发一次按下和松开。依赖原始硬件事件的软件可能忽略补发事件。
- 长按在计时结束后显示面板，并消耗对应的右键松开。移动超过容差时，程序交还右键按下，拖动起点可能有偏移。
- 修改键组合、交换左右键的设备、模拟输入及无法检查或权限更高的目标窗口会跳过长按识别。
- 面板按当前显示器可用工作区定位，避开任务栏和屏幕边缘。混合缩放、远程桌面、游戏及第三方鼠标驱动的表现仍需实机验证。

## 数据与范围

配置位于 `%APPDATA%\KrisQuickPanel\config.json`，保存本机程序名称、路径和设置。保存时先写入临时文件再替换。配置损坏或版本无法识别时会保留原文件并提示修复。默认关闭诊断。启用后，同目录的 `diagnostics.log` 仅记录时间、程序状态和错误类别。

面板本身没有联网、广告、遥测或账号功能，不保存鼠标轨迹、窗口标题和按键内容。选择程序时使用系统文件选择器，启动后的第三方程序有各自的网络行为。只添加可信程序。当前仅接受本机普通 EXE 文件，不支持网络共享、符号链接目录、命令参数或脚本。

## 从源码构建

需要 Windows x64、稳定版 Rust、MSVC C++ 桌面开发工具和 Windows SDK。打开 x64 Developer PowerShell，在仓库根目录运行以下命令。

```powershell
cargo build --locked --release
.\target\release\kris-quick-panel.exe
```

也支持 Rust GNU x64 工具链与 MinGW-w64 的 `windres`。GNU 链接器无法识别非 ASCII 路径时，可将工具链和编译输出目录放在纯英文路径下。若使用 Rust 自带的 MinGW 链接库，设置 `$env:RUSTFLAGS = '-C link-self-contained=yes'` 后构建。

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

桌面集成测试需要交互式 Windows 桌面，请先退出运行中的实例。运行 `cargo test --locked -- --include-ignored` 可同时验证鼠标消息线程和真实窗口。测试使用临时配置和一次性测试程序，不会向其他应用发送鼠标或键盘操作。测试窗口消息不能代替实体鼠标的兼容性验收，详见 [手工测试清单](docs/compatibility.md)。

## 开源与后续方向

项目基于公开 Windows 接口独立开发，与 Quicker 等第三方软件没有官方关联。不包含其私有代码、资源或授权机制。应用图标从本机程序读取，仓库内的面板标识由 [生成脚本](scripts/generate-icon.mjs) 绘制。

计划优先评估分类与翻页、拖拽添加、配置导入导出和切换到已打开窗口。按当前软件切换面板、动作和脚本留待后续版本单独设计。

项目自有代码、文档和图标可按 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 许可使用。第三方组件见 [NOTICE](NOTICE)。参与开发请参阅 [贡献指南](CONTRIBUTING.md) 和 [安全报告说明](SECURITY.md)。
