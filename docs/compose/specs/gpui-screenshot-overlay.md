---
feature: gpui-screenshot-overlay
status: in-progress
updated: 2026-12-16
branch: feat/native-ui
base: origin/master@9fb03c1
worktree: .worktrees/native-ui
commits: null
---

# GPUI 原生截图覆盖层（替换 WebView 覆盖层）

## Report

实施进展（M1 热路径，2026-12-16）：已建立 Cargo workspace（`overlay-proto`、`renderer`），GPUI 0.3.0 锁定版本并用 `runtime_shaders` 规避本机缺少 Metal 离线工具链；`overlay-proto` 协议与共享内存往返测试通过；`renderer` 实现 instant 模式的冻结帧纹理、遮罩、跨屏坐标选区、尺寸标签、原始像素放大镜与取色标签、Esc 取消、Ready 握手与窗口隐藏复用；主进程 `gpui_overlay.rs` 负责启动/保温/共享帧释放/动作与错误回传，1.5s 未就绪超时，`MOMENTOCR_OVERLAY=webview` 可回退旧实现。toolbar 模式仍走旧 WebView 路径，标注、合图导出、退役 WebView、Windows/真机性能对比与文字输入法尚未实施（T4–T6 待做）。已有证据：`overlay-proto` 2 项测试通过；`renderer` 5 项几何/像素测试通过；`handshake.rs`（`--ignored`）真机拉起渲染器验证 Prepare→Ready→复用→Shutdown 退出 0；`cargo test -p moment-ocr --lib` 40 通过、2 ignored；`npm run build` 通过。真实鼠标选区与跨屏 UI 尚未人工验证。已修复真实拖选结束黑屏：事件分发期间对当前窗口 `handle.update()` 会失败，改为缓存 NSWindow 指针直接 `orderOut`；已修复快速截图偶发把主窗口拍入：macOS 抓屏前在主线程同步设置 `NSWindowSharingNone` + `orderOut`，抓屏后恢复 `NSWindowSharingReadOnly`（teardown 兜底恢复）；合成帧冒烟确认覆盖窗口在动作后从 onscreen 列表消失（renderer 进程保温保留）。本地打包应用自动交互冒烟（`MOMENTOCR_SMOKE_INSTANT=select|cancel` + `MOMENTOCR_SMOKE_FAKE_CAPTURE=1`，合成帧 + 渲染器内部模拟拖选/取消）通过：select 路径 renderer 启动→`gpui overlay ready`→`gpui overlay action ocr 400x240`→生成裁剪 PNG；cancel 路径 `gpui overlay action cancel` 且不生成裁剪文件。工作树打包产物无屏幕录制 TCC 权限，真实抓屏与真实鼠标事件仍需人工验证。独立评审发现的超时 TOCTOU、错误双报、非 macOS 复用状态残留、全屏未就绪先显示已修复；`Activity` 心跳用于重置主进程 120s 空闲计时。打包：新增 `scripts/prepare-renderer.mjs` + Tauri `externalBin` sidecar（`moment-overlay-renderer`），`.app` 已包含渲染器（Contents/MacOS，11MB）且可执行；`tauri.conf.json` 的 before 命令会先构建 sidecar。`npm run tauri build -- --config '{"bundle":{"createUpdaterArtifacts":false}}'` 本地通过（无签名私钥时正常打包仍会在 updater 签名一步报错）。CI 升级到 Rust 1.100.1，并通过 `src-tauri/vendor/screenshots` 显式标注 Wayland portal `method_call` 返回 `()` 修复 never-type fallback 编译失败。Windows/Linux 已接入渲染器：Windows 使用 GPUI `WindowKind::PopUp`（无边框+置顶工具窗）并按显示器全局逻辑坐标落位，Linux X11 使用 `PopUp`，Wayland 使用 `LayerShell`（Overlay 层，需要合成器支持 wlr-layer-shell；GNOME Wayland 会回退报错提示）。非 macOS 暂不保温复用窗口，结束时延迟销毁重建；Linux 主窗口隐藏采用同步主线程 hide + 20ms 等待。以上 Windows/Linux 路径尚未在对应平台真机验证，需 CI/真机补测。

原设计概要：截图覆盖层改用 GPUI 原生绘制，复用现有抓屏、OCR、剪贴板与权限体系；目标是从截图链路中去掉 WebView 窗口，而非仅优化 WebView。图片预览规格见 `native-image-viewer.md`，两者共用同一个 GPUI 渲染程序。

## [S1] Problem

当前每屏一个 WebView 覆盖层：抓屏帧要经 JPEG 编码、Base64 传递、WebView 解码后才显示。Windows 双屏历史实测（`docs/compose/spec/native-overlay.md:16–33`）显示，快捷键到出罩 150ms、到画面 220ms，其中覆盖层显示约 55ms/屏。最近的两次 macOS 修复（主线程 setLevel、图片解码前绘制放大镜）也集中在 WebView 路径。

只替换热路径、保留小 WebView 工具栏的旧设计无法去掉 WebView，因此改为整体替换覆盖层。

## [S2] Design

### S2.1 进程与职责边界

- **主进程（现有 Tauri 应用）继续负责**：全局快捷键与托盘、屏幕录制权限预检与抓屏、隐藏主窗口、会话互斥锁与空闲超时、OCR、剪贴板、保存、贴图存储、长截图流程。抓屏必须留在主进程，权限授权记在主应用 bundle 上。
- **渲染进程（新增 GPUI sidecar）负责**：全部覆盖层窗口、帧纹理上传、遮罩/选区/放大镜/取色/工具栏/标注/导出合图、会话内的键鼠交互。所有显示器的覆盖层窗口在同一渲染进程、同一事件循环内，跨屏拖选无需进程间同步。
- **为什么不同进程内嵌 GPUI**：Tauri（tao）与 GPUI 各自需要主线程 UI 事件循环，在 macOS 上叠加两个事件循环没有可靠路径；独立进程还能隔离渲染崩溃，不拖垮 OCR 主程序。代价是进程启动与 IPC，见 S2.2、S2.6。
- **依赖隔离**：改为 Cargo workspace，新增 `renderer` crate（只依赖 GPUI，不依赖 Tauri）与共享协议小 crate；主程序不依赖 GPUI，渲染器不依赖 Tauri。GPUI 版本精确锁定。

### S2.2 帧传递与窗口

- 主进程抓屏后直接把原始 RGBA 帧放入平台共享内存（macOS POSIX 共享内存、Windows 文件映射；名称含会话号与显示器序号），随控制消息发送描述符：全局物理坐标 x/y/w/h、源帧尺寸与 stride、scale。显示链路不再做 JPEG/PNG 编码和 Base64；落盘/剪贴板所需编码仍在主进程按需进行。
- 渲染器把共享内存帧一次性拷贝进 `RenderImage` owned buffer 后上传为 GPU 纹理（GPUI 纹理接口要求 owned buffer；不做逐像素通道转换、JPEG/PNG 编码或 Base64 传输）；确认上传完成后才回执释放，主进程在所有显示器回执后解除映射。取消、失败、渲染器退出都按会话号释放全部映射。
- 渲染器首次启动时预建每屏一个隐藏的全屏无边框窗口并复用；窗口隐藏不出现在任务栏与切换器。macOS 需要 level 25（盖住菜单栏）并加入所有 Space，Windows 需保证置顶与正确的物理落位。焦点给光标所在屏窗口，键盘事件由该窗口接收后在渲染器内统一分发。
- 坐标约定：渲染器内部交互用全局物理像素；GPUI 布局用逻辑像素，只在边界按各屏 scale 换算一次，与主进程裁剪坐标一致。

### S2.3 会话生命周期

`空闲 → 主进程准备（隐藏主窗口、抓屏）→ 唤醒/启动渲染器 → 全屏纹理就绪后同时显示 → 交互 → 动作/取消 → 隐藏 → 保温 5 分钟后退出`

- 渲染器按需启动：首次截图时启动；会话结束后保持保温 5 分钟以覆盖连续截图，超时退出进程。预热与非预热的首帧耗时分开记录。
- 所有屏纹理上传完成后才一起显示，避免逐屏闪烁和跨屏丢事件。显示前不放行输入；等待期按 Esc 可取消。
- 主进程是会话生命周期与结果的唯一权威：携带唯一会话号的准备消息开启一轮，新会话开始即作废旧轮。渲染器只上报动作与结果，不在本地触发 OCR/保存/贴图。
- 渲染器上报的动作：`OCR(全局物理选区)`、`Copy(选区+合图)`、`Save(选区+合图)`、`Pin(选区+合图+位置)`、`LongScreenshot(选区)`、`Cancel`、`Error(原因)`。选区裁剪与 OCR 由主进程从原始帧完成；带标注的交付像素由渲染器离屏合成后经共享内存回传，主进程负责编码与写入。合图回传协议必须做尺寸上限与完整性校验。
- 会话内选区、标注、撤销/重做状态由渲染器持有；`Snipaste` 历史回放等既有入口产生的会话同样走本设计。

### S2.4 交互与功能对齐

- 两种模式保持不变：instant 松开即识别一次；toolbar 保留选区调整、工具栏、标注、取色、历史、贴图、长截图入口，不改变主界面流程。
- 与现有 `src/screens/SnipasteOverlay.tsx` 对齐：九种标注（pen、line、arrow、rectangle、ellipse、text、mosaic、blur、highlighter）、颜色与线宽/字体样式、撤销重做及快捷键、工具快捷键 `p l a r e h t m b`、保存/复制/贴图/长截图/识别/取消。马赛克与模糊从原始帧像素采样，预览与导出使用同一份采样数据。
- 放大镜与取色器直接读取原始帧像素：放大镜显示真实像素；取色器返回精确 RGBA，不受 JPEG 压缩影响。
- 视觉与操作沿用 Apple 直接操作原则：遮罩之外区域压暗，选区边框与物理像素尺寸标签随指针即时更新（不使用会延迟反馈的过渡动画）；标签贴边时翻转并限制在当前屏内；放大镜在光标所在屏内定位并翻转避让。
- 文字标注需要中文输入法候选窗与上屏，属高风险项：T1 先验证 GPUI 的 IME 能力，未通过前不得进入 M2 完成态，也不得用去掉文字工具的方式绕过。

### S2.5 失败、清理与回退

- 渲染器启动失败、未在 1.5 秒内就绪、运行中崩溃或管道断开：主进程取消本轮、释放映射、解锁、向主界面发一次 `snipaste-error`，下一次快捷键可立即重试。取消不报错。
- 渲染器子进程在控制管道关闭或父进程退出时自行退出；主进程退出时兜底结束子进程，不残留孤儿进程。
- 每轮结束清空纹理、标注、撤销栈与临时缓冲；连续多轮不得出现映射或显存持续增长。
- 灰度期保留功能开关在旧 WebView 覆盖层与 GPUI 覆盖层之间切换以便同机对比；M3 验收通过后删除开关与 WebView 覆盖层实现。

### S2.6 测量与取舍

- 在参考设备（Windows 4K@150% + 1080p@125% 双屏；macOS Retina）先用改动前版本重新测基线：快捷键到出罩、到画面、到可交互，拖动时帧间隔；再测 GPUI 版相同指标。区分渲染器冷启动与保温态，分别给出样本数、中位数与 P95。
- 目标：保温态快捷键到全屏冻结画面可交互 P95 ≤ 80ms；60Hz 显示下拖动帧间隔 P95 ≤ 17ms；冷启动只记录并对比基线，不硬性规定通过线。
- 记录截图期间主进程 + 渲染器进程树内存、空闲保温内存、安装包体积增量。回执只是代理指标，另用录屏抽查闪白、旧帧与跨屏拼缝。
- 若实测不达目标或文字输入法无法满足，先报告证据再调整设计，不默默降级为 WebView。

## [S3] Scope

- 包含：GPUI 渲染进程与主进程协议、全屏覆盖层绘制与交互、工具栏与标注、合图回传、失败清理、同机性能对比、最终移除 WebView 截图覆盖层。
- 不包含：抓屏驱动改动、OCR 引擎与翻译、主界面/设置/结果编辑、贴图窗口与长截图预览窗的渲染替换（仅保留既有调用入口）、图片预览窗口（另见 `native-image-viewer.md`）。

## Tasks

- [ ] T1：技术验证（GPUI 锁定版本、独立窗口、macOS level 25 与跨 Space、多屏与混合 DPI、共享内存纹理上传、键盘路由、中文 IME）；记录结论与风险（depends: none，covers: S2.1, S2.2, S2.4）。
- [ ] T2：建立 workspace 与共享协议 crate；实现渲染器启动/保温/退出、会话号隔离、帧共享内存与释放、动作上报；覆盖崩溃、超时、孤儿清理测试（depends: T1，covers: S2.1, S2.2, S2.3, S2.5）。
- [ ] T3：M1 覆盖层热路径：多屏冻结背景、遮罩、跨屏选区、尺寸标签、放大镜、取色、instant 识别、取消与错误（depends: T2，covers: S2.3, S2.4）。
- [ ] T4：M2 工具栏与标注：九种工具、样式、撤销重做、合成导出、保存/复制/贴图/长截图/识别、文字输入法（depends: T3，covers: S2.4）。
- [ ] T5：与 WebView 基线同机对比并独立评审（depends: T4，covers: S2.6）。
- [ ] T6：默认启用 GPUI、删除功能开关与 WebView 覆盖层代码及相关路由/样式，跑完整回归（depends: T5，covers: S2.5）。

## [S4] Acceptance

- [ ] 保温态快捷键到全屏冻结画面可交互 P95 ≤ 80ms（参考设备实测样本与分布）；拖动帧间隔 P95 ≤ 17ms；冷启动与基线对比数据齐全。
- [ ] 跨屏拖选、混合 DPI 裁剪与现有版本同图比对：裁剪物理像素尺寸和拼缝一致；即时模式只触发一次 OCR；工具栏选区调整正常。
- [ ] 九种标注、样式、撤销重做、快捷键、取色（原始 RGBA）、放大镜、保存、复制、贴图、长截图入口、取消全部通过；中文文字标注可正常输入与上屏。
- [ ] 渲染器启动失败、超时、会话中崩溃、旧会话晚到消息各有测试：只报一次错、可立即重试、无旧帧、无残留映射或进程。
- [ ] 连续 30 轮截图无映射/内存持续增长；保温超时后无渲染器进程；主进程退出无孤儿。
- [ ] 退役后截图路径不再创建 WebView 窗口（日志与代码检查为证），原有 OCR、复制、贴图、长截图回归通过。
