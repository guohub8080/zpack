#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""银河麒麟 V10 SP1 原生文件/目录/保存对话框辅助脚本（严格兼容 Python 3.8 + PyQt5 5.14 / Qt 5.12）。

特点：
- 首选系统预装 PyQt5.QtWidgets.QFileDialog 实例模式（显式放行 `smb` / `cifs` 等网络协议，避免 Qt 5.12 静态函数硬锁 `["file"]` 导致无法从网络侧栏选择 SMB 文件）；
- 自动把用户桌面（`~/桌面`）、常用目录、`/media` 外置分区以及 Peony 已挂载的 `/run/user/<UID>/gvfs/smb-share:*` 与 `/proc/mounts` CIFS 共享注入对话框左侧快捷栏（`setSidebarUrls`）；
- 若环境中未安装 PyQt5，自动回退至 GTK3 (gi.repository.Gtk) 或 zenity；
- 协议：stdin 接收 JSON 配置，stdout 输出单行 JSON（{"paths":[...]} 或 {"path":"..."}）。
"""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Dict, List, Optional


SUPPORTED_URL_SCHEMES = ["file", "smb", "cifs", "sftp", "ftp", "dav", "davs", "nfs"]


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


def unescape_proc_mount(raw: str) -> str:
    """解码 /proc/mounts 中的八进制转义（如 \\040 -> 空格）。"""
    out = bytearray()
    raw_bytes = raw.encode("utf-8", errors="surrogateescape")
    idx = 0
    total = len(raw_bytes)
    while idx < total:
        if (
            raw_bytes[idx] == 0x5C
            and idx + 3 < total
            and 0x30 <= raw_bytes[idx + 1] <= 0x37
            and 0x30 <= raw_bytes[idx + 2] <= 0x37
            and 0x30 <= raw_bytes[idx + 3] <= 0x37
        ):
            val = (
                ((raw_bytes[idx + 1] - 0x30) << 6)
                | ((raw_bytes[idx + 2] - 0x30) << 3)
                | (raw_bytes[idx + 3] - 0x30)
            )
            out.append(val)
            idx += 4
        else:
            out.append(raw_bytes[idx])
            idx += 1
    return out.decode("utf-8", errors="replace")


def discover_sidebar_dirs() -> List[Path]:
    """收集本机常用目录与全部已挂载的 GVFS SMB / CIFS / 外置分区目录，注入文件对话框侧边栏。"""
    home = Path.home()
    candidates: List[Path] = [home]

    for sub_name in ("桌面", "Desktop", "下载", "Downloads", "文档", "Documents"):
        sub_dir = home / sub_name
        if sub_dir.is_dir():
            candidates.append(sub_dir)

    # 1. Peony / GIO FUSE 挂载的 SMB 共享（/run/user/<UID>/gvfs/*）
    gvfs_roots: List[Path] = []
    xdg_runtime = os.environ.get("XDG_RUNTIME_DIR", "").strip()
    if xdg_runtime:
        gvfs_roots.append(Path(xdg_runtime) / "gvfs")
    gvfs_roots.append(Path("/run/user") / str(os.getuid()) / "gvfs")
    gvfs_roots.append(home / ".gvfs")

    for gvfs_dir in gvfs_roots:
        try:
            if gvfs_dir.is_dir():
                for entry in sorted(gvfs_dir.iterdir()):
                    if entry.is_dir():
                        candidates.append(entry)
        except OSError:
            pass

    # 2. 内核 mount.cifs / smb3 / nfs 挂载点
    proc_mounts = Path("/proc/mounts")
    try:
        if proc_mounts.is_file():
            mount_text = proc_mounts.read_text(encoding="utf-8", errors="replace")
            for line in mount_text.splitlines():
                cols = line.split()
                if len(cols) >= 3 and cols[2] in ("cifs", "smb3", "smbfs", "nfs", "nfs4"):
                    target = Path(unescape_proc_mount(cols[1]))
                    if target.is_dir():
                        candidates.append(target)
    except OSError:
        pass

    # 3. /media 下的本地数据盘（如 /media/data1）与可移动挂载点
    media_root = Path("/media")
    try:
        if media_root.is_dir():
            for child in sorted(media_root.iterdir()):
                if child.is_dir():
                    candidates.append(child)
                    try:
                        for sub in sorted(child.iterdir()):
                            if sub.is_dir():
                                candidates.append(sub)
                    except OSError:
                        pass
    except OSError:
        pass

    deduped: List[Path] = []
    seen = set()
    for path_item in candidates:
        key = str(path_item)
        if key not in seen:
            seen.add(key)
            deduped.append(path_item)
    return deduped


def run_pyqt5_dialog(mode: str, payload: Dict[str, object]) -> Optional[Dict[str, object]]:
    try:
        from PyQt5.QtCore import QUrl
        from PyQt5.QtWidgets import QApplication, QFileDialog
    except Exception:
        return None

    app = QApplication.instance()
    if app is None:
        app = QApplication([sys.argv[0]])

    title = str(payload.get("title") or ("保存文件" if mode == "save" else "选择文件"))
    raw_filters = payload.get("filters")
    qt_filter = build_qt_filter(raw_filters if isinstance(raw_filters, list) else [])
    home = Path.home()
    zh_desktop = home / "桌面"
    default_start = str(zh_desktop if zh_desktop.is_dir() else home)

    dialog = QFileDialog(None, title, default_start)
    if hasattr(dialog, "setSupportedSchemes"):
        dialog.setSupportedSchemes(SUPPORTED_URL_SCHEMES)

    sidebar_urls = [QUrl.fromLocalFile(str(folder)) for folder in discover_sidebar_dirs()]
    if sidebar_urls:
        existing_urls = list(dialog.sidebarUrls() or [])
        existing_keys = {u.toString() for u in existing_urls}
        for url in sidebar_urls:
            if url.toString() not in existing_keys:
                existing_urls.append(url)
                existing_keys.add(url.toString())
        dialog.setSidebarUrls(existing_urls)

    if mode == "save":
        dialog.setAcceptMode(QFileDialog.AcceptSave)
        dialog.setFileMode(QFileDialog.AnyFile)
        dialog.setNameFilter(qt_filter)
        default_path_raw = str(payload.get("defaultPath") or "").strip()
        if default_path_raw:
            default_obj = Path(default_path_raw)
            parent = default_obj.parent
            if str(parent) and parent.is_dir():
                dialog.setDirectory(str(parent))
            dialog.selectFile(default_obj.name)
        if dialog.exec_() != QFileDialog.Accepted:
            return {"path": None}
        urls = list(dialog.selectedUrls() or [])
        if not urls:
            files = list(dialog.selectedFiles() or [])
            return {"path": files[0] if files else None}
        first = urls[0]
        resolved = first.toLocalFile() if first.isLocalFile() else first.toString()
        return {"path": resolved if resolved else None}

    is_dir = bool(payload.get("directory"))
    multiple = bool(payload.get("multiple"))
    dialog.setAcceptMode(QFileDialog.AcceptOpen)
    if is_dir:
        dialog.setFileMode(QFileDialog.Directory)
        dialog.setOption(QFileDialog.ShowDirsOnly, True)
    else:
        dialog.setNameFilter(qt_filter)
        dialog.setFileMode(
            QFileDialog.ExistingFiles if multiple else QFileDialog.ExistingFile
        )

    if dialog.exec_() != QFileDialog.Accepted:
        return {"paths": []}

    picked_paths: List[str] = []
    for url in list(dialog.selectedUrls() or []):
        item = url.toLocalFile() if url.isLocalFile() else url.toString()
        if item:
            picked_paths.append(item)
    if not picked_paths:
        picked_paths = [p for p in list(dialog.selectedFiles() or []) if p]
    return {"paths": picked_paths}


def run_gtk3_fallback(mode: str, payload: Dict[str, object]) -> Optional[Dict[str, object]]:
    try:
        import gi

        gi.require_version("Gtk", "3.0")
        from gi.repository import Gtk
    except Exception:
        return None

    title = str(payload.get("title") or ("保存文件" if mode == "save" else "选择文件"))
    is_dir = bool(payload.get("directory"))
    multiple = bool(payload.get("multiple"))
    if mode == "save":
        action = Gtk.FileChooserAction.SAVE
    elif is_dir:
        action = Gtk.FileChooserAction.SELECT_FOLDER
    else:
        action = Gtk.FileChooserAction.OPEN

    dlg = Gtk.FileChooserDialog(title=title, action=action)
    dlg.add_buttons(
        Gtk.STOCK_CANCEL,
        Gtk.ResponseType.CANCEL,
        Gtk.STOCK_SAVE if mode == "save" else Gtk.STOCK_OPEN,
        Gtk.ResponseType.OK,
    )
    dlg.set_local_only(False)
    for folder in discover_sidebar_dirs():
        if "/gvfs/" in str(folder) or str(folder).startswith("/media"):
            try:
                dlg.add_shortcut_folder(str(folder))
            except Exception:
                pass

    if mode == "save":
        dlg.set_do_overwrite_confirmation(True)
        default_path_raw = str(payload.get("defaultPath") or "").strip()
        if default_path_raw:
            default_obj = Path(default_path_raw)
            if str(default_obj.parent) and default_obj.parent.is_dir():
                dlg.set_current_folder(str(default_obj.parent))
            dlg.set_current_name(default_obj.name)
    elif multiple:
        dlg.set_select_multiple(True)

    response = dlg.run()
    if response != Gtk.ResponseType.OK:
        dlg.destroy()
        return {"path": None} if mode == "save" else {"paths": []}

    if mode == "save":
        chosen = dlg.get_filename() or dlg.get_uri()
        dlg.destroy()
        return {"path": chosen if chosen else None}

    filenames = list(dlg.get_filenames() or [])
    if not filenames:
        filenames = list(dlg.get_uris() or [])
    dlg.destroy()
    return {"paths": [p for p in filenames if p]}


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
        result = run_gtk3_fallback(mode, payload)
    if result is None:
        result = run_zenity_fallback(mode, payload)

    sys.stdout.write(json.dumps(result, ensure_ascii=False))
    sys.stdout.flush()
    return 0


if __name__ == "__main__":
    sys.exit(main())
