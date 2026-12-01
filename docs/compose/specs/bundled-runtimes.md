---
feature: bundled-runtimes
status: delivered
updated: 2026-12-01
branch: feat/bundled-runtimes
commits: 988262b..17c8ee2
worktree: .worktrees/bundled-runtimes
---

# 单一安装包：内置 llama.cpp 与 Python 运行时

## Report

**What was built** — 发布流水线从 0.4.0 起只产出一个安装包：CI 矩阵收敛为 4 个平台，
每个 job 都下载 llama.cpp b11932 与 Python 运行时归档（Windows embeddable / macOS、
Linux python-build-standalone），按固定 sha256 校验后放进 `resources/llama-runtime/`
与 `resources/python-runtime/`，并生成只追加这两个 resources 的
`tauri.bundled.conf.json`。不再有 `-local-inference` 变体、产物重命名或双矩阵。
本地识别组件安装时，Rust 探测安装包内置的 `python-runtime.zip` / `.tar.gz`，直接解压
到私有运行时目录，不再下载约 12 MB；探测不到（本机开发 / 无 override 构建）仍走原
下载路径。`Status.runtime_bundled` 传到设置页，面板不再提示额外下载运行时，文案改为
“安装包已内置 Python 运行时，安装时直接解压”。

**Verification** — `cargo test --lib` 24 passed / 3 ignored；`cargo check --lib` PASS；
`npm run build` PASS。Release YAML 解析通过，矩阵为 `windows-x64 / linux-x64 /
macos-arm64 / macos-x64` 四项，全文无 `variant` / `local-inference` 构建分支。
联网端到端两种路径都通过：内置运行时（`MOMENTOCR_TEST_RESOURCE_HINT` 指向含
`resources/python-runtime/python-runtime.zip` 的目录）63.93 s，进度为“正在解压安装包
内置的 Python 运行时”→ “内置 Python 运行时已就绪”，测试断言全程没有“正在下载
Python 运行时”；无内置资源时 66.25 s，进度为下载 10.6 MB → 解压 → 自检。两次都
真实识别出 "Hello Moment Self Check"，卸载释放 388.7 MB。macOS arm64 与 Linux x64
的 standalone 归档 URL 实测可达（15.6 MB / 66.4 MB），macOS x64 的名称/大小与
`.sha256` 边车经 GitHub API 核对；校验函数的两条分支（`sha256sum` / `shasum -a 256`）
都在本机实测通过。PRE-EXISTING：
`changelogger check` 仍在基线提交 `02379e0` 上报缺片段（与本功能无关）。

**Known limitations** — 安装包体积增加（Windows +约 31 MB，Linux +约 86 MB，macOS
arm64 +约 36 MB）；只预置解释器，pip 引导与组件包/模型仍需要网络；本机普通
`tauri build` 不带 override，仍按需下载运行时。macOS x64 归档的名称/大小与
`.sha256` 边车已通过 GitHub API 核对（`d0d51f…c481`，15,880,018 字节），未直接下载。

**Journey log**
- 两个运行时的生命周期不同：llama.cpp 是解压后直接运行的资源，Python 必须落到可写
  目录再往里装包。因此前者解压进 resources，后者以归档形式随包、安装组件时解压。
- CI 对两个归档都做 sha256 fail-closed，并只追加 resources 生成单一 override；
  本机普通构建不带 override，探测不到就回退下载，开发流程不变。
- 复审发现 macOS runner 没有 GNU `sha256sum`；校验改为 `sha256sum` / `shasum -a 256`
  回退，并把“解压后解释器真的存在”作为内置路径成功的条件。
- 失败/缺失内置资源仍走原下载路径，并用 `MOMENTOCR_TEST_RESOURCE_HINT` 的端到端
  测试断言内置路径没有出现“正在下载 Python 运行时”。

## [S1] Problem

0.4.0 之前发布两种安装包：标准版按需下载 llama.cpp（约 24 MB），以及只多打包了
llama.cpp 的 `-local-inference` 变体；用户要二选一，CI 也要跑双份矩阵。同时本地
识别组件首次安装还要再下载约 12 MB 的 embeddable Python 运行时，国内网络下多一次
失败点。

用户要求从 0.4.0 起只发一个安装包，并把运行环境直接预置进去：
- llama.cpp 推理器始终内置，不再有 `-local-inference` 变体；
- Python 运行时也预置进安装包，本地组件安装时直接解压，不再下载。

## [S2] Design

### S2.1 单一安装包

- CI 矩阵恢复为 4 个平台（win x64 / linux x64 / mac arm64 / mac x64），删除
  `variant` 维度、只对变体生效的步骤、产物重命名与 `--config` 分支。
- 每个 job 都下载 llama.cpp b11932 平台包（沿用现有 sha256）解到
  `src-tauri/resources/llama-runtime/`，并下载 Python 运行时归档到
  `src-tauri/resources/python-runtime/`。
- 构建时生成一份 override 配置 `src-tauri/tauri.bundled.conf.json`（gitignore），
  只在基础 `tauri.conf.json` 上追加这两个 resources；不再生成
  `tauri.local-inference.conf.json`。
- 本机开发/普通 `tauri build` 不带 override，行为不变；Rust 侧探测不到内置资源时
  仍走原来的下载路径。

### S2.2 Python 运行时预置

- 归档按平台放固定名字：
  - Windows：`resources/python-runtime/python-runtime.zip`（python.org embeddable
    3.12.10，10.6 MB，sha256 `4acbed…a3c3`）
  - macOS / Linux：`resources/python-runtime/python-runtime.tar.gz`
    （python-build-standalone 20250409，sha256 与 `local_engine` 现有常量一致）
- CI 下载后按同一 sha256 校验再落盘（与 llama.cpp 的 fail-closed 规则一致）。
- Rust 新增 `bundled_runtime(resource_hint)` 探测：资源目录 → exe 向上 3 级 →
  `CARGO_MANIFEST_DIR`，每个基目录找 `resources/python-runtime/<归档>` 或
  `python-runtime/<归档>`；找到就跳过下载，直接解压到 `<root>/runtime`。
- `install_into` 增加 `resource_hint` 参数（测试传 `None`）；`install()` 把 Tauri
  资源目录传进去。
- 归档不从 scratch 删除（它是安装包资源），下载路径仍保持“解压后删归档”。
- pip / setuptools / wheel 引导与组件包仍走 PyPI；本次只预置解释器，不预置所有包和
  模型，安装组件仍需联网。

### S2.3 状态与界面

- `Status` 增加 `runtime_bundled`（探测结果）。前端 `ComponentsStatus` 同步。
- 本地组件面板：`runtime_bundled` 为 true 时下载估算不再加 12 MB，文案改为
  “安装包已内置 Python 运行时，安装时直接解压，无需额外下载”。
- 本地翻译面板已有 `translate_runtime_bundled`，正式安装包现在恒为 true，文案沿用
  “推理器已内置”。

### S2.4 发布说明

- `.github/release-notes-footer.md` 删除“两种安装包”段落，改为单一安装包默认内置
  llama.cpp 与 Python 运行时。
- tauri-action 的 release body 同步改文案；“Collect installers” 不再按变体重命名。

### S2.5 体积影响

- 安装包新增：llama.cpp 解压后约 44 MB（压缩后约 20 MB）+ Python 归档
  10.6 MB（Windows）/ 约 15–66 MB（macOS/Linux standalone，按平台）。
- 用户侧节省：本地翻译首次启用少下约 24 MB；本地识别首次安装少下约 12 MB。

## [S3] Scope

- In scope:
  - CI 单矩阵、两个内置资源、override 配置生成
  - Python 运行时探测、解压安装、下载回退
  - `Status.runtime_bundled` 与设置页文案/体积估算
  - 发布说明与 changelog
- Out of scope:
  - 预置 pip / 组件包 / 识别模型（体积不可控）
  - 自动更新安装包、增量更新
  - 版本号 bump（由 changelogger 在发版时处理）
  - Linux arm64 矩阵（现有发布也没有）

## Tasks

- [x] T1: Rust——`bundled_runtime` 探测、`install_into` resource hint、解压路径、`Status.runtime_bundled` (depends: none)
- [x] T2: 前端——`runtime_bundled` 类型/面板文案/下载估算 (depends: T1)
- [x] T3: CI——合并矩阵、下载并校验两个运行时、生成单一 override、删除变体重命名 (depends: none)
- [x] T4: 发布说明 + changelog 片段 + spec (depends: T1, T3)
- [x] T5: 验证——单测、内置运行时 E2E（不下 Python）、npm build、CI YAML 检查 (depends: T2, T3)

## [S4] Acceptance

- [x] Release 矩阵只有 4 个平台 job，无 `variant`/`local-inference` 分支与重命名
- [x] CI 对 llama.cpp 与 Python 运行时都按固定 sha256 校验后才打进安装包
- [x] 安装包资源含 `resources/llama-runtime/` 与 `resources/python-runtime/`；构建使用 `tauri.bundled.conf.json`
- [x] 带内置 Python 归档安装本地组件：不发起运行时下载，进度显示解压，自检通过
- [x] 不带内置资源（本机开发）时仍按原逻辑下载运行时，行为不变
- [x] 设置页在 `runtime_bundled` 时不再提示额外下载 12 MB；翻译面板显示推理器已内置
- [x] `cargo test --lib`、`cargo check`、`npm run build` 通过；联网端到端安装仍通过
- [x] 发布说明不再出现“两种安装包”，不再产出 `-local-inference` 文件名
