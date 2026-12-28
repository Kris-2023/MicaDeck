# 参与 Kris Quick Panel

欢迎提交能复现的问题、小范围修复和测试。功能建议请先说明具体使用场景和预期操作。涉及漏洞时，请遵循 [安全报告说明](SECURITY.md)。

## 本地验证

在 Windows x64 上准备 Rust 稳定版、Visual Studio C++ 桌面开发工具和 Windows SDK。在项目根目录打开 x64 Developer PowerShell，确认系统能找到 `rc.exe`，然后运行以下命令。

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc --profile minimal --component rustfmt,clippy
$env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-msvc'
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

修改鼠标或窗口行为时，请在本机验证短按、长按、右键拖动、Esc 和点击外部关闭。多屏测试请记录各屏幕缩放比例。没有覆盖的环境请在 PR 中注明。

## 提交改动

- 每个 PR 专注一个问题。修复缺陷时，尽量附带回归测试。
- 只使用公开接口、可观察行为和有权分发的素材。请勿提交第三方私有代码或品牌资源。
- 提交前检查差异，移除本机路径、个人配置和敏感截图。
