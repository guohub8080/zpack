//! `zpack skill`：输出/安装 Agent 技能文档（`cli/skill.go` 的移植）。
//!
//! - `zpack skill` → 文档打到 stdout
//! - `zpack skill --install` → 探测本机 agent 技能根目录，全部安装
//! - `zpack skill --install <路径>` → 安装到指定技能根目录（`<路径>/zpack/SKILL.md`）
//!
//! 文档经 `include_str!` 内嵌于二进制——文档与版本永不漂移。

use crate::contract::Outcome;
use crate::contract::gopath;
use crate::contract::json::Json;

/// 技能文档全文（与 `zpack skill` 的 stdout 逐字节一致——编译期内嵌）
const SKILL_DOCUMENT: &str = include_str!("skill.md");

/// 技能文件夹名（技能根目录下以此名建文件夹，SKILL.md 放里面）
const SKILL_DIR_NAME: &str = "zpack";

/// 安装文件名
const SKILL_FILE_NAME: &str = "SKILL.md";

/// `skill` 命令入口
pub fn run(command_args: &[String]) -> Outcome {
    let mut install_mode = false;
    let mut install_path = String::new();
    let mut arg_idx = 0;
    while arg_idx < command_args.len() {
        if command_args[arg_idx] == "--install" {
            install_mode = true;
            // 后随非旗标参数 = 显式技能根目录；无后随值 = 探测模式
            if arg_idx + 1 < command_args.len() && !command_args[arg_idx + 1].starts_with('-') {
                install_path = command_args[arg_idx + 1].clone();
                arg_idx += 1;
            }
        }
        arg_idx += 1;
    }
    if !install_mode {
        return Outcome::text(SKILL_DOCUMENT);
    }

    let skill_roots: Vec<String> = if !install_path.is_empty() {
        vec![install_path]
    } else {
        probe_skill_roots()
    };
    if skill_roots.is_empty() {
        return Outcome::error(
            "未发现 agent 技能目录；用 zpack skill --install <路径> 指定（如 ~/.claude/skills 或 ~/.agents/skills）",
        );
    }

    let mut installed: Vec<Json> = Vec::new();
    for root in &skill_roots {
        let target_dir = gopath::join(&[root, SKILL_DIR_NAME]);
        if let Err(mkdir_err) = gopath::mkdir_all(&target_dir, 0o755) {
            return Outcome::error(format!("无法创建技能目录: {mkdir_err}"));
        }
        let target_file = gopath::join(&[&target_dir, SKILL_FILE_NAME]);
        // 落盘内容与 `zpack skill` 的 stdout 逐字节一致（尾部补换行——POSIX 文本文件标准结尾）
        let document_bytes = format!("{SKILL_DOCUMENT}\n").into_bytes();
        if let Err(write_err) = gopath::write_file(&target_file, &document_bytes, 0o644) {
            return Outcome::error(format!("无法写入技能文件: {write_err}"));
        }
        installed.push(Json::str(gopath::abs(&target_file).unwrap_or_default()));
    }
    Outcome::success_json(&Json::object(vec![
        ("skill", Json::str(SKILL_DIR_NAME)),
        ("installed", Json::Array(installed)),
        ("size_bytes", Json::Int(SKILL_DOCUMENT.len() as i64)),
    ]))
}

/// 探测本机 agent 技能根目录：家目录级（不存在则跳过——不代用户决定装哪家）
/// + 当前项目级（仅当目录已存在）
fn probe_skill_roots() -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(home) = gopath::user_home_dir() {
        candidates.push(gopath::join(&[&home, ".claude", "skills"]));
        candidates.push(gopath::join(&[&home, ".agents", "skills"]));
    }
    candidates.push(gopath::join(&[".claude", "skills"]));
    candidates.push(gopath::join(&[".agents", "skills"]));
    candidates
        .into_iter()
        .filter(|root| std::fs::metadata(root).is_ok_and(|info| info.is_dir()))
        .collect()
}
