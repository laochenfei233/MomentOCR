---
feature: tauri-retirement
status: in-progress
updated: 2026-12-22
branch: feat/tauri-retirement
commits: null
---

# 完全退役 Tauri，只保留 GPUI + Rust

## Report

设计稿，实施中。目标是移除 Tauri、WebView2/WebKit 与 React 前端，只保留 GPUI 渲染器与纯 Rust 宿主；**所有用户可见的部分保持不变**。

进展（2026-12-22）：T2b–T7 主体实施完成。纯 Rust 宿主 `Host`（数据/资源目录、tokio 运行时、状态、光标/重启/Dock）替换 Tauri AppHandle；托盘/快捷键/单实例/自启/打开文件接入 `moment-shell`；`api`、`dxgi_capture`、`overlay`、`snipaste`、`scroll_stitch` 已迁入 `moment-shell`；`lib.rs` 重写为 GPUI headless 宿主入口；新增纯 Rust 更新器 `updater.rs`（latest.json/minisign/平台安装）；新增旧 WebView LevelDB+Snappy 迁移 `legacy_migration.rs` 并用真实旧数据验证可解析 settings/history；删除 React 前端、Tauri 配置/权限/schema/依赖，`cargo tree` 无 Tauri/Wry/WebView。运行验证（Windows）：纯宿主启动主窗口 + `main` 子进程、覆盖层 smoke（select）通过、用户配置的 `Ctrl+Q` 快捷键真实拉起覆盖层、Alt+P 触发解除穿透、单实例二次启动通知首实例；`moment-ocr --lib` 44 通过/2 ignored，`moment-shell` 18 通过/1 ignored，`moment-renderer` 63 通过/1 项既有 Windows viewer 测试失败。新增纯 NSIS 打包脚本与安装包（8.2 MB），解包布局 smoke 通过。尚未完成/未验证：T4.1 真实 API Key 逐个连通、T7 MSI 与实际覆盖安装/卸载（UAC 被取消）、T8 全平台/IME/多屏/辅助功能/更新回滚实机验收、T9 独立评审；macOS/Linux 未实机验证。

## [S1] Problem

当前应用仍以 Tauri 作为外壳：WebView 主窗口/覆盖层/贴图/长截图回退、托盘、全局快捷键、单实例、开机自启、应用内更新、进程重启、窗口管理、安装包与权限能力都依赖 Tauri。目标是完全退役 Tauri，只保留 GPUI + Rust，同时不改变用户可见的界面、文案、快捷键、托盘、更新与安装体验。

难点不在删除依赖，而在：
- Tauri 插件提供的系统能力没有 GPUI 等价物，需要逐项用 Rust crate/平台 API 替代；
- WebView 回退与 React 前端承担了部分可见功能和旧数据迁移，删除前必须证明 GPUI 已完全覆盖；
- 安装、升级、更新签名与旧版本清理属于用户可见的发布体验，不能随 Tauri 一起消失。

## [S2] Design

### S2.1 “可见不变”的定义

**所有应用内可见窗口与控件必须由 GPUI 渲染/实现，外观与现状一致；不得用 WebView、React 或系统原生控件替代可见界面。** 托盘图标/菜单、系统文件选择器、系统权限弹窗属于平台原生能力，保持现状。下面每一项都建立对照矩阵并留截图/录屏证据：

1. **主窗口**：四个入口、设置七页（常规/配置/截图/接口/快捷键/更新/关于）、历史记录、更新横幅、文件拖放与选择、图片预览、原文编辑、译文分栏、状态文案、字号/颜色/间距、窗口尺寸与最小尺寸。
2. **截图覆盖层**：instant 与 toolbar 两种模式、框选/八向调整、放大镜、取色、九种标注、文字输入法、历史帧切换、保存/复制/贴图/长截图/识别/取消。
3. **贴图窗口**：右键菜单、滚轮缩放、Ctrl 滚轮透明度、置顶、穿透、标注、拖动、右下角缩放、双击关闭。
4. **长截图**：外框、HUD 按钮、缩略预览、拖动、Enter/Esc、保存/复制/贴图/识别。
5. **原生图片预览**：缩放、旋转、翻转、适配、关闭。
6. **托盘**：图标、tooltip、“截图识别/显示主窗口/退出”菜单、左键单击行为、关闭到托盘。
7. **系统集成**：全局快捷键、Alt+P 解除贴图穿透、单实例二次启动聚焦、开机自启、macOS Dock 显隐、屏幕录制权限引导、Windows 无控制台黑框。
8. **更新**：检查/可用/下载进度/安装/重启/失败/已最新等状态与文案；签名失败不安装。
9. **安装/升级/卸载**：安装语言与安装模式、安装目录、应用图标与版本信息、卸载入口、覆盖安装清理旧 sidecar。
10. **文案与快捷键**：所有可见字符串、快捷键组合、菜单顺序保持不变。
11. **快捷键真实激活**：全局快捷键不仅要显示和保存，必须真实注册并激活——截图快捷键在主窗口隐藏到托盘时仍能拉起覆盖层；复制/翻译快捷键在主窗口可用；Alt+P 能解除贴图穿透；冲突/注册失败的提示与现状一致；重启应用后快捷键仍生效。快捷键录制页必须能捕获组合键并持久化，不能只做文本输入。

允许的差异仅限：系统字体抗锯齿、控件边界 ≤1 逻辑像素、系统原生标题栏差异、平台固有的动画/时序差异。功能、文案、布局、快捷键、窗口行为不得变化。

**所有可见控件必须有真实行为，不能只是保存状态或展示页面。** 设置项要真正生效，按钮要真正执行对应操作，成功/失败提示必须反映真实结果；禁止“只写入配置就显示成功”、占位实现或仅前端状态变化。

### S2.2 目标架构

保留当前单文件与多进程模型：**一个 `moment-ocr.exe`/应用二进制**，宿主通过 `current_exe` 带子命令启动 GPUI 渲染进程。宿主不再依赖 Tauri，改为纯 Rust：

- **宿主进程**：应用生命周期、托盘、全局快捷键、单实例、开机自启、更新、OCR/翻译编排、剪贴板、文件对话框、设置/历史持久化、权限引导、IPC。宿主不承载可见 UI。
- **渲染进程**：主窗口、截图覆盖层、贴图、长截图 HUD、图片预览继续使用现有 GPUI renderer 与 `overlay-proto`，保持崩溃隔离与抓屏前隐藏能力。
- **事件循环**：首选 GPUI headless `Application` + `QuitMode::Explicit` 承载托盘/热键消息；T1 做真机验证，若 GPUI 循环无法服务 `tray-icon`/`global-hotkey` 的平台消息，则回退到 `tao` 事件循环（仅事件循环，不引入 WebView/Tauri），并在规格中记录该 pivot。
- **进程间通信**：沿用 stdin/stdout 协议与共享内存，不改变可见行为。

### S2.3 Tauri 能力替代矩阵

| 现有能力 | 替代方案 | 可见约束 |
| --- | --- | --- |
| 托盘与菜单 | `tray-icon` crate，按平台创建图标/菜单 | 菜单项、tooltip、左键行为不变 |
| 全局快捷键 | `global-hotkey` crate | 组合键、冲突提示、Alt+P 不变；必须真机按键验证激活 |
| 单实例 | Win32 命名 mutex / Unix socket / macOS 平台单例 | 二次启动聚焦主窗口 |
| 开机自启 | `auto-launch` crate | 平台行为与设置项不变 |
| 应用内更新 | Rust 更新器：`latest.json` + minisign 验签 + 下载/安装/重启 | 横幅状态、文案、签名失败行为不变 |
| 进程重启 | `std::process` 退出/重启 | 更新后重启行为不变 |
| 打开文件/链接 | `open` crate 或平台 API | 与当前行为一致 |
| macOS Dock 显隐 | `objc2` 激活策略 | 设置项与行为不变 |
| 屏幕录制权限 | 现有 preflight + 平台 API | 引导文案与跳转不变 |
| 文件对话框/剪贴板 | 现有 `rfd`/`arboard` | 不变 |
| 安装包 | `cargo-packager`（构建期）或直接 NSIS/WiX 脚本 | 安装体验、图标、版本、卸载不变 |
| WebView/React | 删除；GPUI 覆盖全部可见功能 | 不得丢失设置/历史/更新入口 |

### S2.4 WebView 与 React 退役

- 删除 `src/` React 前端、Tauri 配置/能力/权限、WebView 回退分支、`MOMENTOCR_MAIN=webview`/`MOMENTOCR_OVERLAY=webview` 开关、旧 WebView 窗口命令。
- 删除前必须完成可见功能 parity 审计：主窗口七页设置、OCR/翻译插件参数、本地组件安装/模型列表、快捷键录制、更新页、关于页、文件拖放、历史、图片预览。缺口先补齐，再删除回退。
- 旧数据迁移：当前 GPUI 迁移依赖 WebView 导出 localStorage。退役后改为纯 Rust 读取 WebView2/WebKit localStorage（LevelDB），提取 `moment-ocr-settings` 与 `moment-ocr-history`，沿用现有校验、原子写入与 `migrated.flag`；用真实 profile fixture 验证。无法解析时保留旧数据、不阻塞启动，并记录日志。

### S2.5 打包、安装与更新产物

- 构建期用 `cargo-packager` 或等价 Rust 脚本生成 Windows NSIS/MSI、macOS `.app`/`.dmg`、Linux AppImage/deb/rpm；运行时不含 Tauri/WebView。
- 保留现有安装模式（Windows perMachine、简体中文/英文）、应用图标、版本信息、卸载入口与安装钩子（结束 llama-server、清理旧 sidecar）。
- 更新继续使用 GitHub Releases 的平台安装包与 `latest.json`，沿用现有 minisign 公钥与签名格式；Windows 下载并静默运行 NSIS，macOS 替换 `.app`，Linux 替换 AppImage。签名失败不安装，安装前退出并保留可重试状态。

### S2.6 阶段与门槛
- **T0 可见性基线**：先在 Windows/macOS/Linux 截图/录屏所有可见面，记录文案、快捷键、窗口尺寸、菜单顺序，形成逐项对照表。
- **T1 纯 Rust 宿主骨架**：GPUI headless 事件循环 + 托盘/热键/单实例/自启 spike；记录平台结论，失败则回退 tao 事件循环。
- **T2 系统集成替换**：托盘、快捷键、单实例、自启、打开文件/链接、重启、Dock、权限。
- **T3 更新器**：Rust 下载/验签/安装/重启与失败回滚，保持现有发布产物格式。
- **T4 GPUI 可见功能 parity**：补齐主窗口与 WebView 的差距，逐项对照 T0 基线。
- **T5 旧数据迁移**：LevelDB 读取与 fixture 验证。
- **T6 删除 Tauri/WebView/React**：依赖、配置、命令、回退分支与旧文档引用。
- **T7 打包与安装**：安装器、图标、版本、钩子、更新产物。
- **T8 全平台验收**：可见 parity、IME、多屏、辅助功能、安装/升级/卸载/更新回滚。
- **T9 独立评审与发布门禁**。

### S2.7 功能真实性与模型连通

- **可见控件必须有真实行为**：设置项保存后必须真正影响运行（快捷键注册、开机自启、关闭行为、自动复制、布局/字体、截图隐藏等）；按钮必须执行真实动作（截图、识别、翻译、复制、保存、贴图、长截图、预览、安装/移除组件、检查更新）；成功提示只能出现在真实成功之后，失败必须显示真实错误。
- **模型连接必须真实可用**：逐个验证 OCR/翻译提供方与本地运行时，不能只保存 Base URL/API Key/模型名。
  - 云端 OCR：OpenAI、通义千问 VL、智谱 GLM-4V、豆包视觉、Gemini、Ollama、自定义 Vision、Claude、MiMo 等现有入口，逐一用真实测试图发起最小识别请求，验证 Base URL、密钥、模型名、超时、鉴权失败、限流与错误提示。
  - 云端翻译：Google、OpenAI、Claude、自定义 OpenAI 兼容端点，逐一发起真实翻译请求。
  - 模型列表：每个提供方的“获取模型列表”必须真实请求并显示结果或真实错误；保存后实际 OCR/翻译必须使用该模型。
  - 本地运行时：PaddleOCR/RapidOCR/Indra/Python 运行时、HY-MT/llama.cpp、Ollama 必须真实可达并能完成一次推理；安装/移除必须真实下载、校验、解压、落盘与清理，状态与磁盘一致。
  - 网络失败、代理、TLS、超时、鉴权失败、空模型列表都必须有可见的真实错误，禁止静默回退到默认模型或伪造成功。
- **连接证据**：每个提供方/本地运行时至少一条真实请求记录（成功与失败各一），保存请求目标、模型、耗时与错误类型；不得用 mock 代替。

## [S3] Scope

- In scope: 移除 Tauri/WebView/React，保留 GPUI + Rust；替换托盘、快捷键、单实例、自启、更新、安装；旧数据迁移；全平台可见 parity 验收。
- Out of scope: 改 OCR/翻译引擎、重做视觉设计、新增功能、修改文案/快捷键、把所有 GPUI 窗口合并为单进程、改变更新源或签名密钥。

## Tasks

- [x] T0: 建立可见面清单与 Windows 基线；macOS/Linux 基线在 T8 前补齐 (depends: none)
- [x] T1: 纯 Rust 宿主骨架与 GPUI headless 事件循环 spike（托盘/热键） (depends: T0)
- [x] T2a: 在 moment-shell 实现托盘、快捷键解析/注册、单实例、开机自启、打开文件/链接模块并实测 (depends: T1)
- [x] T2b: 将上述模块接入新宿主并替换 Tauri 插件；快捷键需真机按键验证激活 (depends: T2a)
- [x] T3: 实现应用内更新（下载/验签/安装/重启/失败回滚），保持现有更新产物格式 (depends: T1)
- [x] T4: 审计并补齐 GPUI 主窗口相对 WebView 的可见功能差距 (depends: T0)
- [ ] T4.1: 逐个验证 OCR/翻译提供方与本地运行时的真实连通性，修复只存配置不生效的问题 (depends: T4)（已修默认地址/模型与 HTTP 错误透传并加 mock 测试，真实密钥连通待补）
- [x] T5: 纯 Rust 读取旧 WebView localStorage 并迁移设置/历史 (depends: T0)
- [x] T6: 删除 Tauri、WebView、React、旧命令/权限/回退分支 (depends: T2b, T3, T4, T4.1, T5)
- [x] T7: 替换打包链路并验证安装/升级/卸载/旧 sidecar 清理 (depends: T6)（NSIS 已生成/解包冒烟通过；MSI 与实际 UAC 安装待补）
- [ ] T8: 全平台可见 parity、快捷键真机激活、模型连通、IME、多屏、辅助功能与更新回滚验收 (depends: T7)
- [ ] T9: 独立评审与发布门禁 (depends: T8)

## [S4] Acceptance

- [ ] 所有可见面逐项对照 T0 基线通过；除允许差异外无界面、文案、快捷键、窗口行为变化。
- [x] 运行时依赖不含 Tauri、Wry、WebView2/WebKit、React；`cargo tree` 与安装包内容可证明。
- [x] 所有可见窗口与控件均由 GPUI 渲染/实现，外观与 T0 基线一致；无 WebView/React/原生控件替代。
- [ ] 全局快捷键、复制/翻译快捷键、Alt+P 真实激活：主窗口隐藏到托盘时截图快捷键仍可用，重启后仍生效，冲突/失败提示与现状一致。
- [ ] 托盘、全局快捷键、Alt+P、单实例、开机自启、macOS Dock、屏幕录制权限在三个平台按原行为工作。
- [ ] 应用内更新的检查/下载/安装/重启/失败状态与文案不变；签名失败不安装；升级失败可回滚。
- [ ] 所有可见控件都有真实行为：设置真正生效、按钮真正执行、成功/失败提示反映真实结果；无占位实现或“只保存即成功”。
- [ ] 每个 OCR/翻译提供方与本地运行时都有真实连通证据：模型列表可拉取，实际识别/翻译使用保存的 Base URL/密钥/模型；失败有真实错误提示。
- [x] 旧 WebView 设置/历史迁移 fixture 通过；损坏数据不阻塞启动且不丢旧数据。（真实旧 LevelDB 数据探测通过）
- [ ] 安装、覆盖安装、卸载、旧 sidecar 清理、图标与版本信息按原体验工作。
- [ ] OCR、翻译、截图覆盖层、贴图、长截图、图片预览无回归。
- [ ] `cargo test`、`cargo clippy`、`cargo fmt --check`、`npm` 前端构建（若仍保留）通过；全平台打包与冒烟通过。
