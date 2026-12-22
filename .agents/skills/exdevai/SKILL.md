---
name: exdevai
description: 多 AI 工程协作与治理 CLI。接手工单、改动代码、提交前先跑 exdevai：handoff / scope / check / verify 把协作规则变成退出码级硬约束；遇到陌生报错先查个人踩坑库 knowledgebase，踩到通用新坑就投递进去。
---

# exdevai

单二进制、零依赖。仓库根放一份 `exdevai.toml` 与 `handoffs/` 工单区即可接入；完整规则见仓库根 `AGENTS.md`。

## 何时调用

| 时机 | 命令 | 用途 |
|---|---|---|
| 接手任务 | `exdevai handoff status` | 看清活跃工单的 id、状态与写锁 `writable_paths` |
| 动手前 / 改动后 | `exdevai scope` | 校验改动集合全部落在工单写锁内（越界返回 1） |
| 提交前 | `exdevai check` | 工单格式、写锁不相交、`AGENTS.md` 上限、`dev_temp` 守卫与已勾选的 `guards.rules` |
| 交付前 | `exdevai verify <target>` | 执行 `exdevai.toml` 中该门禁步骤，退出码原样透传 |
| 换机器 | `exdevai skill install` | 重新安装本 Skill |

退出码：`0` 通过；`1` 违规 / 越界 / 门禁失败；`2` 用法或配置错误（`hook agent-guard` 的拦截固定为 2，原因看 stderr）。

## 个人踩坑库（按需查阅，不要全量读）

1. 开工或遇到陌生报错时先 `exdevai knowledgebase index`：默认合并内置共享卡与本机 `~/.exdevai/knowledgebase`（同 `id` 本机覆盖，加 `--local-only` 只看本机），输出极省 token 的 `id | title | tags` 目录；
2. 用 1~3 个关键词 `exdevai knowledgebase search <keyword...>`，只对命中的卡 `exdevai knowledgebase show <id>` 读全文；
3. `tags` 只是语义线索：由你结合当前上下文判断是否适用，并与已安装的语言类 Skill（如 `golang-*`、`rust-best-practices`）互相印证；
4. 踩到**换一个项目仍然成立**的通用新坑，用 `exdevai knowledgebase add --title "…" --tags "a,b" --body "现象 / 根因 / 避坑做法"` 投递到本机 `inbox/` 待人工审阅（不要用 `--direct` 直写）；确需全端共享时，由人类手动执行 `exdevai knowledgebase publish [--inbox] <id>` 一键过安检上传共享库（AI 严禁擅自执行 `publish`）；
5. 项目局部坑不要入库，写进该项目的 `AGENTS.md`。

## 铁律

- 不执行 `git push`；临时文件放仓库内已忽略的 `dev_temp/`，不写系统临时目录。
- 只改工单 `writable_paths` 内的文件；`AGENTS.md`、`spec/` 只读。
- 重型编译 / 单测调试优先走 `exdevai verify <target>`（临时单条命令用 `exdevai verify <target> -- <cmd...>` 复用资源保护），按需在 `exdevai.toml` 配置 `lock`、`lock_timeout`、`low_priority = true`、`timeout`（超时强杀退出码 124）与 `env`（限并发线程）。
- 资源边界：`exdevai` 无法硬切驱动层 GPU 算力、控制内存 OOM，也管不到绕过 `verify` 的裸 `cargo` 与 IDE 后台 `rust-analyzer`；遇编译卡死、OOM 或多 worktree 冷编译慢时，先 `exdevai knowledgebase search rust` 再提示用户在 `~/.cargo/config.toml` 限制 `[build] jobs`、配 `sccache`、隔离 `rust-analyzer` 的 `target-dir`，并用 `lock = "gpu"` + `RUST_TEST_THREADS = "1"` 串行化 GPU 测试。
- 约束按项目自选：每个仓库在 `exdevai.toml` 显式勾选自身要受的规则（`[project].conventions`、`[guards].rules`、`[rules.<name>]` 目录范围、`[agents].check_size`），未勾选的不强加；TS npm 包用 `--preset ts-pkg`（含 `ts-pkg-verdaccio` 与三条原子规则，按需勾选 `ts-pkg-verdaccio-probe` 探测本地 Verdaccio），WebView / Web 应用用 `--preset ts`。
- 子命令用法见 `exdevai --help`，内置规则见 `exdevai rules list`。
