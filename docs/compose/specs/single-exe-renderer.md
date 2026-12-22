---
feature: single-exe-renderer
status: delivered
updated: 2026-12-22
branch: feat/single-exe-renderer
commits: 0693caa..83bb4ca
---

# 单文件 GPUI 渲染器（合并进 moment-ocr.exe）

## Report

**What was built** — GPUI 渲染器从独立 sidecar 改为 `moment_renderer` 库，宿主在 `src-tauri/src/main.rs` 中先按 `pin`/`scroll`/`main`/`overlay` 子命令分派，未命中才启动 Tauri。宿主通过 `current_exe` 重新启动自身承载 GPUI，`MOMENTOCR_RENDERER` 仍可覆盖；`externalBin`、`prepare:renderer` 脚本与相关 npm/CI 配置已删除。Windows 上关闭 Tauri 默认清单，复用 GPUI 清单，解决重复 MANIFEST 链接错误。T0 前置提交带入 Windows 修复：GPUI 窗口拖动、renderer 控制台黑框、GPUI 模式跳过 WebView 预热、`scroll_capture.rs` 编译修正。

**Verification** — `cargo test --release -p moment-renderer`：63 通过，1 项 `viewer::tests::error_messages_cover_missing_and_directory` 为 PRE-EXISTING（Windows 下 `/tmp` 目录假设不成立）；`cargo test --release -p moment-ocr --lib`：50 通过、3 ignored；`npm run build` 通过；`npm run tauri build -- --config '{"bundle":{"createUpdaterArtifacts":false}}'` 通过，NSIS 10.53 MiB、MSI 15.97 MiB；安装包内容仅 `moment-ocr.exe`（MSI 另含 `moment_ocr_lib.dll` 与脚本），无 `moment-overlay-renderer.exe`；冒烟中观察到宿主及 `main`/`overlay` 子进程均为同一 `moment-ocr.exe`，sidecar 进程数 0；select/cancel 两条 smoke 均启动成功，宿主退出后进程数为 0；贴图/HUD/主窗口拖动位移分别 120×40、60×40、50×30，均与光标一致；NSIS 覆盖安装后旧 sidecar 被删除，安装版启动出现 `moment-ocr.exe main` 子进程且无 sidecar 进程。`handshake` 集成测试已显式传 `overlay`，并限定为 macOS 保温复用场景。

**Journey log** — ① GPUI 0.3.0 的 Windows 后端未实现 `start_window_move`，改为 Win32 手动拖动并补齐三处调用。② Tauri 与 GPUI 同时链接会重复嵌入 Windows 清单，`CVTRES CVT1100`；关闭 Tauri 默认清单，保留更完整的 GPUI 清单。③ `autobins` 仍会把 `src/main.rs` 当作 bin，导致 lib 无 `fn main` 编译失败；设置 `autobins = false` 并保留开发/测试用 `src/bin.rs`。

## [S1] Problem

安装包与安装目录目前包含两个可执行文件：Tauri 宿主 `moment-ocr.exe` 与 GPUI 渲染器 sidecar `moment-overlay-renderer.exe`。构建依赖 `scripts/prepare-renderer.mjs` 预先编译 sidecar，并通过 Tauri `externalBin` 打包；这带来 sidecar 与宿主版本/路径必须匹配、构建链多一步、发布产物多一个文件的问题。

GPUI 与 Tauri（tao）都要求主线程 UI 事件循环，GPUI 构造 `Application` 时还会断言主线程，因此不能把 GPUI 并入宿主进程。目标改为：**单个 moment-ocr.exe 承载两种运行模式**，宿主通过 `current_exe` 带子命令重新启动自身运行 GPUI，保持独立进程、崩溃隔离和跨平台可行性。

## [S2] Design

### S2.1 渲染器改为库

`renderer` crate 保留现有源码布局，转为库目标 `moment_renderer`，不再作为打包 sidecar；仅保留开发/集成测试用 bin 目标（不打包）。导出：

```rust
pub fn run(args: Vec<String>) -> bool
```

按 `args[1]` 分派：`pin` → `pin::run(args)`、`scroll` → `scroll::run(args)`、`main` → `main_window::run()`、`overlay` → 现有覆盖层入口；其余返回 `false`。宿主 crate 增加对 `moment-renderer` 的路径依赖，`src-tauri/src/main.rs` 在调用 Tauri `run()` 前先调用该分派，命中即运行 GPUI 并退出，未命中才启动 Tauri。子进程在 Tauri 初始化前分流，不触发单实例插件。

### S2.2 进程与启动定位

`gpui_overlay::renderer_binary()` 改为：优先 `MOMENTOCR_RENDERER` 环境变量覆盖，否则返回 `std::env::current_exe()`。覆盖层启动显式追加 `overlay` 子命令；主窗口、贴图、长截图继续使用 `main`、`pin`、`scroll`。宿主与 GPUI 仍为同二进制不同进程，沿用 `CREATE_NO_WINDOW`、孤儿回收、崩溃隔离与超时逻辑；`MOMENTOCR_RENDERER` 保留为开发/回退入口。

### S2.3 打包与脚本

删除 `tauri.conf.json` 的 `bundle.externalBin`；`beforeBuildCommand` 改为 `npm run build`，`beforeDevCommand` 改为 `npm run dev`。删除 `package.json` 的 `prepare:renderer`、`build:tauri`、`dev:tauri` 与 `scripts/prepare-renderer.mjs`；同步移除 `.github/workflows/release.yml` 中 sidecar 目标三元相关的注释/环境变量。安装目录与安装包不再包含 `moment-overlay-renderer.exe`。

GPUI 依赖会嵌入自己的 Windows 清单（PerMonitorV2 DPI、Common Controls v6、SegmentHeap），与 Tauri 默认清单同时链接会触发 `CVTRES CVT1100` 重复 MANIFEST；因此 `build.rs` 改用 `WindowsAttributes::new_without_app_manifest()`，保留 GPUI 清单。

旧版本把 `moment-overlay-renderer.exe` 作为 sidecar 装在根目录；NSIS 覆盖安装不会删除不再打包的旧文件，因此在 `NSIS_HOOK_POSTINSTALL` 中显式删除 `$INSTDIR\moment-overlay-renderer.exe`。

### S2.4 前置修复

分支先带入工作区已有的 Windows 修复，作为独立提交：GPUI 窗口拖动（贴图、长截图 HUD、主窗口顶栏；`native_window` 的 Win32 光标/窗口原点/移动封装）、renderer 子进程控制台黑框（`CREATE_NO_WINDOW`）、GPUI 覆盖层启用时跳过 WebView 覆盖层预热，以及 `scroll_capture.rs` 的 `&AppHandle` 编译修正。合并后继续沿用这些修复。

## [S3] Scope

- In scope: renderer 转库与宿主分派、`current_exe` 自启动与 `overlay` 子命令、移除 sidecar 打包链路、构建/测试/打包与运行冒烟、Windows 修复前置提交（拖动、控制台黑框、WebView 预热、编译修正）。
- Out of scope: 同进程运行 GPUI、GPUI/OCR/翻译功能改动、移除 `MOMENTOCR_RENDERER` 回退、macOS/Linux 实机验收（本机仅验证 Windows，其余留 CI/后续）、清理历史构建产物目录中的旧 sidecar 文件。

## Tasks

- [x] T0: 将工作区已有的 Windows 修复（拖动、控制台黑框、WebView 预热、编译修正）作为独立提交带入分支 (depends: none)
- [x] T1: renderer crate 转为库并导出 `run(args) -> bool` 分派 pin/scroll/main/overlay (depends: T0)
- [x] T2: 宿主依赖 moment-renderer，在 `src-tauri/src/main.rs` 中于 Tauri 启动前分流 (depends: T1)
- [x] T3: `renderer_binary()` 改为 current_exe，覆盖层启动追加 `overlay` 子命令 (depends: T2)
- [x] T4: 移除 externalBin、prepare-renderer 脚本与相关 npm/CI 配置 (depends: T3)
- [x] T4.1: 关闭 Tauri 默认 Windows 清单以复用 GPUI 清单，解决重复 MANIFEST 链接错误 (depends: T2)
- [x] T4.2: NSIS 覆盖安装时清理旧 sidecar 文件 (depends: T4)
- [x] T5: 验证构建、测试、打包与运行冒烟 (depends: T4)

## [S4] Acceptance

- [x] 安装目录与安装包不再包含 `moment-overlay-renderer.exe`，`tauri.conf.json` 无 `externalBin`。
- [x] 主窗口、截图覆盖层、贴图、长截图 HUD 均由 `moment-ocr.exe` 子进程承载，功能正常。
- [x] 截图 smoke（select/cancel）通过；贴图、HUD、主窗口拖动不回归；退出无孤儿进程。
- [x] `cargo test -p moment-renderer`（1 项 Windows viewer 测试为 PRE-EXISTING）与 `cargo test -p moment-ocr --lib` 通过；`npm run build` 通过。
- [x] NSIS/MSI 安装包可生成；NSIS 覆盖安装后应用可启动并使用 GPUI 窗口（MSI 仅验证生成）。
