//! LIP 安装的排队与并发闸门。
//!
//! 下载中心有一个「同时下载」设置（`download.concurrency`，1~5）。内容安装同样吃这个
//! 上限：同一个版本目录上的安装必须串行（引擎的工作区锁也会拦，但排队比报错友好），
//! 不同版本目录之间按设置并行。
//!
//! 这里按内核实例调度，不落库：排队中的任务记录已经是 `installing`，界面上显示
//! 「排队中」，进程重启后由内容下载模块的中断恢复逻辑统一收尾。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;

use crate::services::lip_engine::{Cancel, LipError};

#[derive(Default)]
struct QueueState {
    /// 当前真正在执行的作业数。
    active: usize,
    /// 正在执行的作业占用的目标目录（同一个目录只允许一个作业）。
    dests: HashSet<String>,
}

/// Short-lived scheduling and cancellation state owned by one kernel.
#[derive(Default)]
pub(crate) struct LipJobs {
    state: Mutex<QueueState>,
    doorbell: Notify,
    jobs: Mutex<HashMap<String, Arc<Cancel>>>,
}

/// 一个已获得的执行许可；析构即释放，调用方保证作业结束（含失败 / 取消）时释放。
pub(crate) struct QueuePermit<'a> {
    queue: &'a LipJobs,
    dest: String,
}

impl Drop for QueuePermit<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.queue.state.lock() {
            state.active = state.active.saturating_sub(1);
            state.dests.remove(&self.dest);
        }
        self.queue.doorbell.notify_waiters();
    }
}

impl LipJobs {
    /// 登记一次安装作业，返回它的取消标记（同一作业重复登记会替换旧标记）。
    pub(crate) fn begin_job(&self, job: &str) -> Arc<Cancel> {
        let cancel = Arc::new(Cancel::new());
        if let Ok(mut jobs) = self.jobs.lock() {
            jobs.insert(job.to_string(), Arc::clone(&cancel));
        }
        cancel
    }

    /// 作业结束后撤销登记。只移除仍指向自己那个标记的条目，避免误删同名后续作业。
    pub(crate) fn finish_job(&self, job: &str, cancel: &Arc<Cancel>) {
        if let Ok(mut jobs) = self.jobs.lock() {
            if jobs.get(job).is_some_and(|current| Arc::ptr_eq(current, cancel)) {
                jobs.remove(job);
            }
        }
    }

    /// 请求取消作业；找不到（已完成 / 未开始）返回 `false`。
    pub(crate) fn cancel_job(&self, job: &str) -> bool {
        let cancel = self.jobs.lock().ok().and_then(|jobs| jobs.get(job).cloned());
        match cancel {
            Some(cancel) => {
                cancel.cancel();
                true
            }
            None => false,
        }
    }

    /// 申请执行许可：同一目录串行，当前内核受 `limit` 限制。
    ///
    /// `limit` 每次等待都重新求值，用户在下载中心改了「同时下载」后，正在排队的作业会
    /// 立刻按新上限放行。`waiting` 只在第一次真正进入等待时调用一次，用来把「排队中」
    /// 这个状态告诉界面——重复调用会刷屏进度事件。
    pub(crate) async fn acquire<F>(&self, dest: &str, limit: F, cancel: &Cancel, mut waiting: impl FnMut()) -> Result<QueuePermit<'_>, LipError>
    where
        F: Fn() -> usize,
    {
        let mut announced = false;
        loop {
            cancel.check()?;
            {
                let mut state = self.state.lock().map_err(|_| LipError::WorkspaceLocked)?;
                if state.active < limit().clamp(1, 5) && !state.dests.contains(dest) {
                    state.active += 1;
                    state.dests.insert(dest.to_string());
                    return Ok(QueuePermit { queue: self, dest: dest.to_string() });
                }
            }
            if !announced {
                announced = true;
                waiting();
            }
            // 等有人释放，或等上限被调大；定时兜底是为了读到新的设置值。
            tokio::select! {
                _ = self.doorbell.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(400)) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn queues_and_cancel_tokens_are_scoped_and_replacements_survive_old_cleanup() {
        let first = LipJobs::default();
        let other = LipJobs::default();
        let stale = first.begin_job("same-id");
        let current = first.begin_job("same-id");
        let isolated = other.begin_job("same-id");
        first.finish_job("same-id", &stale);
        let _held = first.acquire("same-path", || 1, &current, || {}).await.unwrap();
        let _separate = tokio::time::timeout(
            Duration::from_secs(1),
            other.acquire("same-path", || 1, &isolated, || {}),
        ).await.unwrap().unwrap();
        let waiting = first.acquire("same-path", || 1, &current, || {
            assert!(first.cancel_job("same-id"));
        });
        assert!(matches!(tokio::time::timeout(Duration::from_secs(2), waiting).await.unwrap(), Err(LipError::Cancelled)));
        assert!(!stale.is_cancelled());
        assert!(!isolated.is_cancelled());
        first.finish_job("same-id", &current);
        assert!(!first.cancel_job("same-id"));
    }

    #[tokio::test]
    async fn limits_global_and_serializes_same_dest() {
        let queue = Arc::new(LipJobs::default());
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for index in 0..4 {
            let queue = queue.clone();
            let running = running.clone();
            let peak = peak.clone();
            handles.push(tokio::spawn(async move {
                let cancel = Cancel::new();
                let dest = if index < 2 { "same" } else { "other" };
                let permit = queue.acquire(dest, || 2, &cancel, || {}).await.unwrap();
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(20)).await;
                running.fetch_sub(1, Ordering::SeqCst);
                drop(permit);
            }));
        }
        for handle in handles {
            handle.await.unwrap();
        }
        assert!(peak.load(Ordering::SeqCst) <= 2, "global limit exceeded");
        assert_eq!(running.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn cancelled_while_waiting_returns_cancel_error() {
        let queue = LipJobs::default();
        let held_cancel = Cancel::new();
        let _held = queue.acquire("only", || 1, &held_cancel, || {}).await.unwrap();
        let waiting = std::sync::Arc::new(Cancel::new());
        let buddy = waiting.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            buddy.cancel();
        });
        let result = queue.acquire("only", || 1, &waiting, || {}).await;
        assert!(matches!(result, Err(LipError::Cancelled)));
    }
}
