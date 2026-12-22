//! 有界共享任务队列与分块缓冲回收池：zip 分块并行与并行 gzip 共用。
//!
//! 取代「每线程一条通道 + 取模轮转派单」——轮转把相邻的活钉给同一个线程，大小活 / 冷热块
//! 混排时慢活后面的在排队、别的线程闲着（队头阻塞）。这里所有线程从同一条队列抢单，
//! 谁空谁拿。容量有界：在飞的活数不随输入涨。
//!
//! 派单端句柄析构即作废队列（排着的活丢弃），工作线程不会空等。

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

/// 闲置缓冲的囤积上限（在飞的每个分块单子占两块缓冲，只有交回的才会进池）
const MAX_IDLE_BUFFERS: usize = 256;

/// 队列本体与两个唤醒铃：有活 → 叫醒等活的工作线程；有空位 → 叫醒等空位的派单端
struct Shared<T> {
    state: Mutex<QueueState<T>>,
    has_work: Condvar,
    has_room: Condvar,
}

struct QueueState<T> {
    items: VecDeque<T>,
    capacity: usize,
    /// 已关闭 / 作废：不再接活
    closed: bool,
}

/// 派单端句柄（主线程持有；析构即作废队列）
pub struct WorkQueue<T> {
    shared: Arc<Shared<T>>,
}

/// 工作端句柄（每个工作线程一个）
pub struct WorkerQueue<T> {
    shared: Arc<Shared<T>>,
}

/// 拿队列锁。锁只在入队 / 出队的几步之间持有、不跑用户代码：被毒化只可能是线程被杀，
/// 队列结构本身完好，照常往下用
fn locked<T>(shared: &Shared<T>) -> std::sync::MutexGuard<'_, QueueState<T>> {
    shared.state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<T> WorkQueue<T> {
    /// 容量至多算 1（传 0 也按 1 算）
    pub fn new(capacity: usize) -> Self {
        WorkQueue {
            shared: Arc::new(Shared {
                state: Mutex::new(QueueState {
                    items: VecDeque::new(),
                    capacity: capacity.max(1),
                    closed: false,
                }),
                has_work: Condvar::new(),
                has_room: Condvar::new(),
            }),
        }
    }

    /// 给工作线程的句柄
    pub fn worker_handle(&self) -> WorkerQueue<T> {
        WorkerQueue {
            shared: Arc::clone(&self.shared),
        }
    }

    /// 派一件活：队列满就等到有空位；队列已关闭 / 作废则丢弃
    pub fn push(&self, item: T) {
        let mut state = locked(&self.shared);
        while state.items.len() >= state.capacity && !state.closed {
            state = self
                .shared
                .has_room
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if state.closed {
            return; // item 随之丢弃
        }
        state.items.push_back(item);
        drop(state);
        self.shared.has_work.notify_one();
    }

    /// 不再接活：排着的活照常做完（收尾用——已派的活都要交回）
    pub fn close(&self) {
        let mut state = locked(&self.shared);
        state.closed = true;
        drop(state);
        self.shared.has_work.notify_all();
        self.shared.has_room.notify_all();
    }

    /// 作废：不再接活，排着的活丢弃（出错收工用）
    pub fn abort(&self) {
        let mut state = locked(&self.shared);
        state.closed = true;
        state.items.clear();
        drop(state);
        self.shared.has_work.notify_all();
        self.shared.has_room.notify_all();
    }
}

impl<T> Drop for WorkQueue<T> {
    fn drop(&mut self) {
        self.abort();
    }
}

impl<T> WorkerQueue<T> {
    /// 抢单：队列空就等活；队列关闭且已清空返回 `None`（线程收工）
    pub fn pop(&self) -> Option<T> {
        let mut state = locked(&self.shared);
        loop {
            if let Some(item) = state.items.pop_front() {
                drop(state);
                self.shared.has_room.notify_one();
                return Some(item);
            }
            if state.closed {
                return None;
            }
            state = self
                .shared
                .has_work
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// 分块缓冲的回收池：读取端取出、工作线程压完放回——128KB / 32KB 的缓冲来回用，
/// 不逐块重新分配、不逐块触发缺页
#[derive(Default)]
pub struct BufferPool {
    idle: Mutex<Vec<Vec<u8>>>,
}

impl BufferPool {
    /// 取一块 `len` 字节的缓冲。回收来的缓冲**不清零**：调用方必须把它整块写满再交出去
    pub fn take(&self, len: usize) -> Vec<u8> {
        let mut idle = self.locked_idle();
        match idle.pop() {
            Some(mut buffer) => {
                buffer.resize(len, 0);
                buffer
            }
            None => vec![0u8; len],
        }
    }

    /// 用完放回
    pub fn give(&self, buffer: Vec<u8>) {
        let mut idle = self.locked_idle();
        if idle.len() < MAX_IDLE_BUFFERS {
            idle.push(buffer);
        }
    }

    fn locked_idle(&self) -> std::sync::MutexGuard<'_, Vec<Vec<u8>>> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    /// 容量有界：满了 push 阻塞，取走一件才放得进；排队先入先出
    #[test]
    fn push_blocks_until_room() {
        let queue = WorkQueue::new(2);
        queue.push(1);
        queue.push(2);
        let (done_sender, done_receiver) = mpsc::channel();
        std::thread::scope(|scope| {
            let push_target = &queue;
            scope.spawn(move || {
                push_target.push(3); // 队列已满：阻塞
                let _ = done_sender.send(());
            });
            // 第三件进不来：没有线程取走
            assert!(
                done_receiver
                    .recv_timeout(std::time::Duration::from_millis(80))
                    .is_err(),
                "队列满时 push 不该返回"
            );
            let worker = queue.worker_handle();
            assert_eq!(worker.pop(), Some(1));
            done_receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            assert_eq!(worker.pop(), Some(2));
            assert_eq!(worker.pop(), Some(3));
        });
    }

    /// 关闭：排着的活照常做完才收工；作废：排着的活丢弃；派单端析构 = 作废
    #[test]
    fn close_drains_and_abort_discards() {
        let queue = WorkQueue::new(4);
        queue.push("a");
        queue.push("b");
        queue.close();
        queue.push("c"); // 已关闭：丢弃
        let worker = queue.worker_handle();
        assert_eq!(worker.pop(), Some("a"));
        assert_eq!(worker.pop(), Some("b"));
        assert_eq!(worker.pop(), None);

        let aborted = WorkQueue::new(4);
        aborted.push("x");
        aborted.abort();
        let aborted_worker = aborted.worker_handle();
        assert_eq!(aborted_worker.pop(), None);

        let dropped = WorkQueue::new(4);
        dropped.push("y");
        let dropped_worker = dropped.worker_handle();
        drop(dropped);
        assert_eq!(dropped_worker.pop(), None);
    }

    /// 等着活的工作线程被关闭 / 作废叫醒（不空等）
    #[test]
    fn waiting_workers_wake_on_close() {
        for abort_first in [false, true] {
            let queue: WorkQueue<u8> = WorkQueue::new(1);
            let worker = queue.worker_handle();
            let (result_sender, result_receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = result_sender.send(worker.pop());
            });
            // 让它真的等上（等没等上都一样：关闭之后 pop 只会返回 None）
            std::thread::sleep(std::time::Duration::from_millis(50));
            if abort_first {
                queue.abort();
            } else {
                queue.close();
            }
            assert_eq!(
                result_receiver
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap(),
                None,
                "关闭 / 作废之后等工作线程必须醒来收工"
            );
        }
    }

    /// 缓冲池：取出的长度对、放回的能再用；超过上限的不再囤
    #[test]
    fn buffer_pool_reuses_buffers() {
        let pool = BufferPool::default();
        let first = pool.take(1_000);
        assert_eq!(first.len(), 1_000);
        pool.give(first);
        let again = pool.take(2_000); // 不够长：扩出来
        assert_eq!(again.len(), 2_000);
        pool.give(again);
        let shrunk = pool.take(500); // 比需要的长：截短
        assert_eq!(shrunk.len(), 500);
        for idx in 0..MAX_IDLE_BUFFERS + 10 {
            pool.give(Vec::from([idx as u8; 3]));
        }
        let idle = pool.locked_idle();
        assert_eq!(idle.len(), MAX_IDLE_BUFFERS);
    }
}
