---
type: changed
breaking: false
audience: user
commits: b8a3633
---
从 0.4.0 起只发一个安装包：llama.cpp 推理器与 Python 运行时都内置在安装包里，不再提供标准版 / -local-inference 两种选择。首次启用本地翻译不用再下载约 24 MB 推理器，本地识别组件首次安装也不用再下载约 12 MB 运行时；安装包体积相应变大。
