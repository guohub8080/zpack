//! 不随页面存亡的异步段。
//!
//! [`spawn`] 的任务跟着派发它的那一方结束：从页面上的钮里派发的，页面一换（比如派发后立刻
//! 切到处理台）就被收回，没做完的事——等引擎退出、等选择框关上——半路断掉。要活到自己结束的
//! 一律走 [`spawn_detached`]。

use nsh_core::prelude::*;

/// 起一段活到自己结束的任务：挂在没有主人的 owner 上，页面换了也不收回（界面没了它跟着
/// 执行器一起放掉）。信号照旧只能在界面线程上写——任务本身还是在执行器上被轮询
pub(crate) fn spawn_detached(future: impl Future<Output = ()> + 'static) {
    Owner::detached().run(|| {
        spawn(future);
    });
}
