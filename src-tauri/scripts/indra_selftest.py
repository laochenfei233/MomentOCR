"""
须臾OCR - Indra 自检

装完必须真跑一次识别，出字才算装好——只查 pip 返回码会漏掉「模型没下全」
「onnxruntime 装上了却加载不了」这类半成品状态。用 OpenCV 现画一张英文字图，
走和正式识别完全相同的脚本路径。

输出一行 JSON：{"success": true, "data": "识别到的文字"} / {"success": false, "error": "..."}
"""

import json
import os
import sys
import tempfile

# 与正式识别一致：本组件 site 先于共享 site，cv2 / numpy 用 Indra 自己那份
_site = os.environ.get("MOMENTOCR_SITE")
if _site and os.path.isdir(_site):
    sys.path.insert(0, _site)

import cv2
import numpy as np

import ocr_text
from indra_recognize import ocr_recognize


def make_image(path):
    """画一张白底英文字图；Indra 的基础识别器认拉丁字母，足以验证整条通路。"""
    img = np.full((200, 760, 3), 255, np.uint8)
    cv2.putText(
        img,
        "Hello Moment Self Check",
        (30, 115),
        cv2.FONT_HERSHEY_SIMPLEX,
        1.6,
        (0, 0, 0),
        3,
        cv2.LINE_AA,
    )
    # cv2.imwrite 在 Windows 上打不开中文路径，改用 imencode + Python 写文件
    ok, buffer = cv2.imencode(".png", img)
    if not ok:
        raise RuntimeError("无法编码自检图片")
    with open(path, "wb") as file:
        file.write(buffer.tobytes())
    return ("Moment",)


def main():
    ocr_text.configure_stdout()
    with tempfile.TemporaryDirectory(prefix="momentocr-indra-") as tmp:
        # 故意用中文目录与文件名：Windows 用户目录、截图文件名都可能带中文
        folder = os.path.join(tmp, "中文目录")
        os.makedirs(folder)
        image = os.path.join(folder, "须臾自检.png")
        expected = make_image(image)
        result = ocr_recognize(image)

    if not result.get("success"):
        print(json.dumps(result, ensure_ascii=False))
        return

    text = result.get("data", "")
    missing = [word for word in expected if word not in text]
    if missing:
        print(json.dumps({
            "success": False,
            "data": text,
            "error": "自检识别结果缺少：" + "、".join(missing),
        }, ensure_ascii=False))
        return

    print(json.dumps({"success": True, "data": text}, ensure_ascii=False))


if __name__ == "__main__":
    main()
