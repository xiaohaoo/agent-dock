use crate::{
    domain::{CommandError, routing_log::RoutingLogEvent},
    repository::Database,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, Notify, mpsc, oneshot, watch};
use uuid::Uuid;

const QUEUE_CAPACITY: usize = 1024;
const MAX_BATCH_SIZE: usize = 100;
const BATCH_WAIT: Duration = Duration::from_millis(250);
const ADMISSION_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct LogTicket {
    probe_guard: Option<super::routing_runtime::CircuitProbeGuard>,
    failures: Arc<AtomicU64>,
    pending: Arc<AtomicU64>,
    incomplete: Arc<AtomicBool>,
    admitted: bool,
    completed: bool,
}

impl LogTicket {
    pub fn hold_probe(&mut self, guard: super::routing_runtime::CircuitProbeGuard) {
        self.probe_guard = Some(guard);
    }
    fn admit(&mut self) {
        self.admitted = true;
        self.pending.fetch_add(1, Ordering::Relaxed);
    }
    fn complete(&mut self, success: bool) {
        if success {
            self.completed = true;
        }
        if self.admitted {
            self.pending.fetch_sub(1, Ordering::Relaxed);
            self.admitted = false;
        }
    }
}
impl Drop for LogTicket {
    fn drop(&mut self) {
        if !self.completed {
            self.failures.fetch_add(1, Ordering::Relaxed);
            self.incomplete.store(true, Ordering::Relaxed);
        }
        if self.admitted {
            self.pending.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

struct QueuedLog {
    event: RoutingLogEvent,
    acknowledgement: oneshot::Sender<bool>,
    ticket: LogTicket,
}

struct WorkerState {
    task: Option<tokio::task::JoinHandle<Result<(), CommandError>>>,
    outcome: Option<Result<(), CommandError>>,
}

#[derive(Default)]
struct ProducerState {
    closing: bool,
    active: usize,
}

pub(crate) struct LogProducer {
    state: Arc<std::sync::Mutex<ProducerState>>,
    changed: Arc<Notify>,
}
impl Drop for LogProducer {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.active -= 1;
        }
        self.changed.notify_one();
    }
}

#[derive(Clone)]
pub(crate) struct RoutingLogQueue {
    sender: mpsc::Sender<QueuedLog>,
    closing: watch::Sender<bool>,
    worker: Arc<Mutex<WorkerState>>,
    failures: Arc<AtomicU64>,
    pending: Arc<AtomicU64>,
    incomplete: Arc<AtomicBool>,
    producers: Arc<std::sync::Mutex<ProducerState>>,
    producers_changed: Arc<Notify>,
}

impl RoutingLogQueue {
    pub async fn start(
        database: Arc<Database>,
        failures: Arc<AtomicU64>,
        pending: Arc<AtomicU64>,
        incomplete: Arc<AtomicBool>,
    ) -> Result<Self, CommandError> {
        let run_id = Uuid::new_v4();
        let begin_database = database.clone();
        let has_gap =
            tokio::task::spawn_blocking(move || begin_database.begin_routing_log_run(run_id))
                .await
                .map_err(|_| CommandError::internal("日志运行初始化任务中断"))??;
        if has_gap {
            incomplete.store(true, Ordering::Relaxed);
        }
        let (sender, receiver) = mpsc::channel(QUEUE_CAPACITY);
        let (closing, closing_receiver) = watch::channel(false);
        let worker_incomplete = incomplete.clone();
        let worker_failures = failures.clone();
        let producers = Arc::new(std::sync::Mutex::new(ProducerState::default()));
        let producers_changed = Arc::new(Notify::new());
        let worker_producers = producers.clone();
        let worker_producers_changed = producers_changed.clone();
        let task = tokio::spawn(async move {
            let result = consume(
                database,
                run_id,
                receiver,
                closing_receiver,
                worker_incomplete.clone(),
                worker_failures,
                worker_producers,
                worker_producers_changed,
            )
            .await;
            if result.is_err() {
                worker_incomplete.store(true, Ordering::Relaxed);
            }
            result
        });
        Ok(Self {
            sender,
            closing,
            worker: Arc::new(Mutex::new(WorkerState {
                task: Some(task),
                outcome: None,
            })),
            failures,
            pending,
            incomplete,
            producers,
            producers_changed,
        })
    }

    pub fn ticket(&self) -> LogTicket {
        LogTicket {
            probe_guard: None,
            failures: self.failures.clone(),
            pending: self.pending.clone(),
            incomplete: self.incomplete.clone(),
            admitted: false,
            completed: false,
        }
    }

    pub fn failure_counter(&self) -> Arc<AtomicU64> {
        self.failures.clone()
    }

    pub fn producer(&self) -> Result<LogProducer, CommandError> {
        let mut state = self
            .producers
            .lock()
            .map_err(|_| CommandError::internal("日志生产者状态锁不可用"))?;
        if state.closing {
            return Err(CommandError::conflict("日志采集正在停止"));
        }
        state.active += 1;
        Ok(LogProducer {
            state: self.producers.clone(),
            changed: self.producers_changed.clone(),
        })
    }

    pub async fn write(&self, event: RoutingLogEvent, mut ticket: LogTicket) -> bool {
        if event.validate().is_err() {
            return false;
        }
        let permit = match tokio::time::timeout(ADMISSION_TIMEOUT, self.sender.reserve()).await {
            Ok(Ok(permit)) => permit,
            _ => return false,
        };
        let (acknowledgement, receiver) = oneshot::channel();
        // 入队后所有权移交消费者；确认等待被取消不会撤回已接收的事实。
        ticket.admit();
        permit.send(QueuedLog {
            event,
            acknowledgement,
            ticket,
        });
        receiver.await.unwrap_or(false)
    }

    pub async fn close_and_drain(&self) -> Result<(), CommandError> {
        self.producers
            .lock()
            .map_err(|_| CommandError::internal("日志生产者状态锁不可用"))?
            .closing = true;
        let _ = self.closing.send(true);
        let mut worker = self.worker.lock().await;
        if let Some(task) = worker.task.as_mut() {
            // 借用句柄等待；调用方取消排空等待时，后续调用仍能继续等待同一个任务。
            let result = task.await.unwrap_or_else(|_| {
                Err(CommandError::internal("日志写入任务中断，采集可能不完整"))
            });
            if result.is_err() {
                self.incomplete.store(true, Ordering::Relaxed);
            }
            worker.task = None;
            worker.outcome = Some(result);
        }
        worker
            .outcome
            .clone()
            .unwrap_or_else(|| Err(CommandError::internal("日志排空状态缺失")))
    }
}

async fn consume(
    database: Arc<Database>,
    run_id: Uuid,
    mut receiver: mpsc::Receiver<QueuedLog>,
    mut closing: watch::Receiver<bool>,
    incomplete: Arc<AtomicBool>,
    failures: Arc<AtomicU64>,
    producers: Arc<std::sync::Mutex<ProducerState>>,
    producers_changed: Arc<Notify>,
) -> Result<(), CommandError> {
    let mut draining = false;
    loop {
        if draining
            && producers
                .lock()
                .map_err(|_| CommandError::internal("日志生产者状态锁不可用"))?
                .active
                == 0
        {
            receiver.close();
        }
        let first = tokio::select! {
            _=closing.changed(),if !draining=>{draining=true;continue;},
            _=producers_changed.notified(),if draining=>continue,
            event=receiver.recv()=>event,
        };
        let Some(first) = first else {
            break;
        };
        let mut batch_list = Vec::with_capacity(MAX_BATCH_SIZE);
        batch_list.push(first);
        let deadline = tokio::time::Instant::now() + BATCH_WAIT;
        while batch_list.len() < MAX_BATCH_SIZE {
            if draining {
                match receiver.try_recv() {
                    Ok(event) => {
                        batch_list.push(event);
                        continue;
                    }
                    Err(_) => break,
                }
            }
            tokio::select! {
                _=closing.changed()=>{draining=true;},
                _=tokio::time::sleep_until(deadline)=>break,
                event=receiver.recv()=>match event {
                    Some(event)=>batch_list.push(event),
                    None=>{draining=true;break;},
                },
            }
        }
        let batch_database = database.clone();
        // 队列及本批均有固定上限，SQLite 工作只有一个阻塞消费者。
        let result = tokio::task::spawn_blocking(move || {
            let mut event_list = Vec::with_capacity(batch_list.len());
            let mut confirmation_list = Vec::with_capacity(batch_list.len());
            for QueuedLog {
                event,
                acknowledgement,
                ticket,
            } in batch_list
            {
                event_list.push(event);
                confirmation_list.push((acknowledgement, ticket));
            }
            let committed = batch_database.record_routing_log_batch(&event_list).is_ok();
            for (acknowledgement, mut ticket) in confirmation_list {
                ticket.complete(committed);
                // 必须先完成票据，再发出确认，状态查询才不会短暂少报失败或多报 pending。
                drop(ticket);
                let _ = acknowledgement.send(committed);
            }
        })
        .await;
        if result.is_err() {
            incomplete.store(true, Ordering::Relaxed);
        }
    }
    let has_gap = incomplete.load(Ordering::Relaxed) || failures.load(Ordering::Relaxed) > 0;
    tokio::task::spawn_blocking(move || database.finish_routing_log_run(run_id, has_gap))
        .await
        .map_err(|_| CommandError::internal("日志排空标记任务中断"))?
}
