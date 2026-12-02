---
feature: long-screenshot
status: in-progress
updated: 2026-12-02
branch: feat/long-screenshot
worktree: .worktrees/long-screenshot
commits: ""
---

# 长截图（滚动拼接）

## Report

待交付后回填。

## [S1] Problem

现有长截图实现无法正常使用，且交互入口与图标均存在缺陷：

1. **入口与图标不对**：旧实现挂在主窗口顶栏，图标错用了 Feather 的「上传」图标（托盘 + 向上箭头）并误复用 `tab === 'snipaste'` 高亮态，随后在 `cdcc646` 临时下线；截图框选后的工具栏里没有长截图入口，图标库 `src/lib/icons.tsx` 也缺少语义正确的长截图图标。
2. **无法在帧间滚动**：旧 `snipaste_capture_next` 隐藏覆盖层仅 `150ms` 即重新抓全屏并盖回，用户既不能手动滚动目标页面，也无自动滚动能力；底部「继续截图 / 完成拼接」容器缺 `stopPropagation()`，按下即触发重新框选并卸载按钮。
3. **忽略选区且拼接算法失效**：旧实现每次都拍整块屏幕并清空选区，导致无法针对局部区域长截图；`find_overlap_rgba` 对比的是镜像单行（`old_height - 1 - offset` vs `offset`），遇到纯色边或固定栏会直接误判；首帧走后台异步 PNG 落盘还存在空列表竞态。
4. **收尾写死为 OCR**：拼接完成只能直接送去 OCR 识别，无法预览确认拼接效果，也不能直接保存、复制或贴图。

## [S2] Design

### S2.1 入口与图标

- **截图工具栏入口**：在 `src/screens/SnipasteOverlay.tsx` 框选后的玻璃工具栏动作区（`保存 / 复制 / 贴图` 旁、`识别` 左侧）新增「长截图」图标按钮（`title="长截图（滚动拼接）"`）。
- **新图标**：在 `src/lib/icons.tsx` 新增 `IconLongScreenshot`，沿用 24×24、2px 圆角描边、`currentColor` 线性风格：上方完整取景框 + 底部向下敞口/延伸双箭头（视觉语义为“向下延伸滚动截取”），明确区分于保存（落盘）、复制、贴图和识别图标。
- **选区前置校验**：
  - 选区跨多个显示器时拒绝启动并弹轻提示「长截图仅支持单显示器内的选区，请重新框选」，停留在当前覆盖层。
  - 选区物理宽高小于 `40 × 40` 时提示「选区太小，无法开始长截图」。
  - 点击「长截图」后忽略当前未落盘的覆盖层临时标注，以当前物理选区 `gRect` 进入实况滚动捕获。
- **清理失效旧路径**：移除旧独立长截图入口与死代码（`SnipasteMode::Long`、`start_long_screenshot`、`snipaste_capture_next`、`snipaste_stitch_screenshots`、`LONG_SCREENSHOT_PATHS`、`App.tsx` 中的 `handleLongScreenshot` 与占位注释、`SnipasteOverlay.tsx` 底部旧按钮块、`snipasteStore.ts` 未使用的 `isLongScreenshot`/`longScreenshotPaths`/`currentStitchedPath`），并同步从 `main-commands` 与 `overlay-commands` ACL 移除废弃命令。

### S2.2 滚动捕获窗口编排与生命周期

点击「长截图」后调用 `scroll_capture_start(rect)`（全局物理坐标）：

1. **会话互斥与收起覆盖层**：
   - 持有独立互斥锁 `SCROLL_LOCK` 与会话代次 `SCROLL_SEQ`。长截图进行中时，普通截图入口 `start_overlay_session` 返回拒绝（避免双会话冲突）。
   - 调用 `teardown_session_hidden` 收起并保留复用的 `snipaste-overlay-*` 窗口，**保持主窗口隐藏**（等待结束/取消时再按去向处理）。
   - Windows 上等待 `DwmFlush × 2` 确保覆盖层从桌面合成中摘除后，抓取目标选区首帧作为 Frame 0。
2. **外框指示窗 `scroll-frame`（纯视觉、鼠标完全穿透）**：
   - 无装饰、透明、置顶、不进任务栏、无投影、不可改尺寸，物理落位后启用 `set_ignore_cursor_events(true)`，鼠标滚轮、点击与拖动全部穿透给底层目标应用。
   - 几何向 `rect` 四周外扩 `B = 3` 物理像素并夹在所属显示器内：`fx = (rx - B).max(mx)`、`fy = (ry - B).max(my)`、`fr = (rx + rw + B).min(mx + mw)`、`fb = (ry + rh + B).min(my + mh)`。
   - 仅在 `rect` 之外的外环绘制 2–3px 亮色描边（手动待命 `#007AFF` 蓝、自动滚动中 `#34C759` 绿、触底/上限 `#FF9500` 琥珀），**绝不在 `rect` 内部绘制任何像素**。贴显示器边缘的一侧无外环空间则不向内回画，确保截得的画面 100% 不含边框，抓帧零闪烁。
3. **交互式浮动控制条 + 实时缩略预览窗 `scroll-hud`**：
   - 无装饰、透明底、置顶、不进任务栏、带系统投影，可拖动（自目标命令 `scroll_hud_start_drag`），沿用 `.sn-glass` 浅色玻璃材质。
   - 物理初始落位尽量避开 `rect`：优先摆在 `rect` 右侧 `+10px`，其次左侧 `-10px`，再其次下方/上方，仍放不下（如全屏选区）则贴当前显示器右下角留 16px 边距。
   - **零遮挡兜底**：每次抓帧前检查 `scroll-hud` 当前物理外框是否与 `rect` 相交；不相交直接抓帧（零闪烁）；相交时（全屏选区或用户把 HUD 拖入选区）在 Windows 上对该窗临时 `DWMWA_CLOAK` + `DwmFlush`（非 Windows 临时 `hide()`），抓完立刻恢复，防止控制条入镜。
   - **HUD 内容**：
     - 顶部可拖拽标题条：状态圆点 + 状态文案（`手动滚动中` / `自动滚动中` / `已滚动到底部` / `已暂停` / `已达最大高度`）+ 帧数与实时总尺寸 `W × H`；
     - 中部实时缩略预览区：固定宽度（~204px）、最大高度 ~240px，展示最新拼接长图缩略图（自动滚到最底部，让用户看清最新接缝）；
     - 底部控制区：「自动滚动 / 暂停」切换按钮、「完成」（主按钮）、「取消」按钮；在 `scroll-hud` 内按 `Esc` 触发取消、`Enter` 触发完成。
   - **异常提示**：滚动过快无重叠、鼠标移动触发自动暂停、触底、或达到最大高度时，在 HUD 顶部显示简短状态提示条。

### S2.3 垂直滚动拼接引擎（`src-tauri/src/scroll_stitch.rs`）

以独立、无 UI 依赖、可单元测试的 Rust 模块实现 `ScrollStitcher`：

1. **数据结构**：
   - 输入帧为紧密排列的 BGRA 切片（与 `dxgi_capture` / `Frame` 一致），画布直接用 `Vec<u8>` 行连续存储，追加新内容仅需 `extend_from_slice`（O(新增像素)，不重分配整张图逐像素拷贝）。
   - 高度安全上限 `MAX_STITCH_HEIGHT = 20_000` 物理像素（防止内存爆炸；触顶返回 `StitchOutcome::MaxHeightReached`）。
2. **抗干扰匹配**：
   - **滚动条避让**：匹配计算时仅采样水平主内容区（宽度 `>= 80` 时排除右侧最多 24px / 8% 与左侧最多 8px / 3%），写入画布仍保留完整选区宽度。
   - **静止检测**：先对比相邻两原始帧 `prev_frame` 与 `curr_frame` 的主内容区平均绝对差（MAD）与变化像素比；变化极小（变化像素 `< 0.3%` 且 MAD `< 1.0`）直接返回 `StitchOutcome::Unchanged`。
   - **固定顶栏 / 固定底栏（Sticky Header / Footer）处理**：
     - 检测相邻两帧顶部与底部连续相同且**非纯色**（行内像素方差 > 阈值，避免误吃文章上下纯白留白）的静态带 `top_static` 与 `bottom_static`（上限各为帧高的 1/3）。
     - 拼接后续帧时，回退并覆盖画布末尾上一次保留的 `footer_height` 行，再追加新内容与新帧底部固定栏，确保固定顶栏只保留在长图最顶部、固定底栏只保留在长图最底部，不重复出现。
   - **高纹理锚点带 + 两阶段粗精搜索**：
     - 在 `prev_frame` 有效内容下半区挑选水平+垂直梯度能量最高的锚点带（高度 `band_h = min(64, content_h / 3)`，若整帧低纹理则退化到有效区底部）。
     - 在 `curr_frame` 中按有效滚动位移范围 `dy ∈ [4, content_h - min_overlap]`（`min_overlap = max(24, content_h / 8)`）先做粗搜（水平步长 4、垂直步长 2）取前 3 候选峰，再在 `±2px` 邻域内做 1px 精搜并用**整段重叠区多条采样带**做一致性验证。
     - 通过判据：整段重叠区多通道 MAD `<= 8.0` 且匹配像素率（单通道差 `<= 16`）`>= 0.90`。
     - **无法衔接保护**：未找到满足判据的重叠时返回 `StitchOutcome::NoOverlap`，**不修改画布与基准帧**，等待用户回滚一点或自动模式缩小步长重试。
3. **实时缩略图编码**：
   - 拼接出新内容时按节流间隔（如 `>= 180ms`）将当前画布等比下采样至宽 `<= 200px`（若极长则高封顶 `1600px` 显示尾部最新区段 + 保持清晰），走已有 `jpeg-encoder` 编码为小体积 JPEG base64 推送给 `scroll-hud`。

### S2.4 自动滚动与手动滚动控制

1. **默认模式（手动滚动）**：
   - `scroll_capture_start` 初始化 Frame 0 后进入 `Manual` 状态，后台每 `120ms` 轮询抓取 `rect`（Windows 优先复用锁屏 DXGI `Duplicator`，不可用时回退 GDI；非 Windows 走 `screenshots` 单屏抓取），有变化即送入 `ScrollStitcher` 并推送 `scroll-capture-progress` 事件。
   - 用户直接用鼠标滚轮、触摸板、拖动滚动条或键盘翻页滚动即可实时拼接。
2. **自动滚动模式（Windows 完整支持，非 Windows 明确降级）**：
   - HUD 点击「自动滚动」调用 `scroll_capture_set_auto(enabled: true)`：
     - **Windows**：新增 `windows` crate `Win32_UI_Input_KeyboardAndMouse` feature。开启自动滚动时，用 `SetCursorPos` 将光标移至 `rect` 中心 `(rx + rw/2, ry + rh/2)` 并记录 `anchor`；循环内：
       1. 检查当前光标与 `anchor` 欧氏距离：超过 `16px` 说明用户主动移开鼠标，立即切回 `Manual`（暂停自动滚动）并推送提示「检测到鼠标移动，已暂停自动滚动」；
       2. 通过 `SendInput` 发送 `INPUT_MOUSE` + `MOUSEEVENTF_WHEEL` 向下滚轮事件（单步初始约 `-3 * 120`，依 `rect.height` 在 `-2..-4` 格间自适应）；
       3. 等待 `280ms`（兼顾平滑滚动与重绘）；
       4. 抓帧并送入 `ScrollStitcher`：
          - `Stitched`：清零连续静止计数；
          - `Unchanged`：连续 `3` 次判定已触底，自动切回待命态并标记 `reached_bottom`；
          - `NoOverlap`：单步滚幅过大时自动将步长减半（最低 `-1 * 120`）并回滚 1 次/重试；仍无法衔接则暂停并提示「滚动跨度过大，请手动微调」。
     - **macOS / Linux**：`scroll_capture_state` 返回 `autoScrollSupported: false`，HUD 禁用「自动滚动」按钮并显示 tooltip「当前平台仅支持手动滚动」，手动滚动链路完全可用。

### S2.5 独立长图预览窗口（`scroll-preview`）

用户在 `scroll-hud` 点击「完成」→ 调用 `scroll_capture_finish`：

1. 停止后台采集循环，立即销毁 `scroll-frame` 与 `scroll-hud`，释放 `SCROLL_LOCK`。
2. 将最终 BGRA 画布编码为无损 PNG，落盘到受管临时目录（`longshot_YYYYMMDD_HHMMSSfff.png`），写入 `LAST_SCROLL_RESULT`（含 `path`、`width`、`height`、`png_bytes`）。
3. 打开独立预览窗口 `scroll-preview`（带常规窗口装饰/可拖拽缩放，居中落在所属显示器，尺寸按图像与显示器 82%×86% 适配并保底 `540 × 480` 逻辑像素）。
4. `src/screens/ScrollPreview.tsx` 界面与操作：
   - 顶部工具栏：分辨率信息（`W × H px`）、缩放切换（`适应宽度` / `100%`）、**保存到桌面**（`scroll_preview_save`）、**复制图片**（`scroll_preview_copy`）、**贴图**（`scroll_preview_pin`，长图若高度超显示器 82% 则按比例缩放贴图初始窗口尺寸而保留无损原图，创建贴图后关闭预览窗、主窗口保持隐藏）、**识别**（`scroll_preview_ocr`，触发 `snipaste-ocr` 唤起主窗口跑 OCR 并关闭预览窗）、**关闭**（`scroll_preview_close`，清理结果缓存并关闭预览窗）。
   - 主体区：可垂直/水平滚动的深浅柔和棋盘/灰底画布，完整渲染拼接后的 PNG；按 `Esc` 关闭预览窗。

### S2.6 路由、Tauri 命令与 ACL

- **前端路由**（`src/main.tsx`）：
  - `scroll-frame` → `ScrollFrame`（纯透明外框）
  - `scroll-hud` → `ScrollHud`（控制条 + 实时缩略预览）
  - `scroll-preview` → `ScrollPreview`（独立长图预览与收尾动作）
- **新增 Rust 命令与最小权限边界**：
  - `overlay-commands`：新增 `scroll_capture_start`；移除 `snipaste_capture_next`、`snipaste_stitch_screenshots`。
  - `main-commands`：移除 `start_long_screenshot`。
  - 新增 `scroll-commands` + `capabilities/scroll.json`（绑定 `["scroll-frame", "scroll-hud", "scroll-preview"]`）：
    - `scroll_capture_get_state`（HUD/外框挂载时拉取当前快照，避免事件早于监听的竞态）
    - `scroll_capture_set_auto`（切换自动/手动滚动）
    - `scroll_capture_finish`（结束采集、编码 PNG 并打开 `scroll-preview`）
    - `scroll_capture_cancel`（取消采集、销毁辅助窗并清缓存）
    - `scroll_hud_start_drag`（仅允许 `scroll-hud` 拖动自身）
    - `scroll_preview_get_result`（读取当前长图元数据与 base64）
    - `scroll_preview_save`（保存当前长图到桌面默认文件名，不接受调用方传路径）
    - `scroll_preview_copy`（复制当前长图到剪贴板）
    - `scroll_preview_pin`（将当前长图创建为贴图窗口并关闭预览窗）
    - `scroll_preview_ocr`（将当前长图路径送主窗口 OCR 管线并关闭预览窗）
    - `scroll_preview_close`（关闭预览窗并清理内存缓存）
  - 所有命令均校验调用窗口 label（例如仅 `scroll-hud` 可控采集/拖拽，仅 `scroll-preview` 可执行预览收尾动作），不赋予任何宽泛的 `core:window` 破坏性权限。

### S2.7 资源与生命周期安全

- `scroll-hud` 或 `scroll-preview` 若被用户通过系统方式直接关闭（`CloseRequested` / `Destroyed`），窗口事件钩子自动清理对应的会话锁、辅助窗（如 `scroll-frame`）和内存图像缓存，避免残留透明窗或锁死后续截图。
- 取消或结束时释放 `ScrollSession` 内的原始帧与画布内存；预览窗关闭时清空 `LAST_SCROLL_RESULT` 的 `png_bytes`。

## [S3] Scope

- **In scope**：
  - 截图覆盖层工具栏新增「长截图」按钮与新线性图标 `IconLongScreenshot`；
  - 清理旧的损坏长截图入口、命令与无用 store 字段；
  - 纯 Rust 垂直拼接引擎 `ScrollStitcher`（含滚条避让、固定头尾处理、高纹理模板粗精匹配、无重叠保护、高度上限、实时缩略图与完整单元测试）；
  - 透明穿透选区外框 `scroll-frame` + 可拖动玻璃控制条与实时缩略预览 `scroll-hud`；
  - 手动滚动捕获（跨平台）与自动滚动捕获（Windows `SendInput` 滚轮 + 移鼠即停 + 触底自动停，非 Windows 明确降级）；
  - 独立长图预览窗 `scroll-preview`（适应宽度/100%、保存、复制、贴图、OCR 识别、关闭）；
  - Tauri 2 ACL（`scroll-commands`、`capabilities/scroll.json` 及 `overlay/main` ACL 清理）与 changelog 片段。
- **Out of scope**：
  - 水平横向滚动长截图；
  - macOS/Linux 原生模拟滚轮（两平台仅保留手动滚动，待后续真机验证再补）；
  - 长图预览窗内二次画笔/马赛克标注（如需标注可直接点「贴图」在贴图窗口中标注）；
  - 独立全局「长截图」快捷键（统一经截图框选后点击工具栏按钮进入）。

## Tasks

- [ ] T1: 实现纯 Rust 垂直滚动拼接引擎 `src-tauri/src/scroll_stitch.rs` 与单元测试（覆盖正常滚动、静止、固定顶/底栏、侧边滚动条干扰、滚动过快无重叠、高度上限、缩略图下采样）(depends: none, covers: S2.3)
- [ ] T2: 实现 Rust 长截图会话管理、抓区帧、Windows 自动滚动（`SendInput` + 移鼠即停）、辅助窗编排、预览收尾命令及旧 `long` 模式清理（`src-tauri/Cargo.toml`、`src-tauri/src/scroll_capture.rs`、`src-tauri/src/snipaste.rs`、`src-tauri/src/lib.rs`、`src-tauri/permissions/*`、`src-tauri/capabilities/scroll.json`）(depends: T1, covers: S2.1, S2.2, S2.4, S2.5, S2.6, S2.7)
- [ ] T3: 新增 `IconLongScreenshot` 及控制条所需线性图标（`src/lib/icons.tsx`），接入截图覆盖层工具栏按钮与跨屏/尺寸校验，清理 `App.tsx`/`SnipasteOverlay.tsx`/`snipasteStore.ts` 旧长截图残留 (depends: T2, covers: S2.1)
- [ ] T4: 实现前端三个长截图窗口界面（`src/screens/ScrollFrame.tsx`、`src/screens/ScrollHud.tsx`、`src/screens/ScrollPreview.tsx`）并接入 `src/main.tsx` 路由与玻璃样式 (depends: T2, T3, covers: S2.2, S2.4, S2.5, S2.6)
- [ ] T5: 全量验证（`npm run build`、`cargo fmt --check`、`cargo clippy --all-targets --all-features`、`cargo test`、真机 Windows 端到端手动 + 自动滚动长截图实测）并补充 changelog 片段 (depends: T1, T2, T3, T4, covers: S2.1, S2.2, S2.3, S2.4, S2.5, S2.6, S2.7)

## [S4] Acceptance

- [ ] 截图框选后的工具栏动作区显示「长截图」按钮，使用新设计的线性滚动图标（非上传箭头），单屏有效选区可激活，跨屏选区或过小选区给出明确轻提示而不退出覆盖层。
- [ ] 激活长截图后覆盖层收起、选区外出现透明鼠标穿透外框（不挡目标窗口滚轮/点击且不被拍进截图）以及选区旁玻璃控制条 + 实时缩略预览，默认进入手动滚动态。
- [ ] 手动滚动页面时实时检测变化、去重拼接并更新帧数、总高度与缩略预览；页面静止不重复拼接；滚动过快无法衔接时提示用户且不破坏已有画布。
- [ ] Windows 上点击「自动滚动」自动把光标移至选区中心并持续模拟向下滚轮拼接；移开鼠标（>16px）或点「暂停」立即停止并切回手动；滚到底部连续无变化自动停止并提示已到底部。
- [ ] 拼接引擎单元测试覆盖常规滚动、静止帧、带固定顶栏/底栏、带右侧滚动条变化、无重叠跳帧、高度上限，全部通过。
- [ ] 点击「完成」后立即关闭外框与控制条并弹出独立长图预览窗口，可滚动查看完整拼接长图（支持适应宽度/100%），并可执行保存到桌面、复制图片、贴图、OCR 识别、关闭。
- [ ] 取消或直接关闭辅助窗/预览窗能彻底销毁外框并释放会话锁，后续可正常再次发起普通截图或长截图；旧的损坏 `long` 模式代码与废弃 ACL 命令已清理。
- [ ] `npm run build`、`cargo fmt --check`、`cargo clippy --all-targets --all-features`、`cargo test` 全绿，Windows 真机实测验证通过。
