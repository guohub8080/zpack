//! `direct` 任务怎么跑：人类 2026-12-29 定案——**不自绘进度窗**。
//!
//! 按输入总大小分流（[`route_for`]）：不超过 100 MB 的在后台静默直跑、什么都不弹；超过就把同一页交给桌面版
//! （它自带进度界面）。静默直跑失败（加密包要密码、目标只读、引擎起不来…）也交给桌面版对应页面：用户在那里
//! 看得到原因、能重试；失败留下的半成品输出先删掉，桌面版重做时拿到的还是干净的同名文件。
//! 引擎经 `rust-gui-engine` 的 `Tasks` 起停（无控制台窗口、Job Object 收尸）。

use std::sync::Arc;

use zpack_gui_engine::engine::Tasks;

use zpack_explorer_core::job::HostJob;
use zpack_explorer_core::outputs::{prepare_arguments, PreparedInvocation};
use zpack_explorer_core::paths::ENV_DRY_RUN;
use zpack_explorer_core::sizing::{human_size, input_bytes, route_for, silent_limit, DirectRoute};

use crate::cli::{EXIT_JOB_FAILED, EXIT_OK};

/// 把同一页交给桌面版（大文件 / 失败时走这里）
pub type OpenInApp = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// 一次 `direct` 执行的输入
pub struct DirectRun {
    pub job: HostJob,
    pub dry_run: bool,
    pub open_in_app: OpenInApp,
}

/// 跑一个 `direct` 任务，返回宿主退出码
pub fn run_direct_job(run: DirectRun) -> i32 {
    let job = run.job;
    let Some(cli_args) = job.cli_args.clone().filter(|arguments| !arguments.is_empty()) else {
        // 没给参数的 direct 任务按 gui 处理
        return hand_off(&run.open_in_app, &crate::report).map_or(EXIT_JOB_FAILED, |()| EXIT_OK);
    };
    let prepared = prepare_arguments(&cli_args, &job.paths);
    let input = input_bytes(&job.paths);
    let limit = silent_limit();
    let route = route_for(input, limit);
    if run.dry_run || std::env::var_os(ENV_DRY_RUN).is_some() {
        println!(
            "{}",
            serde_json::to_string(&serde_json::json!({
                "mode": "direct",
                "title": job.title,
                "page_id": job.page_id,
                "route": route.as_str(),
                "input_bytes": input,
                "input_human": human_size(input),
                "silent_limit_bytes": limit,
                "arguments": prepared.arguments,
                "working_directory": prepared.working_directory,
                "partial_output": prepared.partial_output,
                "paths": job.paths,
            }))
            .unwrap_or_default()
        );
        return EXIT_OK;
    }
    match route {
        // 交给桌面版不算失败：活儿在桌面版里接着干
        DirectRoute::DesktopGui => hand_off(&run.open_in_app, &crate::report).map_or(EXIT_JOB_FAILED, |()| EXIT_OK),
        DirectRoute::Silent => run_silently(&job, &prepared, &run.open_in_app),
    }
}

/// 后台静默直跑：成功什么都不说；失败删掉半成品、交给桌面版
fn run_silently(job: &HostJob, prepared: &PreparedInvocation, open_in_app: &OpenInApp) -> i32 {
    let tasks = Tasks::new();
    let task_id = format!("explorer-{}", std::process::id());
    let started = tasks.start(&task_id, &prepared.arguments, prepared.working_directory.as_deref(), Arc::new(|_event| {}));
    match started {
        Ok(task) => {
            let reply = task.wait();
            if reply.is_ok() {
                return EXIT_OK;
            }
            eprintln!("✗ {}失败：{}", job.title, reply.error_info.as_deref().unwrap_or("命令执行失败"));
        }
        Err(error) => eprintln!("✗ 启动 zpack 失败：{error}"),
    }
    discard_partial_output(prepared);
    // 移交本身再失败也只是把原因告诉用户：这次直跑已经失败了，退出码不变
    let _ = hand_off(open_in_app, &crate::report);
    EXIT_JOB_FAILED
}

/// 删掉这次会产生的输出文件（失败留下的半成品没有用；桌面版重做时要拿回干净的同名文件）
fn discard_partial_output(prepared: &PreparedInvocation) {
    if let Some(partial) = &prepared.partial_output {
        let _ = std::fs::remove_file(partial);
    }
}

/// 交给桌面版；交不出去就把原因经 `report` 告诉用户（`report` 由调用方给：正式运行弹窗 + stderr，测试里给空函数）
fn hand_off(open_in_app: &OpenInApp, report: &dyn Fn(&str)) -> Result<(), String> {
    let outcome = open_in_app();
    if let Err(error) = &outcome {
        report(error);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use zpack_explorer_core::outputs::PreparedInvocation;
    use std::sync::Mutex;

    #[test]
    fn a_failed_run_discards_its_partial_output_but_nothing_else() {
        let scratch = tempfile::tempdir().expect("临时目录");
        let partial = scratch.path().join("照片 2.zip");
        std::fs::write(&partial, b"half").expect("写半成品");
        let neighbour = scratch.path().join("照片.zip");
        std::fs::write(&neighbour, b"full").expect("写邻居");
        let prepared = PreparedInvocation {
            arguments: Vec::new(),
            working_directory: None,
            partial_output: Some(partial.to_string_lossy().into_owned()),
        };
        discard_partial_output(&prepared);
        assert!(!partial.exists(), "半成品应删掉");
        assert!(neighbour.is_file(), "别的文件不能动");
        let without_output = PreparedInvocation { partial_output: None, ..prepared };
        discard_partial_output(&without_output);
    }

    #[test]
    fn a_hand_off_that_fails_reports_the_reason_once() {
        let failing: OpenInApp = Arc::new(|| Err("未找到桌面版".to_owned()));
        let working: OpenInApp = Arc::new(|| Ok(()));
        let reported: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let report = |message: &str| reported.lock().unwrap().push(message.to_owned());
        assert_eq!(hand_off(&failing, &report), Err("未找到桌面版".to_owned()));
        assert_eq!(*reported.lock().unwrap(), vec!["未找到桌面版".to_owned()]);
        assert_eq!(hand_off(&working, &report), Ok(()));
        assert_eq!(reported.lock().unwrap().len(), 1, "成功时不该报任何东西");
    }
}
