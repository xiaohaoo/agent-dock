use crate::domain::{CommandError, ErrorCode};
use std::sync::Arc;
use tokio::sync::Semaphore;

pub(crate) struct TaskScheduler {
    work_queue: Arc<Semaphore>,
    control_queue: Arc<Semaphore>,
}

impl Default for TaskScheduler {
    fn default() -> Self {
        Self {
            work_queue: Arc::new(Semaphore::new(8)),
            control_queue: Arc::new(Semaphore::new(4)),
        }
    }
}

impl TaskScheduler {
    pub(crate) async fn execute<T: Send + 'static>(
        &self,
        action: impl FnOnce() -> Result<T, CommandError> + Send + 'static,
    ) -> Result<T, CommandError> {
        Self::execute_on_queue(self.work_queue.clone(), false, action).await
    }

    /// 仅用于短状态查询和取消登记，不能把扫描、网络或发布放入此通道。
    pub(crate) async fn execute_control<T: Send + 'static>(
        &self,
        action: impl FnOnce() -> Result<T, CommandError> + Send + 'static,
    ) -> Result<T, CommandError> {
        Self::execute_on_queue(self.control_queue.clone(), true, action).await
    }

    async fn execute_on_queue<T: Send + 'static>(
        queue: Arc<Semaphore>,
        is_control: bool,
        action: impl FnOnce() -> Result<T, CommandError> + Send + 'static,
    ) -> Result<T, CommandError> {
        let permit = queue.try_acquire_owned().map_err(|_| {
            CommandError::new(
                ErrorCode::LockBusy,
                if is_control {
                    "任务控制通道繁忙，请稍后重试查询或取消"
                } else {
                    "后台任务队列已满，请稍后重试"
                },
            )
        })?;
        // 许可属于实际工作寿命；调用future中断不能使仍运行的阻塞任务失去容量约束。
        tauri::async_runtime::spawn_blocking(move || {
            let _permit = permit;
            action()
        })
        .await
        .map_err(|_| CommandError::internal("后台任务意外中断"))?
    }
}

#[cfg(test)]
mod tests;
