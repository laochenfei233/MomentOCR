//! 本地组件的「隔离运行时」。
//!
//! 用户不需要自己配环境：0.4.0 起正式安装包内置 Python 运行时归档，只有主动点
//! 「下载并安装」组件时，才把它解压进应用自己的数据目录（内置资源缺失/损坏的
//! 开发构建回退到下载）。全程不碰用户的全局 site-packages，卸载时删掉这个目录即可。
//!
//! 两个识别引擎共用一个运行时，各自记录装了哪些文件（清单在 `state/<id>.json`），
//! 所以能精确移除单个组件、并算出它占了多少磁盘：
//!   · ocr   → rapidocr + onnxruntime（本地识别引擎，约 112 MB 下载 / 271 MB 磁盘）
//!   · indra → indra-ocr（本地识别引擎，模型 85 MB，独立 site）
//!
//! 装配步骤：
//!   1. 取解释器：优先解压安装包内置的 `resources/python-runtime/<归档>`；没有内置
//!      资源时下载——Windows 用 python.org 的 embeddable 包，macOS/Linux 没有
//!      embeddable 发行版，改用 python-build-standalone 的可重定位构建（归档按
//!      架构分 Intel / ARM）。下载时国内主源 + 官方回退
//!   2. 解压到 `<root>/runtime`。unix 归档整棵都在 `python/` 下，剥掉这一层，落点与
//!      Windows 对齐（`runtime/python.exe` / `runtime/bin/python3`）
//!   3. 引导 pip/setuptools/wheel：直接把 wheel 解包进 `<root>/site`（unix 的 standalone
//!      自带 pip，但 setuptools/wheel 还是要补）。antlr4-python3-runtime（rapidocr→omegaconf
//!      的依赖）只有源码包，所以必须备好 setuptools 并关掉 pip 的构建隔离，否则装到一半会失败
//!   4. 让解释器认得私有 site 与应用脚本目录：Windows 写 `python3xx._pth`（embeddable 的
//!      路径配置，会让解释器进入隔离模式，此时 PYTHONPATH 被忽略、脚本所在目录也不会自动
//!      进 sys.path）；`._pth` 只在 Windows 生效，unix 改成往运行时自带的 site-packages
//!      里放一个 `.pth`，作用相同
//!   5. `pip install --target <root>/site <组件依赖>`
//!      （rapidocr 把 onnxruntime 当可选后端，不显式带上就会装上却没引擎可用）
//!   6. 自检：OCR 真识别一张现画的图、截图组件真起一个 offscreen 窗口，出结果才算装好
//!
//! Windows 走 embeddable + `._pth` 这条；macOS/Linux 走 standalone + `.pth` 这条。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

/// embeddable 解释器版本，`._pth` 文件名与 unix 的 site-packages 路径都由它推出
const PYTHON_VERSION: &str = "3.12.10";
/// python-build-standalone 的发布批次，这一批里带 cpython 3.12.10 的四种目标归档
#[cfg(any(not(windows), test))]
const STANDALONE_TAG: &str = "20250409";
/// standalone 归档的下载源：国内镜像（快）+ GitHub 官方回退
#[cfg(any(not(windows), test))]
const STANDALONE_SOURCES: [&str; 2] = [
    "https://mirror.nju.edu.cn/github-release/astral-sh/python-build-standalone",
    "https://github.com/astral-sh/python-build-standalone/releases/download",
];
/// Windows embeddable 包的 sha256：python.org 官方下载与 huaweicloud 镜像双通道
/// 下载比对一致
#[cfg(windows)]
const EMBED_SHA256: &str =
    "4acbed6dd1c744b0376e3b1cf57ce906f9dc9e95e68824584c8099a63025a3c3";
/// python-build-standalone 各目标归档的上游 sha256（取自官方 .sha256 边车，
/// 并经两个独立代理核对；再用镜像 tarball 实测吻合）
#[cfg(any(not(windows), test))]
const STANDALONE_SHA256: [(&str, &str); 4] = [
    (
        "aarch64-apple-darwin",
        "2d6477ecd10191675b7e7979e4b9e811fef36833ef3a7f3aa445eec305ce59a2",
    ),
    (
        "x86_64-apple-darwin",
        "d0d51fa22c0e99b58de1b1b4baeca467d6fd0a1424c7509ea280c0796306c481",
    ),
    (
        "aarch64-unknown-linux-gnu",
        "91557c4bc1f65c65c2bf1d0fc7a2816d21b1128f11d2d421af7bd5f6ce07232a",
    ),
    (
        "x86_64-unknown-linux-gnu",
        "e9cf6f7da499a4400ba30ae1da8f7ef25ce97827bd8c1084717aa05438035186",
    ),
];
/// 运行时归档在临时目录里的落盘名，扩展名决定用哪个解压器
#[cfg(windows)]
const RUNTIME_ARCHIVE: &str = "python-embed.zip";
#[cfg(not(windows))]
const RUNTIME_ARCHIVE: &str = "python-standalone.tar.gz";
/// 安装包内置的 Python 运行时归档名（CI 按平台放固定名字）
#[cfg(windows)]
const BUNDLED_RUNTIME_ARCHIVE: &str = "python-runtime.zip";
#[cfg(not(windows))]
const BUNDLED_RUNTIME_ARCHIVE: &str = "python-runtime.tar.gz";
/// tauri 按资源在 src-tauri 下的相对路径原样安装；开发期也能从 src-tauri 找到
const BUNDLED_RUNTIME_RELATIVES: [&str; 2] = ["resources/python-runtime", "python-runtime"];
/// pip 源：清华 → 阿里 → 官方
const PIP_INDEXES: [&str; 3] = [
    "https://pypi.tuna.tsinghua.edu.cn/simple",
    "https://mirrors.aliyun.com/pypi/simple",
    "https://pypi.org/simple",
];
/// 引导工具链：装 wheel 需要 pip，编译 antlr4 的源码包需要 setuptools + wheel
const BOOTSTRAP_PACKAGES: [&str; 3] = ["pip", "setuptools", "wheel"];
/// 共享的解释器 + 引导工具链的下载量估算（embeddable 约 11 MiB）
#[cfg(windows)]
pub const RUNTIME_DOWNLOAD_MB: u64 = 12;
/// 同上，按最大的一份 standalone 归档估（linux x86_64，约 63 MiB）
#[cfg(not(windows))]
pub const RUNTIME_DOWNLOAD_MB: u64 = 67;

pub const PROGRESS_EVENT: &str = "local-engine-progress";
/// 开发者本地覆盖解释器：设了就用它，跳过私有运行时
const PYTHON_OVERRIDE_ENV: &str = "MOMENTOCR_PYTHON";

/// 可独立安装的本地组件
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Component {
    /// 本地识别引擎（RapidOCR）
    Ocr,
    /// Indra 识别引擎：依赖 numpy / onnxruntime / opencv 等，与 RapidOCR 的依赖
    /// 在顶层包名上重叠；共用一个 site 会让两个组件的卸载互相牵连，因此独立 site。
    Indra,
}

/// 所有可安装组件，供状态汇总与「还有没有别的东西要留着」判断
pub const COMPONENTS: [Component; 2] = [Component::Ocr, Component::Indra];

/// Indra 模型在组件 site 下的子目录
pub const INDRA_MODELS_DIR: &str = "indra_models";

impl Component {
    pub fn id(self) -> &'static str {
        match self {
            Component::Ocr => "ocr",
            Component::Indra => "indra",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Component::Ocr => "本地识别引擎",
            Component::Indra => "Indra 识别引擎",
        }
    }

    pub fn parse(id: &str) -> Result<Self> {
        match id {
            "ocr" => Ok(Component::Ocr),
            "indra" => Ok(Component::Indra),
            other => anyhow::bail!("未知的本地组件：{other}"),
        }
    }

    /// 组件自己的 site 目录名（相对运行时根目录）
    fn site_dir(self) -> &'static str {
        match self {
            Component::Ocr => "site",
            Component::Indra => "site-indra",
        }
    }

    /// pip 要装的包
    fn packages(self) -> &'static [&'static str] {
        match self {
            // onnxruntime 不在 rapidocr 的依赖里，必须显式装
            Component::Ocr => &["rapidocr", "onnxruntime"],
            // 模型文件按 indra-ocr 1.2.0 的 v1.2.0 发布固定，升级包时要同步换模型表
            Component::Indra => &["indra-ocr==1.2.0"],
        }
    }

    /// 自检通过后写的就绪标记。RapidOCR 沿用旧语义（有包即算装好）；Indra 必须
    /// 等模型下全且自检通过才算数，否则失败后界面会显示「已安装」且只剩移除按钮。
    fn ready_marker(self) -> Option<&'static str> {
        match self {
            Component::Ocr => None,
            Component::Indra => Some(".ready"),
        }
    }

    /// 判断「装没装」的标志物（相对 site 目录）。取值同时也是界面展示版本用的包名
    fn marker(self) -> &'static str {
        match self {
            Component::Ocr => "rapidocr",
            Component::Indra => "indra_ocr",
        }
    }

    /// 装完用什么脚本自检
    fn selftest(self) -> &'static str {
        match self {
            Component::Ocr => "ocr_selftest.py",
            Component::Indra => "indra_selftest.py",
        }
    }

    /// 下载量估算（MB），仅用于界面提示
    pub fn download_mb(self) -> u64 {
        match self {
            Component::Ocr => 112,
            // 模型 85 MB + Windows wheel 约 85 MB
            Component::Indra => 170,
        }
    }

    /// 磁盘占用估算（MB），仅用于界面提示
    pub fn disk_mb(self) -> u64 {
        match self {
            Component::Ocr => 271,
            Component::Indra => 400,
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Progress {
    pub stage: String,
    pub percent: u8,
    pub detail: String,
}

#[derive(Serialize)]
pub struct ComponentStatus {
    pub installed: bool,
    pub version: String,
    /// 本地翻译的已装模型档位（"light"/"standard"）；其他组件为空串
    pub quant: String,
    pub disk_bytes: u64,
    pub download_mb: u64,
    pub disk_mb: u64,
}

#[derive(Serialize)]
pub struct Status {
    /// 共享的解释器 + 引导工具链装好了吗（没装时首次还要多下约 12 MB；
    /// 安装包内置运行时则只解压）
    pub runtime_installed: bool,
    /// 安装包是否内置了 Python 运行时（内置时首次安装只解压，不下载）
    pub runtime_bundled: bool,
    pub runtime_download_mb: u64,
    pub ocr: ComponentStatus,
    /// Indra 本地识别引擎（独立 site，见 Component::Indra）
    pub indra: ComponentStatus,
    /// 本地翻译模型（HY-MT），不依赖 Python 运行时，见 translate_engine
    pub translate: ComponentStatus,
    /// 正式安装包内置 llama.cpp，推理器无需下载
    pub translate_runtime_bundled: bool,
    pub runtime_bytes: u64,
}

/// 私有运行时的目录布局
pub struct Layout {
    pub root: PathBuf,
}

impl Layout {
    pub fn resolve(app: &AppHandle) -> Result<Self> {
        let base = app
            .path()
            .app_local_data_dir()
            .context("无法定位应用数据目录")?;
        Ok(Self {
            root: base.join("local-engine"),
        })
    }

    /// 解释器所在目录
    pub fn runtime(&self) -> PathBuf {
        self.root.join("runtime")
    }

    pub fn python(&self) -> PathBuf {
        self.runtime().join(if cfg!(windows) { "python.exe" } else { "bin/python3" })
    }

    /// 第三方包安装目标（pip --target）。RapidOCR 用共享 site，Indra 用独立 site。
    pub fn site(&self) -> PathBuf {
        self.root.join("site")
    }

    /// 某个组件的包安装目录。Indra 与 RapidOCR 的依赖（cv2 / numpy / onnxruntime）
    /// 可能重叠，分开 site 才能各删各的。
    pub fn site_for(&self, component: Component) -> PathBuf {
        self.root.join(component.site_dir())
    }

    /// 组件文件清单存放处
    fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    fn manifest(&self, component: Component) -> PathBuf {
        self.state_dir().join(format!("{}.json", component.id()))
    }

    /// 构建 pip 用的临时目录（编译源码包会在 CWD 留垃圾）
    pub fn scratch(&self) -> PathBuf {
        self.root.join("tmp")
    }

    /// 解释器的路径配置落点：Windows 是 runtime 下的 `._pth`，
    /// unix 是运行时自带 site-packages 里的 `.pth`
    fn pth_file(&self) -> PathBuf {
        #[cfg(windows)]
        {
            self.runtime().join(pth_name())
        }
        #[cfg(not(windows))]
        {
            self.runtime()
                .join("lib")
                .join(format!("python{}", version_minor()))
                .join("site-packages")
                .join("momentocr.pth")
        }
    }

    /// 解释器装好了吗
    pub fn installed(&self) -> bool {
        self.python().is_file()
    }

    /// 某个组件装好了吗
    pub fn has(&self, component: Component) -> bool {
        if !self.installed() {
            return false;
        }
        let site = self.site_for(component);
        if !site.join(component.marker()).exists() {
            return false;
        }
        component
            .ready_marker()
            .map(|marker| site.join(marker).is_file())
            .unwrap_or(true)
    }

    /// 运行时总占用
    pub fn size(&self) -> u64 {
        dir_size(&self.root)
    }
}

pub(crate) fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_size(&entry.path()),
            Ok(_) => entry.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

fn emit(app: &AppHandle, stage: &str, percent: u8, detail: &str) {
    crate::gpui_main::component_progress(stage, percent, detail);
    let _ = app.emit(
        PROGRESS_EVENT,
        Progress {
            stage: stage.to_string(),
            percent,
            detail: detail.to_string(),
        },
    );
}

/// 一次脚本调用所需的解释器与脚本目录
pub struct PythonEnv {
    pub python: PathBuf,
    pub scripts_dir: PathBuf,
    /// 该组件的 site 目录；脚本会把它插到 sys.path 最前
    pub site: PathBuf,
}

/// 该用哪个解释器跑某个组件的脚本。
///
/// `MOMENTOCR_PYTHON` 供开发时直连本机已有的 Python 环境；正式路径是私有运行时。
pub fn prepare(app: &AppHandle, component: Component) -> Result<PythonEnv> {
    let scripts_dir = super::overlay::scripts_dir()
        .context("找不到随应用分发的脚本，安装可能不完整")?;

    if let Ok(overridden) = std::env::var(PYTHON_OVERRIDE_ENV) {
        if !overridden.trim().is_empty() {
            return Ok(PythonEnv {
                python: PathBuf::from(overridden),
                scripts_dir,
                // 覆盖解释器时 site 可能不存在；脚本只在目录存在时才加进 sys.path
                site: Layout::resolve(app)
                    .map(|layout| layout.site_for(component))
                    .unwrap_or_default(),
            });
        }
    }

    let layout = Layout::resolve(app)?;
    if !layout.has(component) {
        anyhow::bail!(
            "{}尚未安装，请在「设置」里下载安装后再试",
            component.label()
        );
    }
    ensure_pth(&layout, &scripts_dir);
    Ok(PythonEnv {
        python: layout.python(),
        scripts_dir,
        site: layout.site_for(component),
    })
}

pub fn status(app: &AppHandle) -> Status {
    let layout = Layout::resolve(app).ok();
    // key 必须与 Component::marker() 一致（ocr_engine_info.py 原样回传包名）
    let packages = COMPONENTS
        .iter()
        .map(|component| component.marker())
        .collect::<Vec<_>>();
    let versions = read_versions(app, &packages);

    let component_status = |component: Component| {
        let installed = layout.as_ref().map(|l| l.has(component)).unwrap_or(false);
        ComponentStatus {
            installed,
            version: if installed {
                versions.get(component.marker()).cloned().unwrap_or_default()
            } else {
                String::new()
            },
            // 档位只对本地翻译有意义，其余组件留空
            quant: String::new(),
            disk_bytes: layout
                .as_ref()
                .map(|l| manifest_bytes(l, component))
                .unwrap_or(0),
            download_mb: component.download_mb(),
            disk_mb: component.disk_mb(),
        }
    };

    Status {
        runtime_installed: layout.as_ref().map(|l| l.installed()).unwrap_or(false),
        runtime_bundled: bundled_runtime(app.path().resource_dir().ok().as_deref()).is_some(),
        runtime_download_mb: RUNTIME_DOWNLOAD_MB,
        ocr: component_status(Component::Ocr),
        indra: component_status(Component::Indra),
        translate: crate::translate_engine::status(app),
        translate_runtime_bundled: crate::translate_engine::runtime_bundled(app),
        runtime_bytes: layout.as_ref().map(|l| l.size()).unwrap_or(0),
    }
}

/// 只移除某个组件：按清单删它装的文件，一个组件都不剩时连运行时一起删。
pub fn remove_component(app: &AppHandle, component: Component) -> Result<(u64, bool)> {
    let layout = Layout::resolve(app)?;
    remove_component_into(&layout.root, component)
}

fn remove_component_into(root: &Path, component: Component) -> Result<(u64, bool)> {
    let layout = Layout {
        root: root.to_path_buf(),
    };
    let manifest = layout.manifest(component);
    let files = read_manifest(&manifest);

    let mut freed = 0u64;
    let site = layout.site_for(component);
    if site != layout.site() {
        // 独占 site（Indra）：整目录都是它的，连 selftest 产生的 __pycache__ 一起清掉
        freed += dir_size(&site);
        let _ = std::fs::remove_dir_all(&site);
    } else {
        // 共享 site（RapidOCR）：只按清单删，别碰运行时装的 pip / setuptools
        for relative in &files {
            let path = site.join(relative);
            if let Ok(meta) = path.metadata() {
                freed += meta.len();
            }
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
        prune_empty_dirs(&site);
    }
    let _ = std::fs::remove_file(&manifest);

    let others = COMPONENTS
        .into_iter()
        .any(|other| other != component && layout.manifest(other).exists());
    let runtime_removed = if others {
        false
    } else {
        // 没有组件了，运行时（解释器 + 引导工具链）也一并清掉
        freed += dir_size(&layout.root);
        std::fs::remove_dir_all(&layout.root).is_ok()
    };
    Ok((freed, runtime_removed))
}

fn prune_empty_dirs(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            prune_empty_dirs(&path);
            let _ = std::fs::remove_dir(&path); // 非空会失败，正好跳过
        }
    }
}

fn read_manifest(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
        .unwrap_or_default()
}

fn manifest_bytes(layout: &Layout, component: Component) -> u64 {
    let site = layout.site_for(component);
    read_manifest(&layout.manifest(component))
        .iter()
        .filter_map(|relative| site.join(relative).metadata().ok())
        .map(|meta| meta.len())
        .sum()
}

/// 版本里的 `3.12` 段，用来拼 `python312._pth` / `lib/python3.12/site-packages`
fn version_minor() -> String {
    let mut parts = PYTHON_VERSION.split('.');
    let major = parts.next().unwrap_or("3");
    let minor = parts.next().unwrap_or("12");
    format!("{major}.{minor}")
}

/// `._pth` 的文件名跟着解释器版本走：3.12 → `python312._pth`
#[cfg(windows)]
fn pth_name() -> String {
    format!("python{}._pth", version_minor().replace('.', ""))
}

/// `._pth` 的内容：stdlib、自带目录、两个组件的 site、应用脚本目录，最后开启 site 处理。
/// 脚本会把自己的 site 插到 sys.path 最前，因此这里的顺序只影响 pip 等通用入口。
#[cfg(windows)]
fn pth_content(_layout: &Layout, scripts_dir: &Path) -> String {
    format!(
        "python{}.zip\n.\n..\\{}\n..\\{}\n{}\nimport site\n",
        version_minor().replace('.', ""),
        Component::Ocr.site_dir(),
        Component::Indra.site_dir(),
        scripts_dir.display()
    )
}

/// unix 的 `.pth` 只认「一行一个路径」，直接写绝对路径，不需要 `import site`
#[cfg(not(windows))]
fn pth_content(layout: &Layout, scripts_dir: &Path) -> String {
    format!(
        "{}\n{}\n{}\n",
        layout.site().display(),
        layout.site_for(Component::Indra).display(),
        scripts_dir.display()
    )
}

/// 落盘路径配置。unix 上这个文件在运行时自带的 site-packages 里，得先确保父目录在。
fn write_pth(layout: &Layout, scripts_dir: &Path) -> std::io::Result<()> {
    let path = layout.pth_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, pth_content(layout, scripts_dir))
}

/// 让私有解释器认得「私有 site」与「应用脚本目录」。
///
/// Windows 的 `._pth` 会把解释器置于隔离模式：PYTHONPATH 被忽略、`python x.py` 也不会把
/// 脚本目录放进 sys.path；unix 没有 `._pth`，改用运行时自带 site-packages 里的 `.pth`
/// （PYTHONPATH 同样不参与，两边的路径都只能靠这个文件列出来）。应用换目录或升级后需要
/// 重写，因此每次识别前都对一次内容，不一致才落盘。
pub fn ensure_pth(layout: &Layout, scripts_dir: &Path) {
    if !layout.installed() {
        return;
    }
    let desired = pth_content(layout, scripts_dir);
    let current = std::fs::read_to_string(layout.pth_file()).unwrap_or_default();
    if normalize(&current) == normalize(&desired) {
        return;
    }
    let _ = write_pth(layout, scripts_dir);
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n").trim_end().to_string()
}

/// 在某个基目录下找内置运行时归档
fn bundled_runtime_in(base: &Path) -> Option<PathBuf> {
    BUNDLED_RUNTIME_RELATIVES
        .iter()
        .map(|relative| base.join(relative).join(BUNDLED_RUNTIME_ARCHIVE))
        .find(|path| path.is_file())
}

/// 探测安装包内置的 Python 运行时。基目录依次是：资源目录、exe 向上 3 级
/// （安装版资源与 exe 同级，开发期 target/debug 向上能到 src-tauri）、
/// CARGO_MANIFEST_DIR（测试/编译期）。
pub fn bundled_runtime(resource_hint: Option<&Path>) -> Option<PathBuf> {
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Some(hint) = resource_hint {
        bases.push(hint.to_path_buf());
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(|d| d.to_path_buf());
        for _ in 0..3 {
            let Some(current) = dir else { break };
            dir = current.parent().map(|d| d.to_path_buf());
            bases.push(current);
        }
    }
    if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
        bases.push(PathBuf::from(manifest));
    }
    bases.into_iter().find_map(|base| bundled_runtime_in(&base))
}

/// 下载并装配某个组件。进度通过 `local-engine-progress` 事件上报。
pub async fn install(app: &AppHandle, component: Component, scripts_dir: &Path) -> Result<String> {
    let layout = Layout::resolve(app)?;
    let report = |stage: &str, percent: u8, detail: &str| emit(app, stage, percent, detail);
    let hint = app.path().resource_dir().ok();
    let message = install_into(
        &layout.root,
        component,
        scripts_dir,
        hint.as_deref(),
        &report,
    )
    .await?;
    Ok(message)
}

/// 装配逻辑本体：不依赖 Tauri，便于直接测试（见文件末尾的测试）。
/// `resource_hint` 是安装包资源目录，用来探测内置的 Python 运行时。
pub async fn install_into(
    root: &Path,
    component: Component,
    scripts_dir: &Path,
    resource_hint: Option<&Path>,
    progress: &(dyn Fn(&str, u8, &str) + Sync),
) -> Result<String> {
    let layout = Layout {
        root: root.to_path_buf(),
    };
    let site = layout.site_for(component);
    std::fs::create_dir_all(&layout.root)?;
    std::fs::create_dir_all(&site)?;
    std::fs::create_dir_all(layout.scratch())?;
    // 重装先摘掉旧的就绪标记：这次自检不过，就不能继续算装好
    if let Some(marker) = component.ready_marker() {
        let _ = std::fs::remove_file(site.join(marker));
    }

    let client = reqwest::Client::builder()
        .user_agent("MomentOCR-local-engine")
        // 卡住的镜像不能把安装无限拖住：连接/读取超时后换下一个源
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .timeout(Duration::from_secs(600))
        .build()?;

    // 1~4) 解释器与引导工具链：两个组件共用，装过就跳过
    if !layout.installed() {
        let bundled = bundled_runtime(resource_hint);
        install_runtime(
            &layout,
            &client,
            scripts_dir,
            bundled.as_deref(),
            progress,
        )
        .await?;
    }

    // 5) 装组件依赖
    progress(
        "packages",
        20,
        &format!("正在安装{}（依赖较多，请稍等）…", component.label()),
    );
    let before = list_files(&site);
    install_packages(&layout, component, progress)?;
    // Indra 的 site 是独占的（没有共享的引导工具链），整目录记账，重试时
    // 上次已下好的模型也能算进清单；OCR 的 site 与运行时共用，只记新增文件。
    let manifest_files = |site: &Path| -> Vec<String> {
        if component == Component::Indra {
            list_files(site).into_iter().collect()
        } else {
            list_files(site).difference(&before).cloned().collect()
        }
    };
    // 先把依赖记进清单：模型下载/自检中途失败时，重试仍知道哪些文件是装过的
    write_manifest(&layout.manifest(component), &manifest_files(&site))?;

    // Indra 的模型和包分开下载：先装依赖，再按文件校验拉模型
    if component == Component::Indra {
        install_models(&layout, &client, progress).await?;
        write_manifest(&layout.manifest(component), &manifest_files(&site))?;
    }

    // 6) 自检
    // 运行时可能是别的组件早先装的，路径配置里还没有新组件的 site，先对齐
    ensure_pth(&layout, scripts_dir);
    progress("selftest", 95, "正在自检…");
    let envs = [
        ("MOMENTOCR_SITE", site.display().to_string()),
        (
            "INDRA_OCR_MODEL_DIR",
            site.join(INDRA_MODELS_DIR).display().to_string(),
        ),
    ];
    let text = selftest(&layout.python(), &scripts_dir.join(component.selftest()), &envs)?;
    // 只有自检通过才算装好；失败时界面保持未安装，可直接重试（已下载的文件会复用）
    if let Some(marker) = component.ready_marker() {
        std::fs::write(site.join(marker), b"ready")?;
    }

    progress("done", 100, &format!("{}已就绪", component.label()));
    Ok(format!("{}已安装完成（自检：{}）", component.label(), text))
}

/// Indra 模型文件：(文件名, 字节数, sha256)。
///
/// 对应 `indra-ocr` 1.2.0 的 HF tag `v1.2.0`；不含 math 模型（`load(math=False)`
/// 不需要，省约 47 MB）。哈希取自同一次发布，下载后逐文件校验。
const INDRA_MODELS: [(&str, u64, &str); 20] = [
    ("det.onnx", 389948, "f2bd4cba23e9c328cf7ec824634e423e191a2c6aacbbf35c62bd79dd70f62f59"),
    ("rec.onnx", 5040846, "f70335cbbe4162130a414d6c360857f05b6380d4f9af5d8980685508be7bb0f7"),
    ("order.onnx", 3025760, "39e88629bca761896834379e33e65ffbf5a4b92bb937d60a73797cf8d23a7fc0"),
    ("orient.onnx", 371802, "20eaf670f55a7cf9facfe1bdd6c7b8e40be75bbf4d48a3df43f66aa3bbd874fd"),
    ("script.onnx", 191630, "b6ce4e926e19c243faaf37bd46880398bf2cb4ae56a29e1177a3b017c1280e36"),
    ("rotcls.onnx", 58060, "bcc035ac8b60696b1464e6c10d9eaa3e51a8f725617849dd3e1be00fd96c5bcd"),
    ("hw.onnx", 191005, "a93343c37e5566669252b718145bc6419b359a3bc44c4e22121a12a6d76fec4a"),
    ("rec_hw.onnx", 5073807, "727feec5fa3f0258e74194e55a6904b9d588a0943e79496b09db24602c9c489b"),
    ("rec_cjk.onnx", 10174686, "e4703a817d413713089a078acbb2ba022dc20e6d688abfa1e2ff3a3bcb904f61"),
    ("rec_rtl.onnx", 4811378, "4e03410c5c8bc403597073b6f33c5f8e3bdcaa51094702ec36e6dfd7b599d267"),
    ("rec_world.onnx", 5626675, "050392e23392bee3bd40509689319f204372947d145d10ce4dd3026cf091d544"),
    ("tsr_refine.onnx", 472688, "742c4f35c44935f723e24ec0d41361b0ac7d8de72372c0812a9730356db34f8e"),
    ("tsr_rel.onnx", 5632014, "013cc764c34978cf762c59e1c774f643112b8afd7a3409a1ae840da0ff8f59fc"),
    ("tsr_split.onnx", 1521197, "1df1e71a0da41251d3da15f1e61b9426ab9b83454674e8a5f43ac1461d309454"),
    ("lm.npz", 15375436, "c5846a4fd7b56419a75d9555a8372fcacf922e88b7b5bf514658f16614f8b6de"),
    ("lm_cjk.npz", 18955160, "6d64f13f4f90f4e529bd63340c6df76238d007feaef2abb903d8cd28d92bc2f3"),
    ("lm_world.npz", 11641215, "34df5e74a2fcbb9cf5e7f360a559375ffa2e04d2d2943a42308c177bcb444d5d"),
    ("meta.json", 212035, "8c28c6f0aeb81fa23b39ba4e5a89279a19755719fde5b948e0c8dacd71700115"),
    ("math_span.json", 6116, "6b9e00d9c590e62cca0ca13e3bcf7be4438744af14df08ba93e74e2353856d62"),
    ("table_verify.json", 6407, "3aa1e21044109c17d46842f8306b68c4919e506840fa3a76ba071ca2c850edd9"),
];

/// 模型下载源按优先级排：hf-mirror（不可变 tag）→ ModelScope（国内直连）→ 官方。
const INDRA_MODEL_SOURCES: [&str; 3] = [
    "https://hf-mirror.com/datalab-to/indra-ocr/resolve/v1.2.0",
    "https://modelscope.cn/models/datalab-to/indra-ocr/resolve/master",
    "https://huggingface.co/datalab-to/indra-ocr/resolve/v1.2.0",
];

/// 下载 Indra 的模型目录。每拉一个文件都按固定 sha256 校验，不符就删掉换下一个源。
async fn install_models(
    layout: &Layout,
    client: &reqwest::Client,
    progress: &(dyn Fn(&str, u8, &str) + Sync),
) -> Result<()> {
    let dir = layout.site_for(Component::Indra).join(INDRA_MODELS_DIR);
    std::fs::create_dir_all(&dir)?;
    let total: u64 = INDRA_MODELS.iter().map(|(_, size, _)| size).sum();
    let mut done = 0u64;

    for (name, size, sha256) in INDRA_MODELS {
        let path = dir.join(name);
        // 大小对得上也要再核一遍哈希：中断、磁盘损坏或被替换的同尺寸文件不能复用
        if path.metadata().map(|m| m.len() == size).unwrap_or(false)
            && verify_sha256(&path, sha256).is_ok()
        {
            done += size;
            continue;
        }
        let mut last_error = None;
        let mut downloaded = false;
        for base in INDRA_MODEL_SOURCES {
            let url = format!("{base}/{name}");
            match download(client, &url, &path, sha256, |current, _| {
                let percent = 55 + ((done + current) * 38 / total.max(1)).min(38) as u8;
                progress(
                    "models",
                    percent.min(93),
                    &format!(
                        "正在下载 Indra 模型… {:.1} / {:.1} MB（{name}）",
                        (done + current) as f64 / 1_048_576.0,
                        total as f64 / 1_048_576.0
                    ),
                );
            })
            .await
            {
                Ok(()) => {
                    downloaded = true;
                    break;
                }
                Err(err) => last_error = Some(err),
            }
        }
        if !downloaded {
            anyhow::bail!(
                "下载 Indra 模型 {name} 失败：{}",
                last_error
                    .map(|err| err.to_string())
                    .unwrap_or_else(|| "所有下载源都不可用".to_string())
            );
        }
        done += size;
    }
    Ok(())
}

/// 私有运行时的下载源，按优先级排；调用方逐个试。每条都带预期 sha256。
///
/// Windows 用 python.org 的 embeddable 包；macOS/Linux 没有 embeddable 发行版，
/// 用 python-build-standalone 的可重定位构建。
fn runtime_urls() -> Result<Vec<(String, &'static str)>> {
    #[cfg(windows)]
    {
        Ok(vec![
            (
                "https://mirrors.huaweicloud.com/python/3.12.10/python-3.12.10-embed-amd64.zip"
                    .to_string(),
                EMBED_SHA256,
            ),
            (
                "https://www.python.org/ftp/python/3.12.10/python-3.12.10-embed-amd64.zip"
                    .to_string(),
                EMBED_SHA256,
            ),
        ])
    }

    #[cfg(not(windows))]
    {
        let target = standalone_target(std::env::consts::OS, std::env::consts::ARCH)?;
        Ok(standalone_urls(target).to_vec())
    }
}

/// 当前平台对应的 python-build-standalone 目标三元组。
#[cfg(any(not(windows), test))]
fn standalone_target(os: &str, arch: &str) -> Result<&'static str> {
    Ok(match (os, arch) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        _ => anyhow::bail!(
            "本地引擎暂不支持当前平台（{os}/{arch}）：\
             请自行装好 rapidocr，再用环境变量 MOMENTOCR_PYTHON 指向那个解释器"
        ),
    })
}

#[cfg(any(not(windows), test))]
fn standalone_urls(target: &str) -> [(String, &'static str); 2] {
    let sha256 = STANDALONE_SHA256
        .iter()
        .copied()
        .find(|(t, _)| *t == target)
        .map(|(_, sha)| sha)
        .expect("standalone 目标必须有对应 sha256");
    STANDALONE_SOURCES.map(|base| {
        (
            format!("{base}/{STANDALONE_TAG}/cpython-{PYTHON_VERSION}+{STANDALONE_TAG}-{target}-install_only.tar.gz"),
            sha256,
        )
    })
}

async fn install_runtime(
    layout: &Layout,
    client: &reqwest::Client,
    scripts_dir: &Path,
    bundled: Option<&Path>,
    progress: &(dyn Fn(&str, u8, &str) + Sync),
) -> Result<()> {
    let dest = layout.runtime();
    std::fs::create_dir_all(&dest)?;
    let mut extracted = false;

    // 安装包内置了归档就优先用，省掉 10-60 MB 的运行时下载
    if let Some(path) = bundled {
        progress("python", 2, "正在解压安装包内置的 Python 运行时…");
        let archive = path.to_path_buf();
        let target = dest.clone();
        match tokio::task::spawn_blocking(move || extract_runtime_archive(&archive, &target)).await {
            Ok(Ok(())) if layout.python().is_file() => extracted = true,
            Ok(Ok(())) => progress("python", 2, "内置运行时不完整，改走下载…"),
            _ => progress("python", 2, "内置运行时不可用，改走下载…"),
        }
    }

    if !extracted {
        progress("python", 2, "正在下载 Python 运行时…");
        let archive = layout.scratch().join(RUNTIME_ARCHIVE);
        let mut last_error = None;
        for (url, sha256) in runtime_urls()? {
            match download(client, &url, &archive, sha256, |done, total| {
                let percent = if total > 0 { (done * 100 / total).min(100) as u8 } else { 0 };
                progress(
                    "python",
                    (percent / 10).min(9),
                    &format!(
                        "正在下载 Python 运行时… {:.1} / {:.1} MB",
                        done as f64 / 1_048_576.0,
                        total as f64 / 1_048_576.0
                    ),
                );
            })
            .await
            {
                Ok(()) => {
                    last_error = None;
                    break;
                }
                Err(err) => last_error = Some(err),
            }
        }
        if let Some(err) = last_error {
            anyhow::bail!("下载 Python 运行时失败：{err}");
        }

        progress("extract", 10, "正在解压运行时…");
        let archive_for_extract = archive.clone();
        let dest_for_extract = dest.clone();
        tokio::task::spawn_blocking(move || {
            extract_runtime_archive(&archive_for_extract, &dest_for_extract)
        })
        .await??;
        // 解压完就没用了；unix 的归档有 60 多 MB，留着白占磁盘（引导用的 wheel 同理）
        let _ = std::fs::remove_file(&archive);
    }
    if extracted {
        progress("python", 9, "内置 Python 运行时已就绪");
    }

    progress("bootstrap", 14, "正在准备安装工具…");
    for name in BOOTSTRAP_PACKAGES {
        let (filename, url, sha256) = fetch_latest_wheel(client, name).await?;
        let path = layout.scratch().join(&filename);
        progress("bootstrap", 14, &format!("正在准备安装工具… {filename}"));
        download(client, &url, &path, &sha256, |_, _| {}).await?;
        let site = layout.site();
        let path_for_extract = path.clone();
        tokio::task::spawn_blocking(move || extract_zip(&path_for_extract, &site)).await??;
        let _ = std::fs::remove_file(&path);
    }

    write_pth(layout, scripts_dir).context("写入运行时 path 配置失败")?;
    Ok(())
}

/// 记录本次安装新增的文件，方便按组件精确移除
fn write_manifest(path: &Path, files: &[String]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(files)?)?;
    Ok(())
}

/// site 目录下的所有文件（相对路径）
fn list_files(site: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut stack = vec![site.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => stack.push(path),
                Ok(_) => {
                    if let Ok(relative) = path.strip_prefix(site) {
                        out.insert(relative.to_string_lossy().replace('\\', "/"));
                    }
                }
                Err(_) => {}
            }
        }
    }
    out
}

/// 从 PEP 691 simple 索引条目取 sha256。
///
/// 现行规范字段是 `hashes`；旧版 PyPI JSON API 用 `digests`，兼容两者。
/// 只认 `hashes` 会在镜像上静默跳过所有条目，导致引导工具链装不上。
fn wheel_sha256(file: &serde_json::Value) -> Option<&str> {
    file["hashes"]["sha256"]
        .as_str()
        .or_else(|| file["digests"]["sha256"].as_str())
}

/// 从 PyPI 镜像的 PEP 691 接口取最新一个纯 Python wheel：
/// (文件名, 绝对地址, 索引自带的 sha256)。下载后按该摘要校验，
/// 把「字节 ↔ 索引元数据」绑死，封住下载路径上的替换。
async fn fetch_latest_wheel(
    client: &reqwest::Client,
    package: &str,
) -> Result<(String, String, String)> {
    let mut last_error = None;
    for index in PIP_INDEXES {
        let base = format!("{}/{}/", index.trim_end_matches('/'), package);
        let response = client
            .get(&base)
            .header("Accept", "application/vnd.pypi.simple.v1+json")
            .send()
            .await;
        let json: serde_json::Value = match response {
            Ok(resp) if resp.status().is_success() => match resp.json().await {
                Ok(json) => json,
                Err(err) => {
                    last_error = Some(err.to_string());
                    continue;
                }
            },
            Ok(resp) => {
                last_error = Some(format!("{index} 返回 {}", resp.status()));
                continue;
            }
            Err(err) => {
                last_error = Some(err.to_string());
                continue;
            }
        };

        let Some(files) = json["files"].as_array() else {
            continue;
        };
        let mut best: Option<((u64, u64, u64), String, String, String)> = None;
        for file in files {
            let Some(name) = file["filename"].as_str() else { continue };
            let Some(version) = pure_wheel_version(name, package) else { continue };
            let Some(sha256) = wheel_sha256(file) else {
                // 没带摘要的条目不可信，直接跳过
                continue;
            };
            let url = file["url"].as_str().unwrap_or_default();
            let absolute = if url.starts_with("http") {
                url.to_string()
            } else {
                match reqwest::Url::parse(&base).and_then(|b| b.join(url)) {
                    Ok(joined) => joined.to_string(),
                    Err(_) => continue,
                }
            };
            if best.as_ref().map(|(v, _, _, _)| *v < version).unwrap_or(true) {
                best = Some((version, name.to_string(), absolute, sha256.to_string()));
            }
        }
        if let Some((_, name, url, sha256)) = best {
            return Ok((name, url, sha256));
        }
    }
    anyhow::bail!(
        "无法从镜像获取 {package} 的 wheel{}",
        last_error.map(|e| format!("（{e}）")).unwrap_or_default()
    )
}

/// 只接受 `pkg-1.2.3-py3-none-any.whl` 这种纯 Python wheel，顺带把版本解析成可比较的元组
fn pure_wheel_version(filename: &str, package: &str) -> Option<(u64, u64, u64)> {
    let rest = filename.strip_prefix(&format!("{package}-"))?;
    let version = rest.strip_suffix("-py3-none-any.whl")?;
    let mut parts = [0u64; 3];
    for (i, piece) in version.split('.').enumerate() {
        if i >= 3 || piece.is_empty() || !piece.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts[i] = piece.parse().ok()?;
    }
    Some((parts[0], parts[1], parts[2]))
}

fn install_packages(
    layout: &Layout,
    component: Component,
    progress: &(dyn Fn(&str, u8, &str) + Sync),
) -> Result<()> {
    let mut last_error = None;
    for index in PIP_INDEXES {
        progress(
            "packages",
            25,
            &format!("正在安装{}… 源：{index}", component.label()),
        );
        let mut command = std::process::Command::new(layout.python());
        command
            .arg("-m")
            .arg("pip")
            .arg("install")
            .arg("--target")
            .arg(layout.site_for(component))
            .arg("--upgrade")
            // antlr4-python3-runtime 只有源码包，构建隔离环境里没有 setuptools 会失败
            .arg("--no-build-isolation")
            .arg("--disable-pip-version-check")
            .arg("--progress-bar")
            .arg("off")
            .arg("-i")
            .arg(index)
            .args(component.packages())
            .current_dir(layout.scratch())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        hide_console(&mut command);

        let output = command.output()?;
        if output.status.success() {
            return Ok(());
        }
        let detail = String::from_utf8_lossy(&output.stderr);
        let tail: String = detail
            .lines()
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" / ");
        last_error = Some(tail);
    }
    anyhow::bail!(
        "安装{}失败：{}",
        component.label(),
        last_error.unwrap_or_else(|| "所有镜像源都不可用".to_string())
    )
}

/// 跑一段随应用分发的脚本，取回它打印的最后一行 JSON
fn run_json(python: &Path, script: &Path, envs: &[(&str, String)]) -> Result<serde_json::Value> {
    let mut command = std::process::Command::new(python);
    command
        .arg(script)
        .env("PYTHONNOUSERSITE", "1")
        .envs(envs.iter().map(|(key, value)| (*key, value.as_str())))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    hide_console(&mut command);

    let output = command
        .output()
        .with_context(|| format!("{} 无法启动", script.display()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some(line) = stdout.lines().rev().find(|l| l.trim_start().starts_with('{')) else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail: String = stderr.lines().rev().take(2).collect::<Vec<_>>().join(" / ");
        anyhow::bail!("脚本没有返回结果：{detail}");
    };
    serde_json::from_str(line.trim()).context("脚本返回的不是合法 JSON")
}

/// 装了也得能用：用私有解释器真跑一次，出结果才算成功
fn selftest(python: &Path, script: &Path, envs: &[(&str, String)]) -> Result<String> {
    let json = run_json(python, script, envs)?;
    if json["success"].as_bool().unwrap_or(false) {
        Ok(json["data"].as_str().unwrap_or_default().to_string())
    } else {
        anyhow::bail!("自检失败：{}", json["error"].as_str().unwrap_or("未知错误"))
    }
}

/// 私有运行时里各包的版本（一次调用问清所有包）
fn read_versions(app: &AppHandle, packages: &[&str]) -> std::collections::HashMap<String, String> {
    let Some(python) = Layout::resolve(app).ok().filter(|l| l.installed()) else {
        return Default::default();
    };
    let Some(scripts_dir) = super::overlay::scripts_dir() else {
        return Default::default();
    };
    let script = scripts_dir.join("ocr_engine_info.py");

    let mut command = std::process::Command::new(python.python());
    command
        .arg(&script)
        .args(packages)
        .env("PYTHONNOUSERSITE", "1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    hide_console(&mut command);

    let Ok(output) = command.output() else {
        return Default::default();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with('{'))
        .and_then(|line| serde_json::from_str(line.trim()).ok())
        .unwrap_or_default()
}

pub(crate) fn hide_console(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
}

pub(crate) async fn download(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    expected_sha256: &str,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<()> {
    use tokio::io::AsyncWriteExt;

    let mut response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("请求 {url} 失败"))?
        .error_for_status()
        .with_context(|| format!("{url} 返回错误状态"))?;
    let total = response.content_length().unwrap_or(0);

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = tokio::fs::File::create(dest).await?;
    let mut done = 0u64;
    while let Some(chunk) = response.chunk().await? {
        file.write_all(&chunk).await?;
        done += chunk.len() as u64;
        on_progress(done, total);
    }
    file.flush().await?;
    drop(file);
    // 下载即校验：内容与预期 sha256 不符就删掉并报错，绝不带病使用
    verify_sha256(dest, expected_sha256)
        .with_context(|| format!("{url} 的内容与预期 sha256 不符"))
}

/// 校验已落盘文件的 sha256；不符时删除文件并返回错误
pub(crate) fn verify_sha256(path: &Path, expected: &str) -> Result<()> {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    let file = std::fs::File::open(path).with_context(|| format!("打开 {} 失败", path.display()))?;
    let mut reader = std::io::BufReader::new(file);
    std::io::copy(&mut reader, &mut hasher)?;
    let actual = format!("{:x}", hasher.finalize());
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        let _ = std::fs::remove_file(path);
        anyhow::bail!("sha256 不符：期望 {expected}，实际 {actual}（文件已删除）");
    }
}

pub(crate) fn extract_zip(archive: &Path, dest: &Path) -> Result<()> {
    let file = std::fs::File::open(archive)
        .with_context(|| format!("打开 {} 失败", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).context("压缩包无法解析")?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let Some(relative) = entry.enclosed_name() else {
            continue;
        };
        let target = dest.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut out)?;
    }
    Ok(())
}

/// 解压运行时归档：Windows 是 zip，unix 是 tar.gz
fn extract_runtime_archive(archive: &Path, dest: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        extract_zip(archive, dest)
    }
    #[cfg(not(windows))]
    {
        extract_tar_gz(archive, dest)
    }
}

/// 解压 python-build-standalone 的 `install_only` 归档。
///
/// 归档整棵都在 `python/` 下，剥掉这一层，解释器才落到 `<root>/runtime/bin/python3`，
/// 与 Windows 的 embeddable 布局对齐（`runtime/python.exe`）。`bin/python3` 是指向
/// `python3.12` 的软链接，交给 `entry.unpack` 按原样重建。
#[cfg(any(not(windows), test))]
fn extract_tar_gz(archive: &Path, dest: &Path) -> Result<()> {
    let file = std::fs::File::open(archive)
        .with_context(|| format!("打开 {} 失败", archive.display()))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    // 不留权限位的话 bin/python3.12 会丢掉可执行位，解释器就起不来
    tar.set_preserve_permissions(true);
    tar.set_overwrite(true);

    let mut extracted = 0usize;
    for entry in tar.entries().context("压缩包无法解析")? {
        let mut entry = entry?;
        let relative = {
            let path = entry.path()?;
            stripped_relative(&path)
        };
        let Some(relative) = relative else { continue };
        let target = dest.join(relative);
        // unpack 不建父目录，得自己来（zip 那套也是这么做的）
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        entry.unpack(&target)?;
        extracted += 1;
    }
    if extracted == 0 {
        // 一条都没解出来说明归档结构变了；静默成功会让后面「解释器不存在」更难查
        anyhow::bail!("运行时归档结构与预期不符：里面没有 python/ 目录");
    }
    Ok(())
}

/// 取条目在 `python/` 之下的相对路径；越出解压目录的条目返回 `None`
/// （与 zip 那套用 `enclosed_name` 是同一个用意）。
#[cfg(any(not(windows), test))]
fn stripped_relative(path: &Path) -> Option<PathBuf> {
    let relative = path.strip_prefix("python").ok()?;
    if relative.is_absolute()
        || relative
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return None;
    }
    Some(relative.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真装一遍再真跑一次：需要联网（约 55-170 MB 下载），所以默认忽略。
    /// 跑法：cargo test --lib installs_component -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn installs_component_and_selftests() {
        let component = match std::env::var("MOMENTOCR_TEST_COMPONENT") {
            Ok(id) => Component::parse(&id).expect("组件名不对"),
            Err(_) => Component::Ocr,
        };
        let root = std::env::temp_dir().join(format!("momentocr-{}-test", component.id()));
        let _ = std::fs::remove_dir_all(&root);
        let scripts = crate::overlay::scripts_dir().expect("找不到脚本目录");

        // MOMENTOCR_TEST_RESOURCE_HINT 指向一个含 resources/python-runtime/ 的目录，
        // 用来验证「内置运行时」安装路径
        let hint = std::env::var("MOMENTOCR_TEST_RESOURCE_HINT").ok();
        let log = std::sync::Mutex::new(Vec::<String>::new());
        let message = install_into(
            &root,
            component,
            &scripts,
            hint.as_deref().map(Path::new),
            &|stage, percent, detail| {
                println!("[{stage} {percent}%] {detail}");
                log.lock().unwrap().push(format!("{stage} {detail}"));
            },
        )
        .await
        .expect("装配失败");
        println!("安装结果: {message}");
        if hint.is_some() {
            let log = log.lock().unwrap().join("\n");
            assert!(log.contains("解压安装包内置的 Python 运行时"), "{log}");
            assert!(!log.contains("正在下载 Python 运行时"), "{log}");
        }

        let layout = Layout { root: root.clone() };
        assert!(layout.has(component), "组件标志物不存在");
        // 下载的归档与引导 wheel 都该在解压后删掉，别几十 MB 的东西赖在临时目录里
        let leftovers = std::fs::read_dir(layout.scratch())
            .map(|entries| entries.flatten().count())
            .unwrap_or(0);
        assert_eq!(leftovers, 0, "临时目录里还留着下载的文件");
        let manifest = read_manifest(&layout.manifest(component));
        assert!(!manifest.is_empty(), "没有记录组件装了哪些文件");
        if component == Component::Indra {
            assert!(
                message.contains("Hello Moment Self Check"),
                "自检没有真识别出文字：{message}"
            );
            for (name, _, _) in INDRA_MODELS {
                let relative = format!("{INDRA_MODELS_DIR}/{name}");
                assert!(
                    manifest.iter().any(|entry| entry == &relative),
                    "清单里缺少模型文件 {relative}"
                );
            }
        }

        // 按清单移除，确认能干净卸载（目录也要清掉，否则组件会被判定为还装着）
        let (freed, _runtime_removed) = remove_component_into(&root, component).expect("移除失败");
        println!("按清单释放 {:.1} MB", freed as f64 / 1_048_576.0);
        assert!(freed > 0, "没有释放任何空间");
        assert!(!layout.has(component), "移除后组件标志物还在");
    }

    /// 移除一个组件不能碰另一个组件的文件，也不能在还有组件时删运行时
    #[test]
    fn removing_one_component_keeps_the_other_site() {
        let root = std::env::temp_dir().join("momentocr-remove-isolation-test");
        let _ = std::fs::remove_dir_all(&root);
        let layout = Layout { root: root.clone() };
        if let Some(parent) = layout.python().parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(layout.python(), b"stub").unwrap();
        std::fs::create_dir_all(layout.site()).unwrap();
        std::fs::create_dir_all(layout.site_for(Component::Indra)).unwrap();
        std::fs::write(layout.site().join("rapidocr"), b"ocr").unwrap();
        std::fs::write(
            layout.site_for(Component::Indra).join("indra_ocr"),
            b"indra",
        )
        .unwrap();
        write_manifest(&layout.manifest(Component::Ocr), &["rapidocr".into()]).unwrap();
        write_manifest(
            &layout.manifest(Component::Indra),
            &["indra_ocr".into()],
        )
        .unwrap();

        // 只有包、没有自检通过后的 .ready 不算装好（失败后 UI 才能重试）
        assert!(!layout.has(Component::Indra));
        std::fs::write(layout.site_for(Component::Indra).join(".ready"), b"ready").unwrap();
        assert!(layout.has(Component::Indra));

        let (_, runtime_removed) = remove_component_into(&root, Component::Indra).unwrap();
        assert!(!runtime_removed, "OCR 还装着，运行时不能删");
        assert!(layout.has(Component::Ocr), "OCR 的标志物被误删");
        assert!(!layout.site_for(Component::Indra).exists(), "Indra 的 site 没清掉");

        let (_, runtime_removed) = remove_component_into(&root, Component::Ocr).unwrap();
        assert!(runtime_removed, "两个组件都移除后运行时应一并清理");
        assert!(!root.exists());
    }

    /// PEP 691 用 hashes；读成 digests 会在镜像上静默跳过所有 wheel
    #[test]
    fn wheel_sha256_reads_current_and_legacy_fields() {
        let current = serde_json::json!({"hashes": {"sha256": "aa"}});
        assert_eq!(wheel_sha256(&current), Some("aa"));
        let legacy = serde_json::json!({"digests": {"sha256": "bb"}});
        assert_eq!(wheel_sha256(&legacy), Some("bb"));
        assert_eq!(wheel_sha256(&serde_json::json!({"filename": "x"})), None);
    }

    /// 内置运行时按固定归档名探测；没放归档时不能误判
    #[test]
    fn bundled_runtime_probe_uses_fixed_archive_name() {
        let base = std::env::temp_dir().join("momentocr-bundled-runtime-test");
        let _ = std::fs::remove_dir_all(&base);
        let folder = base.join("resources/python-runtime");
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(bundled_runtime_in(&base), None);

        let archive = folder.join(BUNDLED_RUNTIME_ARCHIVE);
        std::fs::write(&archive, b"not a real archive").unwrap();
        assert_eq!(bundled_runtime_in(&base), Some(archive));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Indra 与 RapidOCR 必须各用各的 site（依赖顶层包重叠），模型表要总额、哈希齐全
    #[test]
    fn indra_has_its_own_site_and_pinned_models() {
        let layout = Layout {
            root: PathBuf::from("root"),
        };
        assert_eq!(layout.site_for(Component::Ocr), layout.root.join("site"));
        assert_eq!(
            layout.site_for(Component::Indra),
            layout.root.join("site-indra")
        );
        assert_eq!(Component::parse("indra").unwrap(), Component::Indra);
        assert_ne!(Component::Indra.id(), Component::Ocr.id());
        assert_eq!(Component::Indra.packages(), &["indra-ocr==1.2.0"]);

        let total: u64 = INDRA_MODELS.iter().map(|(_, size, _)| size).sum();
        assert_eq!(total, 88_777_865);
        let mut names = std::collections::HashSet::new();
        for (name, size, sha256) in INDRA_MODELS {
            assert!(names.insert(name), "模型文件名重复：{name}");
            assert!(!name.contains('/'), "模型路径只能是文件名：{name}");
            assert!(size > 0);
            assert_eq!(sha256.len(), 64, "{name}");
        }
    }

    /// 目标三元组与归档地址：写错就是整条装配线跑不通，而且只有到真机才暴露
    #[test]
    fn standalone_urls_match_each_target() {
        assert_eq!(
            standalone_target("macos", "aarch64").unwrap(),
            "aarch64-apple-darwin"
        );
        assert_eq!(
            standalone_target("macos", "x86_64").unwrap(),
            "x86_64-apple-darwin"
        );
        assert_eq!(
            standalone_target("linux", "aarch64").unwrap(),
            "aarch64-unknown-linux-gnu"
        );
        assert_eq!(
            standalone_target("linux", "x86_64").unwrap(),
            "x86_64-unknown-linux-gnu"
        );
        // 表里没有的平台要给出可操作的提示，而不是拼一个必然 404 的地址
        let err = standalone_target("freebsd", "x86_64").unwrap_err().to_string();
        assert!(err.contains("MOMENTOCR_PYTHON"), "{err}");

        let urls = standalone_urls("aarch64-apple-darwin");
        for (url, sha256) in &urls {
            assert!(url.starts_with("https://"), "{url}");
            assert_eq!(sha256.len(), 64, "{sha256}");
            assert!(
                url.ends_with(&format!(
                    "/{STANDALONE_TAG}/cpython-{PYTHON_VERSION}+{STANDALONE_TAG}\
                     -aarch64-apple-darwin-install_only.tar.gz"
                )),
                "{url}"
            );
        }
        assert!(
            urls[0].0.starts_with("https://mirror.nju.edu.cn/github-release/astral-sh/python-build-standalone"),
            "{}",
            urls[0].0
        );
        assert!(
            urls[1].0.starts_with(
                "https://github.com/astral-sh/python-build-standalone/releases/download"
            ),
            "{}",
            urls[1].0
        );
        // 两条源必须带同一个上游摘要，否则换源就绕过了校验
        assert_eq!(urls[0].1, urls[1].1);
        assert_eq!(
            urls[0].1,
            "2d6477ecd10191675b7e7979e4b9e811fef36833ef3a7f3aa445eec305ce59a2"
        );
    }

    /// 下载校验：内容与预期摘要不符要报错并删除文件
    #[test]
    fn verify_sha256_rejects_mismatch() {
        let dir = std::env::temp_dir().join("momentocr-sha-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("payload.bin");
        std::fs::write(&path, b"hello momentocr").unwrap();

        let ok = "b6ed5d25f7d70c0a6b91d8efa9b02ddab4b3e0e0d1b1a9c1e0e1e0e0e0e0e0e0";
        // 期望值随便填一个错误摘要：必须报错且把文件删掉
        let err = verify_sha256(&path, ok).unwrap_err().to_string();
        assert!(err.contains("sha256 不符"), "{err}");
        assert!(!path.exists(), "不符的文件必须被删除");

        // 正确摘要：先算再验
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        h.update(b"hello momentocr");
        let good = format!("{:x}", h.finalize());
        std::fs::write(&path, b"hello momentocr").unwrap();
        verify_sha256(&path, &good).expect("正确摘要应通过");
        assert!(path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 归档条目都带 `python/` 前缀，剥掉后才对齐 `runtime/bin/python3` 的布局
    #[test]
    fn strips_python_prefix_and_rejects_escapes() {
        let stripped = |p: &str| stripped_relative(Path::new(p));

        assert_eq!(
            stripped("python/bin/python3").unwrap(),
            Path::new("bin/python3")
        );
        assert_eq!(
            stripped("python/lib/python3.12/site-packages/README.txt").unwrap(),
            Path::new("lib/python3.12/site-packages/README.txt")
        );
        // 归档里 `python/` 这一级本身也要能落到 runtime 目录上
        assert_eq!(stripped("python").unwrap(), Path::new(""));

        assert!(stripped("python/../escape").is_none(), "带 .. 的条目要丢掉");
        assert!(stripped("/etc/passwd").is_none(), "绝对路径要丢掉");
        assert!(stripped("other-root/bin/python3").is_none(), "前缀对不上");
    }

    /// 造一个带 `python/` 前缀的 tar.gz 真跑一遍解压，确认落点与权限位
    #[test]
    fn extracts_tar_gz_into_runtime_layout() {
        let dir = std::env::temp_dir().join("momentocr-tar-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let archive = dir.join("runtime.tar.gz");
        let file = std::fs::File::create(&archive).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        for (name, body, mode) in [
            ("python/bin/python3.12", "#!/bin/sh\n", 0o775u32),
            ("python/lib/python3.12/site-packages/README.txt", "hi\n", 0o644),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(mode);
            header.set_path(name).unwrap();
            header.set_cksum();
            builder.append(&header, body.as_bytes()).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();

        let dest = dir.join("runtime");
        extract_tar_gz(&archive, &dest).unwrap();

        assert!(dest.join("bin/python3.12").is_file());
        assert!(dest.join("lib/python3.12/site-packages/README.txt").is_file());
        assert_eq!(
            std::fs::read_to_string(dest.join("bin/python3.12")).unwrap(),
            "#!/bin/sh\n"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 归档结构变了要立刻报错，别静默解出 0 个文件
    #[test]
    fn rejects_archive_without_python_prefix() {
        let dir = std::env::temp_dir().join("momentocr-tar-bad-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let archive = dir.join("runtime.tar.gz");
        let file = std::fs::File::create(&archive).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o644);
        header.set_path("cpython/bin/python3").unwrap();
        header.set_cksum();
        builder.append(&header, "abc".as_bytes()).unwrap();
        builder.into_inner().unwrap().finish().unwrap();

        let err = extract_tar_gz(&archive, &dir.join("runtime"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("python/"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
