"""
须臾OCR - Indra 文字识别脚本

Indra（datalab-to/indra）是纯 ONNX Runtime 的 CPU OCR：行检测 + CTC 识别 +
阅读顺序，模型随组件安装到应用私有目录（INDRA_OCR_MODEL_DIR 指过去，不联网）。
这里取第一页的文本框，交给 ocr_text.merge_boxes 复用现有段落 / 表格排版规则。

图片由 Python 读成字节再用 cv2.imdecode 解码：OpenCV 在 Windows 上走窄字符
文件 API，中文路径会打不开（截图目录或用户文件名都可能带中文）。
math=False：截图场景不需要公式转 LaTeX，也省掉 47 MB 的 math 模型。
"""

import json
import os
import sys

# 组件自己的 site 优先于共享 site（依赖可能重叠，不能混用）
_site = os.environ.get("MOMENTOCR_SITE")
if _site and os.path.isdir(_site):
    sys.path.insert(0, _site)

import cv2
import numpy as np

import ocr_text  # 与脚本同目录，随应用一起分发


def _read_gray(image_path):
    """读成灰度图；用 imdecode 绕开 OpenCV 的窄字符路径 API。"""
    with open(image_path, "rb") as file:
        data = np.frombuffer(file.read(), np.uint8)
    return cv2.imdecode(data, cv2.IMREAD_GRAYSCALE)


def ocr_recognize(image_path):
    """使用 Indra 识别图片中的文字。"""
    try:
        import indra_ocr

        gray = _read_gray(image_path)
        if gray is None:
            return {
                "success": False,
                "data": "",
                "error": "无法读取图片",
                "confidence": 0,
                "language": "auto",
            }

        conv = indra_ocr.load(math=False)
        page = conv.ocr(gray)
        if page.source == "error" and page.note:
            return {
                "success": False,
                "data": "",
                "error": page.note,
                "confidence": 0,
                "language": "auto",
            }

        boxes = []
        confidences = []
        for line in page.lines:
            text = (line.text or "").strip()
            if not text:
                continue
            x0, y0, x1, y1 = line.box
            boxes.append(([[x0, y0], [x1, y0], [x1, y1], [x0, y1]], text))
            confidences.append(line.conf)

        if not boxes:
            return {
                "success": False,
                "data": "",
                "error": "未识别到文字",
                "confidence": 0,
                "language": "auto",
            }
        return {
            "success": True,
            "data": ocr_text.merge_boxes(boxes),
            "confidence": sum(confidences) / len(confidences),
            "language": "auto",
            "engine": "indra",
        }
    except Exception as e:
        return {
            "success": False,
            "data": "",
            "error": str(e),
            "confidence": 0,
            "language": "auto",
        }


def main():
    ocr_text.configure_stdout()
    if len(sys.argv) < 2:
        result = {"success": False, "data": "", "error": "请提供图片路径"}
        print(json.dumps(result))
        sys.stdout.flush()
        return

    result = ocr_recognize(sys.argv[1])
    print(json.dumps(result, ensure_ascii=False))
    sys.stdout.flush()


if __name__ == "__main__":
    main()
