//! Engine worker threads with a bounded queue.
//!
//! Every worker owns its own engine (models are not shared between threads). Requests wait in
//! a queue limited by job count and by image bytes; when a limit is hit the caller gets
//! [`PoolError::Busy`] straight away instead of waiting.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use facecheck_core::{DetectedFace, EmbedResult, FaceEngine, FaceError};
use tokio::sync::oneshot;

use crate::state::ModelInfo;

/// Creates one engine. Called inside the worker thread, because engines are not `Send`.
pub type EngineFactory = Arc<dyn Fn() -> Result<Box<dyn FaceEngine>, FaceError> + Send + Sync>;

/// Queue limits.
#[derive(Debug, Clone, Copy)]
pub struct PoolLimits {
    /// Most jobs allowed to wait for a worker.
    pub max_queue: usize,
    /// Most image bytes allowed in queued and running jobs together. A job that arrives when
    /// nothing else is in flight is always accepted, however large it is.
    pub max_bytes: usize,
}

/// Why a pool call failed.
#[derive(Debug)]
pub enum PoolError {
    /// A queue limit was hit. Nothing was started.
    Busy,
    /// The engine rejected the image. `image` is 1 or 2 for pair jobs.
    Face { image: Option<u8>, error: FaceError },
    /// A worker crashed while handling the job, or the pool is gone.
    Internal(String),
}

enum Work {
    Detect(Bytes),
    Embed(Bytes),
    EmbedPair(Bytes, Bytes),
}

enum Output {
    Detect(Vec<DetectedFace>),
    Embed(Box<EmbedResult>),
    Pair(Box<(EmbedResult, EmbedResult)>),
}

type Reply = Result<Output, PoolError>;

struct Job {
    work: Work,
    reply: oneshot::Sender<Reply>,
    _permit: Permit,
}

#[derive(Default)]
struct GateState {
    queued: usize,
    in_flight: usize,
    bytes: usize,
}

/// Counts queued and running jobs and their bytes.
struct Gate {
    limits: PoolLimits,
    state: Mutex<GateState>,
}

impl Gate {
    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Holds a place in the gate until the job is finished (or dropped).
struct Permit {
    gate: Arc<Gate>,
    bytes: usize,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = self.gate.lock();
        state.in_flight = state.in_flight.saturating_sub(1);
        state.bytes = state.bytes.saturating_sub(self.bytes);
    }
}

struct Shared {
    gate: Arc<Gate>,
    ready_workers: AtomicUsize,
}

/// The worker pool. Cheap to share behind an `Arc`.
pub struct EnginePool {
    sender: flume::Sender<Job>,
    shared: Arc<Shared>,
    model: ModelInfo,
}

impl EnginePool {
    /// Starts the workers and waits until each has loaded its engine.
    pub fn start(
        workers: usize,
        limits: PoolLimits,
        factory: EngineFactory,
    ) -> Result<Arc<Self>, FaceError> {
        let (sender, receiver) = flume::unbounded::<Job>();
        let shared = Arc::new(Shared {
            gate: Arc::new(Gate {
                limits,
                state: Mutex::new(GateState::default()),
            }),
            ready_workers: AtomicUsize::new(0),
        });
        let model = Arc::new(OnceLock::<ModelInfo>::new());
        let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<(), String>>();

        for index in 0..workers.max(1) {
            let ctx = WorkerContext {
                factory: factory.clone(),
                receiver: receiver.clone(),
                shared: shared.clone(),
                model: model.clone(),
            };
            let init = init_tx.clone();
            std::thread::Builder::new()
                .name(format!("engine-{index}"))
                .spawn(move || supervise(&ctx, init))
                .map_err(|e| FaceError::Model(format!("Cannot start an engine thread: {e}")))?;
        }
        drop(init_tx);
        for _ in 0..workers.max(1) {
            match init_rx.recv() {
                Ok(Ok(())) => {}
                Ok(Err(message)) => return Err(FaceError::Model(message)),
                Err(_) => return Err(FaceError::Model("An engine thread died at startup".into())),
            }
        }
        let model = model
            .get()
            .cloned()
            .ok_or_else(|| FaceError::Model("No engine reported its model".into()))?;
        Ok(Arc::new(Self {
            sender,
            shared,
            model,
        }))
    }

    pub fn model(&self) -> &ModelInfo {
        &self.model
    }

    /// Readiness check that never waits in the queue: true when at least one worker has a
    /// working engine.
    pub fn ping(&self) -> Result<ModelInfo, String> {
        if self.shared.ready_workers.load(Ordering::SeqCst) > 0 {
            Ok(self.model.clone())
        } else {
            Err("no engine worker is ready".into())
        }
    }

    pub async fn detect(&self, data: Bytes) -> Result<Vec<DetectedFace>, PoolError> {
        let bytes = data.len();
        match self.submit(Work::Detect(data), bytes).await? {
            Output::Detect(faces) => Ok(faces),
            _ => Err(PoolError::Internal("unexpected engine output".into())),
        }
    }

    pub async fn embed(&self, data: Bytes) -> Result<EmbedResult, PoolError> {
        let bytes = data.len();
        match self.submit(Work::Embed(data), bytes).await? {
            Output::Embed(result) => Ok(*result),
            _ => Err(PoolError::Internal("unexpected engine output".into())),
        }
    }

    /// Embeds two images in one job (one queue slot).
    pub async fn embed_pair(
        &self,
        first: Bytes,
        second: Bytes,
    ) -> Result<(EmbedResult, EmbedResult), PoolError> {
        let bytes = first.len() + second.len();
        match self.submit(Work::EmbedPair(first, second), bytes).await? {
            Output::Pair(pair) => Ok(*pair),
            _ => Err(PoolError::Internal("unexpected engine output".into())),
        }
    }

    async fn submit(&self, work: Work, bytes: usize) -> Reply {
        let gate = &self.shared.gate;
        {
            let mut state = gate.lock();
            if state.queued >= gate.limits.max_queue {
                return Err(PoolError::Busy);
            }
            if state.in_flight > 0 && state.bytes + bytes > gate.limits.max_bytes {
                return Err(PoolError::Busy);
            }
            state.queued += 1;
            state.in_flight += 1;
            state.bytes += bytes;
        }
        let (reply, receiver) = oneshot::channel();
        let job = Job {
            work,
            reply,
            _permit: Permit {
                gate: gate.clone(),
                bytes,
            },
        };
        if self.sender.send(job).is_err() {
            gate.lock().queued -= 1;
            return Err(PoolError::Internal("engine pool is stopped".into()));
        }
        receiver
            .await
            .unwrap_or_else(|_| Err(PoolError::Internal("engine worker stopped".into())))
    }
}

struct WorkerContext {
    factory: EngineFactory,
    receiver: flume::Receiver<Job>,
    shared: Arc<Shared>,
    model: Arc<OnceLock<ModelInfo>>,
}

/// Restarts the worker if it ever dies from a panic outside of job handling.
fn supervise(ctx: &WorkerContext, init: std::sync::mpsc::Sender<Result<(), String>>) {
    let mut init = Some(init);
    loop {
        let first_report = init.take();
        match catch_unwind(AssertUnwindSafe(|| run_worker(ctx, first_report))) {
            Ok(Finished::Stopped | Finished::FailedAtStartup) => return,
            Ok(Finished::Continue) | Err(_) => {
                tracing::error!("engine worker died, restarting");
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

enum Finished {
    /// The pool was dropped: normal exit.
    Stopped,
    /// The first engine could not be created; startup reports it.
    FailedAtStartup,
    Continue,
}

/// Creates an engine, retrying until it works (used after a crash).
fn create_engine_with_retry(ctx: &WorkerContext) -> Box<dyn FaceEngine> {
    loop {
        match (ctx.factory)() {
            Ok(engine) => return engine,
            Err(error) => {
                tracing::error!(%error, "cannot recreate the engine, retrying");
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

fn run_worker(
    ctx: &WorkerContext,
    init: Option<std::sync::mpsc::Sender<Result<(), String>>>,
) -> Finished {
    let mut engine = match (ctx.factory)() {
        Ok(engine) => engine,
        Err(error) => {
            if let Some(init) = init {
                let _ = init.send(Err(error.to_string()));
                return Finished::FailedAtStartup;
            }
            tracing::error!(%error, "cannot create the engine");
            return Finished::Continue;
        }
    };
    let _ = ctx.model.set(ModelInfo {
        name: engine.model_name().to_owned(),
        version: engine.model_version().to_owned(),
    });
    ctx.shared.ready_workers.fetch_add(1, Ordering::SeqCst);
    if let Some(init) = init {
        let _ = init.send(Ok(()));
    }

    while let Ok(job) = ctx.receiver.recv() {
        {
            let mut state = ctx.shared.gate.lock();
            state.queued = state.queued.saturating_sub(1);
        }
        if job.reply.is_closed() {
            // The caller is gone, no need to spend CPU on it.
            continue;
        }
        let Job { work, reply, .. } = job;
        match catch_unwind(AssertUnwindSafe(|| execute(engine.as_mut(), work))) {
            Ok(result) => {
                let _ = reply.send(result);
            }
            Err(_) => {
                tracing::error!("engine panicked while handling a job, recreating it");
                let _ = reply.send(Err(PoolError::Internal("engine panicked".into())));
                ctx.shared.ready_workers.fetch_sub(1, Ordering::SeqCst);
                engine = create_engine_with_retry(ctx);
                ctx.shared.ready_workers.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
    ctx.shared.ready_workers.fetch_sub(1, Ordering::SeqCst);
    Finished::Stopped
}

fn face_error(image: Option<u8>) -> impl Fn(FaceError) -> PoolError {
    move |error| PoolError::Face { image, error }
}

fn execute(engine: &mut dyn FaceEngine, work: Work) -> Reply {
    match work {
        Work::Detect(data) => engine
            .detect(&data)
            .map(Output::Detect)
            .map_err(face_error(None)),
        Work::Embed(data) => engine
            .embed(&data)
            .map(|r| Output::Embed(Box::new(r)))
            .map_err(face_error(None)),
        Work::EmbedPair(first, second) => {
            let a = engine.embed(&first).map_err(face_error(Some(1)))?;
            let b = engine.embed(&second).map_err(face_error(Some(2)))?;
            Ok(Output::Pair(Box::new((a, b))))
        }
    }
}
