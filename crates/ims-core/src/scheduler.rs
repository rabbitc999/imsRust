//! 轻量调度：日志归档、过期会话清理与出站补投的周期触发。
//!
//! 不引入重型调度框架，只在后台按固定间隔依次执行已注册任务，单项失败不影响下一轮。

use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use tracing::warn;

/// 可执行后台任务。
#[async_trait::async_trait]
pub trait ScheduledTask: Send + Sync {
    /// 任务中文名，仅用于日志。
    fn name(&self) -> &'static str;
    /// 执行一次任务。
    async fn run(&self) -> Result<(), String>;
}

/// 轻量调度器，后台常驻任务。
pub struct Scheduler {
    tasks: Vec<Arc<dyn ScheduledTask>>,
    interval: Duration,
}

/// 调度器实现：按固定间隔串行执行已注册任务。
impl Scheduler {
/// 构造调度器，指定轮次间隔。
    pub fn new(interval: Duration) -> Self {
        Self { tasks: Vec::new(), interval }
    }

    /// 注册一个周期任务。
    pub fn register(&mut self, task: Arc<dyn ScheduledTask>) {
        self.tasks.push(task);
    }

    /// 启动后台循环；返回的句柄可用于优雅关闭。
    pub fn spawn(self) -> JoinHandle<()> {
        tokio::spawn(async move {
            // ---- 错过多个 tick 时直接跳过，避免补跑堆积 ----
            let mut ticker = tokio::time::interval(self.interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                // ---- 单项任务失败只告警，不阻断后续任务 ----
                for task in &self.tasks {
                    if let Err(err) = task.run().await {
                        warn!("[ims] 后台任务「{}」执行失败：{}", task.name(), ims_common::util::redact(&err));
                    }
                }
            }
        })
    }
}
