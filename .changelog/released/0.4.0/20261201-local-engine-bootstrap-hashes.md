---
type: fixed
breaking: false
audience: user
commits: 140f2f5
---
修复本地识别引擎首次安装时卡在「正在准备安装工具」的问题：PyPI 镜像的索引接口已改用 hashes 字段，安装器仍在读旧字段，导致安装工具一直下载不下来。新装 RapidOCR 或 Indra 都不再受此影响。
