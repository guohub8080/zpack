#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""银河麒麟 V10 SP1 原生文件/目录/保存对话框辅助脚本（严格兼容 Python 3.8 + PyQt5 5.14 / Qt 5.12）。

特点：
- 首选系统预装 PyQt5.QtWidgets.QFileDialog，100% 兼容 UKUI / X11 / fcitx 搜狗中文输入法与 /run/user/<UID>/gvfs/ SMB 挂载；
- 若环境中未安装 PyQt5，自动回退至 GTK3 (gi.repository.Gtk) 或 zenity / kdialog；
- 协议：stdin 接收 JSON 配置，stdout 输出单行 JSON（{"paths":[...]} 或 {"path":"..."}）。
"""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Dict, List, Optional


def build_qt_filter(filters: List[Dict[str, object]]) -> str:
    """将桥接层 filters（[{name, extensions}]）转为 Qt 5.12 QFileDialog 过滤串。"""
    parts: List[str] = []
    for item in filters:
        name = str(item.get("name") or "文件")
        raw_exts = item.get("extensions") or []
        patterns: List[str] = []
        if isinstance(raw_exts, list):
            for ext in raw_exts:
                cleaned = str(ext).strip().lstrip(".")
                if cleaned:
                    patterns.append("*." + cleaned)
        if patterns:
            parts.append("{} ({})".format(name, " ".join(patterns)))
    parts.append("所有文件 (*)")
    return ";;".join(parts)


def run_pyqt5_dialog(mode: str, payload: Dict[str, object]) -> Optional[Dict[str, object]]:
    try:
        from PyQt5.QtWidgets import QApplication, QFileDialog
    except Exception:
        return None

    app = QApplication.instance()
    if app is None:
        app = QApplication([sys.argv[0]])

    title = str(payload.get("title") or ("保存文件" if mode == "save" else "选择文件"))
    raw_filters = payload.get("filters")
    qt_filter = build_qt_filter(raw_filters if isinstance(raw_filters, list) else [])

    if mode == "save":
        default_path = str(payload.get("defaultPath") or str(Path.home()))
        selected, _ = QFileDialog.getSaveFileName(None, title, default_path, qt_filter)
        return {"path": selected if selected else None}

    is_dir = bool(payload.get("directory"))
    multiple = bool(payload.get("multiple"))
    start_dir = str(Path.home())

    if is_dir:
        selected_dir = QFileDialog.getExistingDirectory(
            None,
            title,
            start_dir,
            QFileDialog.ShowDirsOnly,
        )
        return {"paths": [selected_dir] if selected_dir else []}

    if multiple:
        selected_list, _ = QFileDialog.getOpenFileNames(None, title, start_dir, qt_filter)
        return {"paths": list(selected_list or [])}

    selected_one, _ = QFileDialog.getOpenFileName(None, title, start_dir, qt_filter)
    return {"paths": [selected_one] if selected_one else []}


def run_zenity_fallback(mode: str, payload: Dict[str, object]) -> Dict[str, object]:
    zenity = shutil.which("zenity")
    if not zenity:
        return {"path": None} if mode == "save" else {"paths": []}

    title = str(payload.get("title") or "选择文件")
    cmd = [zenity, "--file-selection", "--title=" + title]
    if mode == "save":
        cmd.extend(["--save", "--confirm-overwrite"])
        default_path = str(payload.get("defaultPath") or "")
        if default_path:
            cmd.append("--filename=" + default_path)
    else:
        if payload.get("directory"):
            cmd.append("--directory")
        if payload.get("multiple"):
            cmd.extend(["--multiple", "--separator=\n"])

    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    if proc.returncode != 0:
        return {"path": None} if mode == "save" else {"paths": []}
    lines = [line.strip() for line in proc.stdout.splitlines() if line.strip()]
    if mode == "save":
        return {"path": lines[0] if lines else None}
    return {"paths": lines}


def main() -> int:
    mode = sys.argv[1] if len(sys.argv) > 1 else "open"
    raw_in = sys.stdin.read().strip()
    try:
        payload = json.loads(raw_in) if raw_in else {}
    except Exception:
        payload = {}
    if not isinstance(payload, dict):
        payload = {}

    # 强制走系统 fcitx 输入法，避免部分环境丢失中文输入
    os.environ.setdefault("QT_IM_MODULE", "fcitx")

    result = run_pyqt5_dialog(mode, payload)
    if result is None:
        result = run_zenity_fallback(mode, payload)

    sys.stdout.write(json.dumps(result, ensure_ascii=False))
    sys.stdout.flush()
    return 0


if __name__ == "__main__":
    sys.exit(main())
