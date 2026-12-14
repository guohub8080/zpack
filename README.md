# zpack

单文件、零运行环境依赖的压缩 / 文档 / 媒体工具箱（纯 Rust 核心 + NSH 原生桌面壳 + 系统右键菜单）。
同一引擎经 stdout 单行 JSON 信封契约服务 CLI、桌面壳与 AI Agent。

## 核心能力

- **归档**：写入 `zip` / `7z`（官方 7-Zip C++ 静态直调）/ `tar` / `tar.gz` / `tar.xz` / `tar.bz2` / `tar.zst`（支持并行、分卷、AES-256 加密、`.zpackignore`）；读取 20+ 种格式（含 `zip`/`7z`/`rar`/`tar` 系/`cab`/`wim`/`iso`/`ar`/`asar`/`lzip`/`.Z`/单流压缩/分卷/加密，魔数识别 + 智能解压 + GBK 文件名修复）。
- **图片与 PDF**：图片格式互转、按体积/画质压缩、缩放、几何变换、长图拼接、EXIF 定向、空白图生成、HEIC/AVIF/JXL/HDR/LivePhoto；PDF 信息探测、合并、提取页、旋转、页面尺寸统一。
- **音视频与 Office**：视频/音频格式转换、目标体积压缩、预设、旋转/bake、截帧、封面、插帧、剪辑、合并、变速与内置 `zpack ffmpeg` 全量透传；Office 旧格式（doc/wps/xls/et/ppt/dps → docx/xlsx/pptx）内置与本机套件引擎调度。
- **工具与光盘**：文件哈希校验（含 `shasum -c` 互操作）、Base64、RSA 密钥/加解密、密码与 UUID 生成、JSON 管道提取、光盘镜像制作与刻录。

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
