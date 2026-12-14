//! 任务：处理台上的一条条 zpack 子进程。
//!
//! 这里只管登记与收事件——起进程、读输出在 [`crate::engine`]。引擎的事件从读输出的线程上发来，
//! 而信号只能在界面线程上写：每个任务一条 tokio 通道，读线程往里塞，界面线程上守着出口的任务
//! 逐条落到看板上（任务在执行器的上下文里被轮询，通道在那里等得住）。收尾的两段不随页面存亡
//! （[`spawn_detached`]）：派发任务的页面一换，跟页面走的任务就被收回，引擎会被半路丢下。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use nsh_core::prelude::*;
use nsh_longbridge::{ToastKind, toast};

use crate::background::spawn_detached;
use crate::engine::{self, Event, Reply};
use crate::format::human_duration;
use crate::nav::{self, Page, Route};
use crate::settings::DonePolicy;

/// 引擎登记表：按定位规则找 zpack
static ENGINE: LazyLock<engine::Tasks> = LazyLock::new(engine::Tasks::new);

/// 任务 ID 的序号：每起一条任务加一（重启后从头数——看板不跨启动）
static NEXT_TASK_ID: AtomicU64 = AtomicU64::new(1);

/// 失败提示里原因最多带这么多字
const TOAST_REASON_CHARS: usize = 120;

/// 分卷文件名的后缀长这个样：`.001`
const VOLUME_SUFFIX_LENGTH: usize = 4;

/// 任务刚起、引擎还没报进度时的明细
const DETAIL_STARTING: &str = "启动中…";

/// 问引擎版本时任务登记表里的 ID 前缀（每问一次一个新 ID）
const VERSION_TASK_PREFIX: &str = "version-";

/// 问引擎版本的旗标
const VERSION_FLAG: &str = "--version";

/// 短命令在任务登记表里的 ID 前缀（每跑一条一个新 ID）
const BRIEF_TASK_PREFIX: &str = "brief-";

/// 等引擎的那一段半路断了（极罕见）时，短命令的原因
const BRIEF_LOST: &str = "引擎的这条命令没有跑完，请重试";

/// 还没问到时先显示这个
const VERSION_PENDING: &str = "查询中…";

/// 引擎起不来、或没回话
const VERSION_UNAVAILABLE: &str = "不可用";

/// 等引擎退出的那一段半路断了（极罕见）时卡片上的话
const LOST_TASK: &str = "引擎的任务没有收尾，请重试";

/// 引擎根本找不到时的提示（应用包不完整，或开发期还没构建）：设置页里有引擎位置与说明
const ENGINE_MISSING_TOAST: &str = "未找到 zpack 引擎——请到「设置」查看引擎位置";

/// 引擎根本不在时页面上的一句短话
const ENGINE_MISSING: &str = "未找到 zpack 引擎";

/// 一条任务的状态
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TaskState {
    /// 子进程还在跑
    Running,
    /// 成功
    Done,
    /// 引擎报了错
    Failed,
    /// 用户主动取消——不算失败：不弹失败提示，卡片用中性样式
    Cancelled,
}

/// 看板上的一条任务
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TaskInfo {
    /// 任务 ID（取消时点名）
    pub id: String,
    /// 列表标题（如 `项目备份.zip`）
    pub title: String,
    /// 动作名（压缩 / 解密 / 转换 / 刻录）——收尾文案按它组句
    pub verb: String,
    pub state: TaskState,
    /// 0–100；没有总量的进度沿用上一次的
    pub percent: Option<f32>,
    /// 进度明细（速度 / 文件数 / 剩余）
    pub detail: String,
    /// 完成摘要或失败原因
    pub result: Option<String>,
    /// 「打开文件夹」的目标目录
    pub folder: Option<String>,
    /// 主产物（压缩 = 归档路径 / 解压 = 输出目录）；「显示」钮精确选中它
    pub product: Option<String>,
}

/// 看板：新的在前
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Board {
    pub tasks: Vec<TaskInfo>,
}

/// 看板
pub(crate) fn board() -> Signal<Board> {
    global::<Board>()
}

/// 起一条任务要知道的事
pub(crate) struct TaskSpec {
    /// 列表标题
    pub title: String,
    /// 动作名
    pub verb: &'static str,
    /// 给引擎的参数（不含程序名）
    pub args: Vec<String>,
    /// 引擎的工作目录。不给就沿用壳的当前目录（从程序坞启动时是 `/`）——依赖「当前目录」的
    /// 命令（不留 `--output` 的智能解压）必须给，页面一律传绝对路径
    pub working_dir: Option<PathBuf>,
    /// 「打开文件夹」的目标目录
    pub folder: Option<String>,
    /// 主产物；成功了以引擎的信封为准（分卷时是 `.001`，原档已被引擎换掉）
    pub product: Option<String>,
    /// 取消后要清掉的半成品：归档本体，与它可能已经切成的分卷
    pub partial_archive: Option<PathBuf>,
    /// 成功后从信封里读出产物与摘要
    pub summarize: fn(&Reply, &mut TaskInfo),
}

/// 收尾时要带着的几样：任务 ID、起跑时刻、完成后动作（派发时的快照——中途改设置不影响在飞任务）
struct Ending {
    task_id: String,
    started: Instant,
    open_after: DonePolicy,
    partial_archive: Option<PathBuf>,
    summarize: fn(&Reply, &mut TaskInfo),
}

/// 引擎在哪（设置页用）；找不到是 None
pub(crate) fn engine_path() -> Option<PathBuf> {
    ENGINE.engine_path()
}

/// 引擎版本（设置页）：问过没有、问到了什么
#[derive(Clone, Default, PartialEq)]
struct EngineVersion {
    asked: bool,
    text: Option<String>,
}

/// 引擎版本（读了就跟着变）。第一次有人读时去问引擎一次，问到之前是「查询中…」
pub(crate) fn engine_version_text() -> Memo<String> {
    let version = global::<EngineVersion>();
    if version.with_untracked(|version| !version.asked) {
        version.update(|version| version.asked = true);
        spawn_detached(async move {
            let probed = blocking(engine_version_probe)
                .await
                .unwrap_or_else(|_| VERSION_UNAVAILABLE.to_owned());
            version.update(|version| version.text = Some(probed));
        });
    }
    computed(move || {
        version
            .with(|version| version.text.clone())
            .unwrap_or_else(|| VERSION_PENDING.to_owned())
    })
}

/// 问引擎的版本（阻塞——放到阻塞线程上跑）：`zpack --version` 的头一行；
/// 起不来、没回话都算不可用
fn engine_version_probe() -> String {
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let task_id = format!(
        "{VERSION_TASK_PREFIX}{}",
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    );
    let sink: engine::Sink = Arc::new(|_| {});
    ENGINE
        .start(&task_id, &[VERSION_FLAG.to_owned()], None, sink)
        .ok()
        .and_then(|task| task.wait().stdout)
        .and_then(|stdout| stdout.lines().next().map(str::to_owned))
        .filter(|line| !line.is_empty())
        .unwrap_or_else(|| VERSION_UNAVAILABLE.to_owned())
}

/// 跑一条短命令到结束（页面体检、工具箱页用：不进看板、没有进度），结果交给 `done`。
/// 引擎起不来时 `done` 收到的是原因。等的那一段不随页面存亡——派发之后换了页，结果照样
/// 回来（是不是还认这份结果由调用方核对）。只能在界面线程上调
pub(crate) fn run_brief(
    args: Vec<String>,
    input: Option<Vec<u8>>,
    done: impl FnOnce(Result<Reply, String>) + 'static,
) {
    let task_id = format!(
        "{BRIEF_TASK_PREFIX}{}",
        NEXT_TASK_ID.fetch_add(1, Ordering::Relaxed)
    );
    spawn_detached(async move {
        let outcome = blocking(move || ENGINE.run(&task_id, &args, input))
            .await
            .unwrap_or_else(|_| Err(BRIEF_LOST.to_owned()));
        done(outcome);
    });
}

/// 命令没跑起来的原因，给页面看：引擎根本不在时只说这一句（设置页里有它的位置与说明），
/// 别的（在但起不来）照搬
pub(crate) fn spawn_failure(reason: &str) -> String {
    if ENGINE.engine_path().is_none() {
        ENGINE_MISSING.to_owned()
    } else {
        reason.to_owned()
    }
}

/// 开发辅助的开关：`ZPACK_GUI_DEMO_TASKS=1` 时看板上预填四种状态的任务卡
const DEMO_TASKS_ENV: &str = "ZPACK_GUI_DEMO_TASKS";

/// 开发辅助：`ZPACK_GUI_DEMO_TASKS=1` 时预填四种状态的任务卡（截图核对用）。这些卡背后没有
/// 引擎——那张「取消」钮点了没有反应；不设这个变量时什么都不做
pub(crate) fn seed_demo_tasks() {
    if std::env::var(DEMO_TASKS_ENV).as_deref() != Ok("1") {
        return;
    }
    let task = |title: &str,
                state: TaskState,
                percent: Option<f32>,
                detail: &str,
                result: Option<&str>| {
        TaskInfo {
            id: format!("demo-{title}"),
            title: title.to_owned(),
            verb: "压缩".to_owned(),
            state,
            percent,
            detail: detail.to_owned(),
            result: result.map(str::to_owned),
            folder: None,
            product: None,
        }
    };
    board().update(|board| {
        board.tasks = vec![
            task(
                "项目备份.zip",
                TaskState::Running,
                Some(68.4),
                "1.2GB/1.8GB · 210MB/s · 3/48 文件 · 剩余 12秒",
                None,
            ),
            task("假期照片整理.zip", TaskState::Running, None, "压缩中", None),
            TaskInfo {
                product: Some("/tmp/demo/季度报表.zip".to_owned()),
                folder: Some("/tmp/demo".to_owned()),
                ..task(
                    "季度报表.zip",
                    TaskState::Done,
                    Some(100.0),
                    "",
                    Some("12 个文件 · 3MB · 6秒"),
                )
            },
            task(
                "视频合集.zip",
                TaskState::Failed,
                None,
                "",
                Some("输入路径不存在：/Users/demo/Movies/已挪走的目录"),
            ),
            task("设计稿.zip", TaskState::Cancelled, None, "", Some("已取消")),
        ];
    });
}

/// 起一条任务并交给处理台：登记、切到处理台、起监听。引擎起不来时返回原因，页面拿去提示
/// （起不来就什么都不登记）。只能在界面线程上调
pub(crate) fn launch(spec: TaskSpec, open_after: DonePolicy) -> Result<(), String> {
    let task_id = format!("task-{}", NEXT_TASK_ID.fetch_add(1, Ordering::Relaxed));
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<Event>();
    let sink: engine::Sink = Arc::new(move |event| {
        // 界面那头已经不在了（应用在退）就丢：没人看的进度不必留
        let _ = sender.send(event);
    });
    let task = ENGINE
        .start(&task_id, &spec.args, spec.working_dir.as_deref(), sink)
        .map_err(|reason| {
            if ENGINE.engine_path().is_none() {
                ENGINE_MISSING_TOAST.to_owned()
            } else {
                format!("起不了引擎：{reason}")
            }
        })?;
    board().update(|board| {
        board.tasks.insert(
            0,
            TaskInfo {
                id: task_id.clone(),
                title: spec.title,
                verb: spec.verb.to_owned(),
                state: TaskState::Running,
                percent: None,
                detail: DETAIL_STARTING.to_owned(),
                result: None,
                folder: spec.folder,
                product: spec.product,
            },
        )
    });
    nav::route().set(Route(Page::Tasks));

    let ending = Arc::new(Ending {
        task_id,
        started: Instant::now(),
        open_after,
        partial_archive: spec.partial_archive,
        summarize: spec.summarize,
    });
    // 边跑边收日志与进度；引擎退出时读输出的一方把 done 也送过来
    let pump_ending = Arc::clone(&ending);
    spawn_detached(async move {
        let mut receiver = receiver;
        while let Some(event) = receiver.recv().await {
            apply(&pump_ending, event);
        }
    });
    // 等引擎退出（阻塞线程上等）：通道送不到的那一份结果也从这里落地
    spawn_detached(async move {
        match blocking(move || task.wait()).await {
            Ok(reply) => finish(&ending, &reply),
            // 不能让卡片永远停在「启动中…」
            Err(_) => settle(&ending, |task| {
                task.detail.clear();
                task.state = TaskState::Failed;
                task.result = Some(LOST_TASK.to_owned());
            }),
        }
    });
    Ok(())
}

/// 一条事件落到看板上
fn apply(ending: &Ending, event: Event) {
    match event {
        Event::Log { .. } => {}
        Event::Progress(progress) => board().update(|board| {
            if let Some(task) = board
                .tasks
                .iter_mut()
                .find(|task| task.id == ending.task_id)
            {
                task.percent = progress
                    .percent
                    .map(|percent| percent as f32)
                    .or(task.percent);
                task.detail = progress.detail;
            }
        }),
        Event::Done(reply) => finish(ending, &reply),
    }
}

/// 引擎退出了：按信封落终态，再做最后一跳（见 [`settle`]）
fn finish(ending: &Ending, reply: &Reply) {
    let elapsed = ending.started.elapsed().as_secs_f64();
    settle(ending, |task| {
        task.detail.clear();
        task.state =
            if reply.cancelled {
                TaskState::Cancelled
            } else if reply.is_ok() {
                task.percent = Some(100.0);
                (ending.summarize)(reply, task);
                if task.result.is_none() {
                    task.result = Some(format!("{} · {}", task.verb, human_duration(elapsed)));
                }
                TaskState::Done
            } else {
                task.result =
                    Some(reply.error_info.clone().unwrap_or_else(|| {
                        format!("{}失败（exit {}）", task.verb, reply.exit_code)
                    }));
                TaskState::Failed
            };
    });
}

/// 落终态：仍在运行的才按 `decide` 改这一张卡，随后做最后一跳——取消的清半成品、成功的按
/// 完成后动作、失败的弹提示（用户在别的页时处理台里的失败不可见，失败绝不可「无事发生过」）。
/// 用户先按了取消的，卡片已经是取消态：引擎这时才退出，补的那一刀照做
fn settle(ending: &Ending, decide: impl FnOnce(&mut TaskInfo)) {
    let before = board().with_untracked(|board| {
        board
            .tasks
            .iter()
            .find(|task| task.id == ending.task_id)
            .map(|task| task.state)
    });
    match before {
        Some(TaskState::Running) => {}
        Some(TaskState::Cancelled) => return remove_partial(ending),
        // 已经落过终态（通道里那一份先到，最后一跳做过）：不重复
        Some(TaskState::Done | TaskState::Failed) => return,
        // 卡片被清掉了
        None => return,
    }
    board().update(|board| {
        if let Some(task) = board
            .tasks
            .iter_mut()
            .find(|task| task.id == ending.task_id)
        {
            decide(task);
        }
    });
    let Some(task) = board().with_untracked(|board| {
        board
            .tasks
            .iter()
            .find(|task| task.id == ending.task_id)
            .cloned()
    }) else {
        return;
    };
    match task.state {
        TaskState::Running => {}
        TaskState::Done => {
            if ending.open_after == DonePolicy::OpenFolder
                && let Some(folder) = task.folder
            {
                spawn_detached(async move {
                    let _ = open_path(PathBuf::from(folder)).await;
                });
            }
        }
        TaskState::Failed => {
            let mut shown = task.result.unwrap_or_default().trim().to_owned();
            if shown.chars().count() > TOAST_REASON_CHARS {
                shown = shown.chars().take(TOAST_REASON_CHARS).collect::<String>() + "…";
            }
            toast(format!("{} 失败：{shown}", task.title))
                .kind(ToastKind::Error)
                .show();
        }
        TaskState::Cancelled => remove_partial(ending),
    }
}

/// 清掉取消后的半成品。引擎的契约是中途失败自删、取消也自删；这里补一刀，兜住被直接结束的
/// 那种
fn remove_partial(ending: &Ending) {
    if let Some(archive) = ending.partial_archive.clone() {
        spawn_detached(async move {
            let _ = blocking(move || remove_archive_and_volumes(&archive)).await;
        });
    }
}

/// 删归档及其分卷（`out.zip`、`out.zip.001`…）——取消压缩时清半成品；分卷进行到一半时原档
/// 可能已删、分卷可能只写了一部分，两种形态都要清
fn remove_archive_and_volumes(archive: &Path) {
    let _ = std::fs::remove_file(archive);
    let (Some(parent), Some(stem)) = (archive.parent(), archive.file_name()) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        if is_volume_of(&entry.file_name(), stem) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// `name` 是不是 `stem` 的一卷分卷（`out.zip.001`）
fn is_volume_of(name: &std::ffi::OsStr, stem: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let Some(stem) = stem.to_str() else {
        return false;
    };
    name.strip_prefix(stem).is_some_and(|tail| {
        tail.len() == VOLUME_SUFFIX_LENGTH
            && tail.starts_with('.')
            && tail[1..].bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// 请求取消：给引擎发信号，卡片立刻转成取消态。任务不在（没起过或已经结束）什么也不做
pub(crate) fn cancel(task_id: &str) {
    if !ENGINE.cancel(task_id) {
        return;
    }
    board().update(|board| {
        if let Some(task) = board.tasks.iter_mut().find(|task| task.id == task_id)
            && task.state == TaskState::Running
        {
            task.state = TaskState::Cancelled;
            task.result = Some("已取消".to_owned());
            task.detail.clear();
        }
    });
}

/// 应用退出：在跑的任务都请求取消（不给引擎发信号它们会接着跑）。引擎收到信号后自己收尾，
/// 这里不等它们
pub(crate) fn cancel_all() {
    ENGINE.cancel_all();
}

/// 等引擎登记表清空（每个任务都收了尾）最多 `limit` 这么久；清空了返回 true
#[cfg(test)]
pub(crate) fn wait_for_engine_idle(limit: std::time::Duration) -> bool {
    ENGINE.wait_until_idle(limit)
}

/// 清掉已结束的任务
pub(crate) fn clear_finished() {
    board().update(|board| board.tasks.retain(|task| task.state == TaskState::Running));
}

/// 在跑的任务数（读了就跟着变）
pub(crate) fn running_count() -> Memo<usize> {
    counted(|state| state == TaskState::Running)
}

/// 已结束的任务数（读了就跟着变）
pub(crate) fn finished_count() -> Memo<usize> {
    counted(|state| state != TaskState::Running)
}

/// 看板上状态合乎 `wanted` 的任务数（读了就跟着变）
fn counted(wanted: fn(TaskState) -> bool) -> Memo<usize> {
    computed(move || {
        board().with(|board| board.tasks.iter().filter(|task| wanted(task.state)).count())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// 一个用例一个草稿目录
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT_ID: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "zpack-tasks-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("建目录");
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 归档本体与三位的分卷都清掉；别的文件（位数不对的、同名的备份、别的归档的分卷）不动
    #[test]
    fn removal_takes_the_archive_and_its_volumes_only() {
        let scratch = Scratch::new();
        for name in [
            "out.zip",
            "out.zip.001",
            "out.zip.012",
            "out.zip.1",
            "out.zip.bak",
            "other.zip.001",
        ] {
            std::fs::write(scratch.0.join(name), b"x").expect("写文件");
        }
        remove_archive_and_volumes(&scratch.0.join("out.zip"));
        let mut left: Vec<String> = std::fs::read_dir(&scratch.0)
            .expect("读目录")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, vec!["other.zip.001", "out.zip.1", "out.zip.bak"]);
    }

    /// 归档本来就不在（引擎自己删过了）、目录读不了：不出事
    #[test]
    fn removal_of_a_missing_archive_is_quiet() {
        let scratch = Scratch::new();
        remove_archive_and_volumes(&scratch.0.join("never.zip"));
        remove_archive_and_volumes(Path::new("/nonexistent-zpack-probe/dir/a.zip"));
    }
}
