---
id: release-001-embedded-kylin-tarball-and-installer
status: READY_FOR_REVIEW
owner: release-worker
base_commit: baeb009
platforms_required:
  - macos
  - linux
writable_paths:
  - build_cli/linux/**
  - gui-kylin/**
  - .github/workflows/release.yml
  - scripts/**
  - README.md
  - handoffs/active/release-001-embedded-kylin-tarball-and-installer.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/build-pipelines.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

1. **Kylin 发行包极简收束与 `.tar.gz` 单文件化**：
   - 配合 `gui-001` 将 `gui-tauri/dist` 内嵌进 `zpack-kylin`（消除 215 个零散前端静态文件，发行包从 215 个文件收束为仅 7 个顶层项 + 空 `Debug/`）。
   - 优化 `gui-kylin/install.sh`（支持直接从只读光盘挂载目录运行并自动 `chmod -R u+w`）与 `build_cli/linux/build_kylin_docker.sh`（自动产出保留 `+x` 权限位的 `dev_temp/zpack-kylin-linux-x86_64.tar.gz` + `.sha256`）。
2. **GitHub Actions 多端 Release 自动发布流（`.github/workflows/release.yml`）**：
   - 打 `v*` 标签或手动触发时，自动构建并发布单文件归档（`zpack-macos-arm64.tar.gz`、`zpack-linux-x86_64.tar.gz`、`zpack-kylin-linux-x86_64.tar.gz`、`zpack-windows-x86_64.zip`）与统一 `SHA256SUMS.txt` 至 GitHub Releases。
3. **跨平台一行在线安装 / 离线拉包脚本（`scripts/install.sh` & `scripts/install.ps1`）**：
   - 支持 macOS / Linux / 银河麒麟（POSIX `sh`）与 Windows（PowerShell 5.1+）一行命令从 GitHub Release 拉取、自动校验 SHA256 并安装；
   - 支持用户自定义安装/拉取目录（`--dir` / `ZPACK_INSTALL_DIR`）、选择形态（`--edition cli|kylin`）、指定版本（`--version`）、镜像加速（`--mirror` / `ZPACK_GITHUB_MIRROR`）以及仅拉包不安装（`--download-only`），并在 `README.md` 补充安装指引。

### 明确不做（Non-goals）

- 不执行 `git push` 或手工打远端 tag。
- 不修改已有 `.github/workflows/build-windows.yml` 或只读规格文档。

### 验收门禁

- `sh -n scripts/install.sh && bash -n build_cli/linux/build_kylin_docker.sh && bash -n gui-kylin/install.sh && bash -n gui-kylin/start-zpack.sh` → `rc=0`
- `scripts/install.sh --help` 与离线自测（本地 HTTP mock 验证自定义 `--dir`、`--download-only`、SHA256 校验与解压安装）→ `rc=0`
- Ubuntu 20.04 容器内验证内嵌 `dist/` 的 `zpack-kylin`（目录内无 `dist/` 仍能完整服务 `/` 与 `/assets/*` + `GLIBC <= 2.31`）并校验 `zpack-kylin-linux-x86_64.tar.gz` 完整解包与 SHA256 → `rc=0`
- `exdevai verify rust && exdevai check` → `rc=0`

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：`8f306e4`
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| macos | `darwin/arm64`（`exdevai verify rust` 全绿、`sh -n`/`bash -n`/`release.yml` YAML 校验、`install.sh` 5 项本地 HTTP 模拟含 SHA256 篡改拦截全过、`exdevai check` 6/6） | `8f306e4` | `rc=0` | PASS |
| linux | `ubuntu:20.04 (linux/amd64, GLIBC_2.30<=2.31, 无 dist/ 目录纯内嵌运行 / + /assets/*.js + pdfjs-cmaps + engine_info 全通, tar.gz 7 文件无告警解包 + sha256sum -c OK)` | `8f306e4` | `rc=0` | PASS |

- **写锁自检**：`exdevai scope handoffs/active/release-001-embedded-kylin-tarball-and-installer.md` → `rc=0`
- **待裁决 / 阻塞项**：无
- **建议上游同步的规则或 Spec 变更**：无
