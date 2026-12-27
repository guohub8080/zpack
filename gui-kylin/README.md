# zpack (Kylin 版) — 银河麒麟 V10 SP1 纯内网使用说明

本发行包针对 **银河麒麟桌面操作系统 V10 SP1（x86_64 / Ubuntu 20.04 / glibc 2.31 / UKUI + X11）** 专版静态编译，**零外网依赖、零第三方动态库、自带离线 PP-OCRv5 + 官方 7-Zip 25.01 + FFmpeg n9.0/ffprobe**，且全部 50+ 前端工具页已直接内嵌进 `zpack-kylin`，无零散小文件。

## 解压与首次安装（仅需一次）

1. 如拿到的是单文件压缩包 `zpack-kylin-linux-x86_64.tar.gz`，在麒麟机本地目录解包（会原样保留全部可执行权限）：
   ```bash
   tar -xzf zpack-kylin-linux-x86_64.tar.gz
   cd zpack-kylin
   ```
2. 执行一键离线安装（也支持直接从只读光盘里的解压目录运行）：
   ```bash
   bash install.sh
   ```
3. 安装脚本会把程序落盘到 `~/zpack-kylin`（可通过 `ZPACK_KYLIN_HOME=/自定义路径 bash install.sh` 指定），并在**桌面**和**左下角开始菜单**自动创建 **「zpack (Kylin版)」** 图标。

## 日常怎么打开使用

- **方式一（推荐）**：直接**双击桌面「zpack (Kylin版)」图标**（或在开始菜单点击），会自动弹出无地址栏的独立应用窗口（由系统预装的奇安信可信浏览器承载），搜狗 / fcitx 中文输入法与 Peony SMB 共享目录（`/run/user/<UID>/gvfs/`）全部原生可用。
- **方式二（免安装直接跑）**：直接运行目录内的 `bash start-zpack.sh`。
- **方式三（纯命令行）**：`~/zpack-kylin/zpack --help`。
- 关掉应用窗口且无后台任务后，桥接进程会在约 8～11 秒内自动优雅退出，每次启动均分配随机本地端口，随时重开不冲突、不残留。

## 出错后怎么反馈 Bug（`Debug/` 自动记录）

- 只要 CLI 引擎执行失败或发生异常，程序会自动在 **`~/zpack-kylin/Debug/`** 生成一份脱敏的 `bug-YYYYMMDD-HHMMSS-<命令>.md` 排障报告（已自动把 `--password` / `-p` 等密码替换为 `***`，最多自动保留最近 50 份）。
- 出错后直接打开 `Debug/` 文件夹，复制最新 `.md` 报告发给开发者即可精准定位修复。
