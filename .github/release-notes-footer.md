
## 下载

| 平台 | 文件 |
| --- | --- |
| Windows | `MomentOCR_*_x64-setup.exe`（NSIS，默认安装到 Program Files）/ `MomentOCR_*_x64_zh-CN.msi` |
| macOS | `.dmg`（Apple Silicon 与 Intel 各一个） |
| Linux | `.AppImage` / `.deb` / `.rpm` |

**运行环境已内置**：安装包统一内置 llama.cpp 推理器与 Python 运行时，不再区分
`-local-inference` 变体。首次启用本地翻译无需下载推理器（约 24 MB），本地识别组件
首次安装也无需下载运行时（约 12 MB）；安装包体积相应增加。

> macOS 安装包未做代码签名，首次打开需在「系统设置 → 隐私与安全性」中点击「仍要打开」。
