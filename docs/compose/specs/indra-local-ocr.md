---
feature: indra-local-ocr
status: in-progress
updated: 2026-12-01
branch: feat/indra-local-ocr
commits:
worktree: .worktrees/indra-local-ocr
---

# Indra 本地识别引擎（应用内一键安装）

## Report

## [S1] Problem

本地识别目前只有 RapidOCR 一个选项。Datalab 开源的 Indra（`datalab-to/indra`）是纯
ONNX Runtime 的 CPU OCR 模型（识别器约 1.25M 参数，官方称比 Tesseract 快 15 倍），
支持中英等 80+ 语言、行级文本框与阅读顺序，很适合截图识别。用户希望像本地识别引擎
一样在应用内一键下载安装，装完离线可用、不碰系统 Python 环境。

## [S2] Design

### S2.1 组件与目录隔离

新增 `local_engine::Component::Indra`（id `indra`，界面名「Indra 识别引擎」），复用
现有私有 Python 运行时与安装/卸载/状态/进度装配线，但**使用独立的 site 目录**：

- RapidOCR：`<root>/site`（保持现状，老用户已装的文件不动）
- Indra：`<root>/site-indra`
- 模型文件：`<root>/site-indra/indra_models`

原因：Indra 与 RapidOCR 的依赖在顶层包名上重叠（`cv2` / `numpy` / `onnxruntime`；
RapidOCR 2.x 用 `opencv-python`，Indra 用 `opencv-python-headless`，同装还会出现两份
发行版）。共用一个 site 会让两个组件的版本互相覆盖、卸载时误删对方文件。独立 site 后
Indra 的卸载直接整目录删除（连 selftest 产生的 `__pycache__` 一起），RapidOCR 仍按
清单删除、不碰运行时装的 pip / setuptools。运行时（`python/`）仍共享，
`._pth` / `.pth` 同时列出两个 site 与脚本目录；Indra 脚本启动时把自己的 site
插到 `sys.path` 最前，保证优先用自己那份依赖。

### S2.2 安装

1. 运行时已装则跳过；首次安装仍下载 embeddable Python（约 12 MB）。
2. `pip install --target <root>/site-indra indra-ocr`（走现有清华 / 阿里 / 官方源）。
   依赖含 numpy、opencv-python-headless、onnxruntime、pypdfium2、huggingface_hub，
   Windows 下约 85 MB wheel。
3. 下载模型 20 个文件（`det/rec/order/orient/script/rotcls/hw/rec_*`、`lm*.npz`、
   `meta.json` 等，共 88,777,865 字节 ≈ 85 MB；不含 math 模型）。源按
   `hf-mirror.com`（tag `v1.2.0`，不可变）→ ModelScope（master）→ `huggingface.co`
   逐个尝试，每个文件按固定 sha256 校验；sha 不符删文件换下一个源。
4. 依赖与模型落盘后写入清单（模型文件在 site 内，天然计入清单与磁盘统计）；
   清单先于自检落盘，失败后重试可复用已下载的文件。
5. 自检通过后才写 `.ready` 就绪标记；下载或自检失败时 `has()` 仍为 false，
   界面保持「未安装」并给出安装按钮，用户可以直接重试而不是只能先移除。

运行时通过 `INDRA_OCR_MODEL_DIR` 指向本地模型目录，因此不需要 HuggingFace 联网
（`huggingface_hub` 只是 pip 的传递依赖，不会被调用）。

### S2.3 识别调用

新增脚本 `indra_recognize.py`：

- 从 `MOMENTOCR_SITE` 取出本组件 site 并插到 `sys.path[0]`；
- 用 Python 读图片字节 + `cv2.imdecode` 解码：OpenCV 在 Windows 上走窄字符文件
  API，中文用户名 / 截图文件名会打不开；Indra 内部同样用 `cv2.imread`，所以不能
  把路径直接交给 `conv.convert`；
- `indra_ocr.load(math=False)`（不做公式 LaTeX，省 47 MB 模型）；
- `conv.ocr(gray)` 识别单页，`page.lines` 的 `[x0,y0,x1,y1]` 转四角点后
  交给现有的 `ocr_text.merge_boxes`，与 RapidOCR 共用段落合并 / 表格保持独立 /
  列表分段的排版规则；
- 输出与现有脚本相同的 JSON：`{"success", "data", "error", "confidence", "language"}`。

`recognizer::run_script` 增加组件参数：按组件调用 `prepare`，并设置
`MOMENTOCR_SITE`；Indra 额外设置 `INDRA_OCR_MODEL_DIR`。

### S2.4 自检

`indra_selftest.py` 用 OpenCV 现画一张白底英文字图（"Hello Moment Self Check"），
走与正式识别相同的 `ocr_recognize` 路径，必须识别出 "Moment"。Pillow 不是 Indra
的依赖，因此不用 PIL；图片写成中文目录 + 中文文件名（Python 文件 API 落盘），
每次安装都顺带验证 Windows 中文路径。自检用英文而非「须臾」：实测 Indra 会把
生僻的「臾」误识成「史」，这是模型字符表/训练数据限制，不影响整条加载与识别通路
的验证；中文常用字（整句、表格、列表）另行真机验证正常。

另外修复了安装链路上的一个既有回归：引导工具链读取 PyPI simple 索引时用了
`digests.sha256`，而 PEP 691 现行字段是 `hashes.sha256`，导致所有 wheel 条目被
静默跳过、任何本地组件首次安装都失败。现在两者都认，并加了字段回归测试。

### S2.5 前端

- `plugins/index.ts` 新增 `indra-ocr`（ocr 类型），`runOcr` 分发到 `ocr_indra`。
- 设置页选中 Indra 时显示本地组件面板（复用 `LocalComponentPanel`），支持安装/
  移除/进度/占用；文案注明模型权重为修改版 OpenRAIL-M（个人、研究免费，商用需
  自行确认许可）。
- `ComponentsStatus` 增加 `indra`，安装/移除的 id 类型扩展为 `'ocr' | 'indra' | 'translate'`。

### S2.6 体积估算

- 下载：模型 85 MB + wheel 85 MB ≈ 170 MB（运行时已装时；首次再加约 12 MB）
- 磁盘：site-indra 约 307 MB + 模型 85 MB ≈ 400 MB
- 速度：冷启动 `import + load` 约 1.9 s，识别一张截图约 0.15 s（4 线程）

## [S3] Scope

- In scope:
  - `Component::Indra` 的安装、自检、状态、独立 site 整目录移除
  - 独立 site 与共享运行时的路径配置
  - Indra 模型双源下载 + sha256 校验
  - `ocr_indra` 命令、`indra_recognize.py`、`indra_selftest.py`
  - 设置页插件入口与安装面板
- Out of scope:
  - 数学公式模型（`math=True`，多 47 MB；截图场景不需要）
  - PDF 输入、手写增强、GPU provider、`indra-ocr-native` 可选内核
  - 修改 RapidOCR 的 site/安装行为
  - 模型权重的再分发

## Tasks

- [ ] T1: `local_engine`——`Component::Indra`、按组件 site、模型下载与清单/移除改造 (depends: none)
- [ ] T2: `recognizer` / 脚本——`run_script` 组件参数、`indra_recognize.py`、`indra_selftest.py` (depends: T1)
- [ ] T3: `lib.rs` / 状态——`ocr_indra` 命令、`Status.indra`、命令注册 (depends: T2)
- [ ] T4: 前端——插件条目、分发、安装面板、状态类型 (depends: T3)
- [ ] T5: 验证（cargo test / cargo check / npm build / 真实安装自检）+ changelog 片段 + spec 定稿 (depends: T4)

## [S4] Acceptance

- [ ] 未安装 Indra 时选它识别：返回「尚未安装，请下载安装」类提示，不 panic、不误报成功
- [ ] 安装：进度事件依次经过 python/packages/models/selftest；自检真实识别出 "Moment"；清单记录全部模型与依赖文件
- [ ] 模型文件 sha256 不符时删除并换源；所有源都失败时报错而不是静默通过
- [ ] 下载或自检失败时状态仍为「未安装」，可直接重试并复用已下载文件
- [ ] 中文用户名 / 中文截图路径下安装自检与识别都能正常工作
- [ ] 安装后识别中英混排截图返回文本，结果按现有段落/表格规则排版
- [ ] 移除 Indra 后 site-indra 与模型全部删除、磁盘释放；RapidOCR 仍可正常识别（反之亦然）
- [ ] 两个组件都移除后共享运行时一并清理
- [ ] `cargo test --lib`、`cargo check`、`npm run build` 全部通过；联网端到端安装测试通过
