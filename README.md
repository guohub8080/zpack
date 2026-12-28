# zpack

单文件、零运行环境依赖的压缩 / 文档 / 媒体 / 光盘全能工具箱（纯 Rust 核心 + Tauri 2 / 麒麟桌面壳 + 系统右键菜单）。
同一引擎经 stdout 单行 JSON 信封契约服务 CLI、桌面端与 AI Agent。

## 核心能力

- **归档**：写入 `zip` / `7z`（官方 7-Zip C++ 静态直调）/ `tar` / `tar.gz` / `tar.xz` / `tar.bz2` / `tar.zst`（支持并行、分卷、AES-256 加密、`.zpackignore`）；读取 26 种格式（含 `zip`/`7z`/`rar`/`tar` 系/`cab`/`wim`/`iso`/`ar`/`asar`/`lzip`/`.Z`/单流压缩/分卷/加密，魔数识别 + 智能解压 + GBK 文件名修复）。
- **图片、二维码与 PDF**：图片格式互转（含 HEIC/AVIF/JXL/SVG/ICNS/QOI/PSD/EXE 图标）、定容压缩、毫米级缩放、水印、滤镜、长图拼接、双向实况照片、单文件内嵌纯 Rust **PP-OCRv5** 离线识字与隐私打码；离线二维码生成/解码/A4 拼版；PDF 合并、拆分、抽页、重排、尺寸统一、加解密、内嵌原图提取与扫描页 OCR 提文字。
- **音视频、办公、字体与电子书**：内置全静态 **FFmpeg n9.0 + FFprobe n9.0**（零释放直调 + `zpack ffmpeg` 全量透传），支持视频/音频转换、定容压缩、剪辑、混流、去台标、字幕互转与本地 `.m3u8` 离线合并；Office 旧格式转新版、宏清理、表格互转、内嵌原图提取与 **OFD 电子发票转矢量 PDF**；纯 Rust 字体 WOFF2 互转、子集化与网页分包；免 Calibre 电子书/漫画互转。
- **工具、光盘与智能推荐**：跨平台光盘刻录（macOS DiscRecording / Linux `xorriso` / Windows IMAPI2，支持多区段续刻与 RW 整盘擦除重烧）、批量重命名、哈希校验、Base64、RSA/随机密码/UUID、`json` 管道提取、`suggest` 智能推荐与内嵌 `zpack skill` Agent 技能自安装。

## 一行安装（从 GitHub Releases 自动拉取并校验 SHA256）

```bash
# macOS / Linux 默认安装（CLI 落盘至 ~/.local/bin/zpack）
curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh

# 自定义安装目录（环境变量或 --dir 参数二选一）
ZPACK_INSTALL_DIR=/opt/zpack curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh
curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh -s -- --dir ~/my-tools/zpack

# 银河麒麟 V10 SP1 完整版（含内嵌前端桌面桥接与桌面图标，支持自定义目录）
curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh -s -- --edition kylin --dir ~/zpack-kylin

# 仅拉取单文件离线压缩包到指定目录（不安装，方便直接刻光盘带进内网）
curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh -s -- --download-only --edition kylin --dir ~/Desktop
```

Windows（PowerShell）：

```powershell
# 默认安装 CLI 到 %LOCALAPPDATA%\zpack\bin 并写入用户 PATH
irm https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.ps1 | iex

# 下载并启动 Windows 桌面版安装向导（内嵌全静态单文件引擎）
$env:ZPACK_EDITION="gui"; irm https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.ps1 | iex

# 自定义安装目录
$env:ZPACK_INSTALL_DIR="D:\Tools\zpack"; irm https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.ps1 | iex
```

AI Agent 技能一键安装（安装脚本检测到 `~/.agents/skills` 或 `~/.claude/skills` 时会自动同步更新）：

```bash
zpack skill --install
```

## 构建与验收

```bash
# 开发期构建与全工作区测试（经 exdevai 复用编译锁）
exdevai verify rust

# 行为 / 图片 / 媒体端到端门禁
exdevai verify e2e

# macOS 全静态单文件完整版产线（产出 bin/zpack，零 brew 动态依赖）
bash build_cli/mac/build.sh
```

## 目录结构

- `rust-core/`：核心引擎与 CLI 契约层
- `rust-cli/`：CLI 二进制入口与集成测试
- `rust-gui/`：NSH 原生桌面壳（Rust 模式）
- `ui/right-click/`：系统右键菜单（macOS FinderSync / Quick Action）
- `build_cli/`：跨平台静态构建产线
- `verify/`：端到端验收门禁脚本

协作规范与详细文档索引见 [AGENTS.md](AGENTS.md)。
