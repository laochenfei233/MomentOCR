"""
须臾OCR - Indra 文字识别脚本

Indra（datalab-to/indra）是纯 ONNX Runtime 的 CPU OCR：行检测 + CTC 识别 +
阅读顺序，模型随组件安装到应用私有目录（INDRA_OCR_MODEL_DIR 指过去，不联网）。
这里取第一页的文本框，交给 ocr_text.merge_boxes 复用现有段落 / 表格排版规则。

math=False：截图场景不需要公式转 LaTeX，也省掉 47 MB 的 math 模型。
"""

import json
import os
import sys

# 组件自己的 site 优先于共享 site（两边 cv2 发行版不同，不能混用）
_site = os.environ.get("MOMENTOCR_SITE")
if _site and os.path.isdir(_site):
    sys.path.insert(0, _site)

import ocr_text  # 与脚本同目录，随应用一起分发


def ocr_recognize(image_path):
    """使用 Indra 识别图片中的文字。"""
    try:
        import indra_ocr

        conv = indra_ocr.load(math=False)
        boxes = []
        confidences = []
        for _index, page in conv.convert(image_path):
            for line in page.lines:
                text = (line.text or "").strip()
                if not text:
                    continue
                x0, y0, x1, y1 = line.box
                boxes.append(([[x0, y0], [x1, y0], [x1, y1], [x0, y1]], text))
                confidences.append(line.conf)
            break  # 截图只有一页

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
