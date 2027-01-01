//! Android task dispatcher.
//!
//! Mirrors the two-queue model used in `gpui_linux` and `IosDispatcher`:
//!
//! * **Foreground / main-thread tasks** — queued for the Android
//!   native-activity main thread (the same thread that owns the
//!   `ANativeWindow` and processes input events), which runs them from its
//!   event loop.
//!
//! * **Background tasks** — dispatched onto a fixed-size Rust thread-pool
//!   backed by `std::thread`.  The pool size defaults to
//!   `std::thread::available_parallelism()`.
//!
//! ## Design notes
//!
//! `ALooper` (NDK) is the native equivalent of GCD's main queue or a Linux
//! `epoll` loop.  The first task in an empty queue calls `ALooper_wake`, so a main
//! loop blocked in `ALooper_pollOnce` returns, and the loop then drains the
//! queue with [`AndroidDispatcher::flush_main_thread_tasks`].
//!
//! The wake carries no callback on purpose. `android-activity` polls this
//! looper itself and logs every source it did not register as an error: a
//! looper callback comes back as `Spurious ALOOPER_POLL_CALLBACK`, and an fd
//! registered with an ident as `Ignoring spurious ALooper event source`.
//! `ALOOPER_POLL_WAKE` is the one result it accepts silently. Running the
//! tasks from the loop also gives them a fixed place in each iteration
//! instead of inside `android-activity`'s poll.
//!
//! ## GPUI integration
//!
//! A coalesced `ForegroundSession` owns local futures on the looper thread.
//! Posting from any thread wakes the looper once per burst. Each pass through
//! the event loop polls the turns pending at its start, then re-arms the wake.

#![allow(unsafe_code)]

use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{
    Coalesced, ForegroundSession, PlatformDispatcher, Priority, RunnableVariant, ThreadPriority,
};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;

// ── task queue ────────────────────────────────────────────────────────────────

type BoxedTask = Box<dyn FnOnce() + Send + 'static>;

// ── thread-pool ───────────────────────────────────────────────────────────────

/// A minimal fixed-size thread-pool for background tasks.
struct ThreadPool {
    sender: std::sync::mpsc::Sender<BoxedTask>,
}

impl ThreadPool {
    fn new(threads: usize) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel::<BoxedTask>();
        let receiver = Arc::new(Mutex::new(receiver));

        for i in 0..threads {
            let rx = Arc::clone(&receiver);
            std::thread::Builder::new()
                .name(format!("gpui-bg-{}", i))
                .spawn(move || {
                    loop {
                        let task = {
                            let lock = rx.lock();
                            lock.recv()
                        };
                        match task {
                            Ok(f) => f(),
                            Err(_) => break, // channel closed
                        }
                    }
                })
                .expect("failed to spawn background thread");
        }

        ThreadPool { sender }
    }

    fn dispatch(&self, task: BoxedTask) {
        // If the pool is shutting down the send will fail silently.
        let _ = self.sender.send(task);
    }
}

// ── delayed task queue ────────────────────────────────────────────────────────

struct DelayedTask {
    due: Instant,
    task: BoxedTask,
}

// ── AndroidDispatcher ─────────────────────────────────────────────────────────

/// GPUI dispatcher for Android.
///
/// * Foreground tasks run on the Android main/native thread, from the main
///   loop's call to `flush_main_thread_tasks()` after the looper wakes it.
/// * Background tasks run on a Rust thread-pool.
/// * Delayed tasks are checked on each `tick()` call (driven by the main loop).
pub struct AndroidDispatcher {
    /// Tasks waiting to run on the main thread.
    main_queue: Mutex<VecDeque<BoxedTask>>,
    /// The creating thread owns the foreground session even in headless mode.
    owner: std::thread::ThreadId,
    /// Retained while any background task can still wake this dispatcher.
    #[cfg(target_os = "android")]
    looper: Option<ndk::looper::ForeignLooper>,
    /// Background thread-pool.
    pool: ThreadPool,
    /// Delayed background tasks sorted by due time.
    delayed: Mutex<VecDeque<DelayedTask>>,
    /// Set to `true` once `shutdown()` is called.
    shutdown: AtomicBool,
    #[cfg(test)]
    wake_requests: std::sync::atomic::AtomicUsize,
}

thread_local! {
    // AndroidPlatform is shared with JNI threads. The session and its local
    // futures must stay on the looper thread, including when they are dropped.
    // Each session retains its dispatcher, so the address remains unique.
    static SESSIONS: RefCell<FxHashMap<usize, Rc<ForegroundSession<Coalesced>>>> =
        RefCell::new(FxHashMap::default());
}

impl AndroidDispatcher {
    pub(super) fn start_session(self: &Arc<Self>) {
        let dispatcher = self.clone();
        let session = ForegroundSession::with_wake(self.clone(), move || dispatcher.wake_looper());
        SESSIONS.with_borrow_mut(|sessions| {
            sessions.insert(Arc::as_ptr(self).addr(), Rc::new(session));
        });
    }

    pub(super) fn session(self: &Arc<Self>) -> Rc<ForegroundSession<Coalesced>> {
        SESSIONS.with_borrow(|sessions| {
            sessions
                .get(&Arc::as_ptr(self).addr())
                .expect("foreground work belongs to the Android looper thread")
                .clone()
        })
    }

    pub(super) fn run_foreground_turns(self: &Arc<Self>) {
        let session = self.session();
        // Give input and vsync another turn before polling work posted by the
        // current batch. A self-waking future must not starve the event loop.
        for _ in 0..session.pending_turns() {
            if !session.turn() {
                break;
            }
        }
        session.rearm_or_wake();
    }

    pub(super) fn close_session(self: &Arc<Self>) {
        let key = Arc::as_ptr(self).addr();
        let close = move || {
            // Release the registry borrow before cancellation drops any futures.
            let session = SESSIONS.try_with(|sessions| sessions.borrow_mut().remove(&key));
            drop(session);
        };
        if self.is_main_thread() {
            close();
        } else {
            self.dispatch_on_main_thread(close);
        }
    }

    /// Create a new dispatcher.
    ///
    /// Must be called on the **main thread** so that `ALooper_forThread()`
    /// returns a valid looper.
    ///
    /// # Panics
    ///
    /// Panics if `ALooper_forThread()` returns null (i.e. not called on the
    /// main thread).
    #[cfg(target_os = "android")]
    pub fn new() -> Arc<Self> {
        let looper = ndk::looper::ForeignLooper::for_thread()
            .expect("AndroidDispatcher::new() must be called on the Android main thread");

        let pool_threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .max(2);

        let dispatcher = Arc::new(Self {
            main_queue: Mutex::new(VecDeque::new()),
            owner: std::thread::current().id(),
            looper: Some(looper),
            pool: ThreadPool::new(pool_threads),
            delayed: Mutex::new(VecDeque::new()),
            shutdown: AtomicBool::new(false),
            #[cfg(test)]
            wake_requests: Default::default(),
        });

        log::debug!("AndroidDispatcher created (pool_threads={})", pool_threads);

        dispatcher
    }

    /// Create a dispatcher without a real `ALooper`.
    ///
    /// Safe to call from any thread (including non-Android host environments
    /// and unit tests).  Foreground tasks accumulate in the queue and must
    /// be drained manually via `flush_main_thread_tasks()`.
    pub fn new_headless() -> Arc<Self> {
        let pool_threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .max(1);

        Arc::new(Self {
            main_queue: Mutex::new(VecDeque::new()),
            owner: std::thread::current().id(),
            #[cfg(target_os = "android")]
            looper: None,
            pool: ThreadPool::new(pool_threads),
            delayed: Mutex::new(VecDeque::new()),
            shutdown: AtomicBool::new(false),
            #[cfg(test)]
            wake_requests: Default::default(),
        })
    }

    // ── public API ────────────────────────────────────────────────────────────

    /// Returns `true` if the calling thread is the main/UI thread.
    pub fn is_main_thread(&self) -> bool {
        std::thread::current().id() == self.owner
    }

    /// Enqueue a task to run on the **main** (foreground) thread.
    pub fn dispatch_on_main_thread<F>(&self, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        self.push_main_task(Box::new(f));
    }

    /// Wake the loop when the queue becomes nonempty, even if the main
    /// thread itself posted the task during input or rendering.
    fn push_main_task(&self, task: BoxedTask) {
        if self.shutdown.load(Ordering::Relaxed) {
            return;
        }
        let mut queue = self.main_queue.lock();
        let wake = queue.is_empty();
        queue.push_back(task);
        drop(queue);
        // The first task wakes the loop, which drains the entire queue.
        if wake {
            self.wake_looper();
        }
    }

    /// Enqueue a task on the **background** thread-pool.
    pub fn dispatch<F>(&self, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        if self.shutdown.load(Ordering::Relaxed) {
            return;
        }
        self.pool.dispatch(Box::new(f));
    }

    /// Enqueue a task on the **background** thread-pool after `delay`.
    pub fn dispatch_after<F>(&self, delay: Duration, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        if self.shutdown.load(Ordering::Relaxed) {
            return;
        }
        let due = Instant::now() + delay;
        let mut delayed = self.delayed.lock();
        // Insert after equal deadlines to preserve dispatch order.
        let index = delayed.partition_point(|entry| entry.due <= due);
        delayed.insert(
            index,
            DelayedTask {
                due,
                task: Box::new(f),
            },
        );
        drop(delayed);
        // A later deadline cannot shorten the loop's current wait.
        if index == 0 {
            self.wake_looper();
        }
    }

    /// When the earliest delayed task is due, so the main loop can sleep
    /// until then instead of polling `tick()` blindly.
    pub fn next_delayed_due(&self) -> Option<Instant> {
        self.delayed.lock().front().map(|d| d.due)
    }

    /// An event drain can consume the wake before the loop runs the tasks.
    pub(crate) fn has_main_thread_tasks(&self) -> bool {
        !self.main_queue.lock().is_empty()
    }

    /// Interrupts a main loop blocked on the looper so it drains the main
    /// queue and re-reads `next_delayed_due()`; work posted from another
    /// thread would otherwise wait for an unrelated wakeup.
    fn wake_looper(&self) {
        #[cfg(test)]
        self.wake_requests.fetch_add(1, Ordering::Relaxed);

        #[cfg(target_os = "android")]
        if let Some(looper) = &self.looper {
            looper.wake();
        }
    }

    /// Process any delayed background tasks whose due time has passed.
    ///
    /// Should be called from the main loop on every iteration (e.g. just
    /// before calling `ALooper_pollOnce`).
    pub fn tick(&self) {
        let now = Instant::now();
        let mut ready: Vec<BoxedTask> = Vec::new();
        {
            let mut delayed = self.delayed.lock();
            while delayed.front().is_some_and(|entry| entry.due <= now) {
                ready.push(delayed.pop_front().unwrap().task);
            }
        }
        for task in ready {
            self.pool.dispatch(task);
        }
    }

    /// Drain all pending **main-thread** tasks synchronously.
    ///
    /// The main loop calls this every time the looper wakes it. Tasks queued
    /// while it runs (including by the tasks themselves) run in the same call.
    pub fn flush_main_thread_tasks(&self) {
        loop {
            // The guard is dropped before the task runs, so a task can queue
            // more tasks.
            let task = self.main_queue.lock().pop_front();
            match task {
                Some(f) => f(),
                None => break,
            }
        }
    }

    /// Stop accepting new tasks and signal the thread-pool to wind down.
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }
}

impl Default for AndroidDispatcher {
    fn default() -> Self {
        panic!(
            "AndroidDispatcher must be constructed via `AndroidDispatcher::new()` \
             on the main thread"
        );
    }
}

// ── impl PlatformDispatcher ───────────────────────────────────────────────────

impl PlatformDispatcher for AndroidDispatcher {
    fn is_main_thread(&self) -> bool {
        // Delegate to the existing `is_main_thread` method.
        AndroidDispatcher::is_main_thread(self)
    }

    fn dispatch(&self, runnable: RunnableVariant, _priority: Priority) {
        // All non-realtime background tasks go to the thread-pool.
        // Priority-based scheduling is not yet implemented; all tasks are
        // treated equally by the pool.
        self.pool.dispatch(Box::new(move || {
            runnable.run();
        }));
    }

    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
        AndroidDispatcher::dispatch_after(self, duration, move || {
            runnable.run();
        });
    }

    fn spawn_dedicated_thread(
        &self,
        name: String,
        _priority: ThreadPriority,
        body: Box<dyn FnOnce() + Send>,
    ) -> anyhow::Result<()> {
        // As with the background pool, Android controls scheduling priority.
        std::thread::Builder::new().name(name).spawn(body)?;
        Ok(())
    }
}

// ── tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::Ordering};

    #[test]
    fn foreground_wakes_coalesce_and_nested_work_yields_to_input() {
        use futures::FutureExt;
        use std::task::Poll;

        let dispatcher = AndroidDispatcher::new_headless();
        dispatcher.start_session();
        let executor = dispatcher.session().executor();
        let owner = std::thread::current().id();
        let sender = executor.to_send();
        let remote =
            std::thread::spawn(move || sender.spawn(async { std::thread::current().id() }))
                .join()
                .expect("worker submitted foreground work");

        let polls = Rc::new(std::cell::Cell::new(0));
        let count = polls.clone();
        let local = executor.spawn(std::future::poll_fn(move |cx| {
            count.set(count.get() + 1);
            if count.get() == 1 {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        }));

        assert_eq!(dispatcher.wake_requests.load(Ordering::Relaxed), 1);
        dispatcher.run_foreground_turns();
        assert_eq!(remote.now_or_never(), Some(owner));
        assert_eq!(polls.get(), 1);
        assert!(dispatcher.session().has_pending_turns());
        assert_eq!(dispatcher.wake_requests.load(Ordering::Relaxed), 2);
        dispatcher.run_foreground_turns();
        assert_eq!(local.now_or_never(), Some(()));
        assert!(!dispatcher.session().has_pending_turns());
        dispatcher.close_session();
    }

    /// Verify that the thread-pool executes background tasks.
    #[test]
    fn background_tasks_run() {
        let pool = ThreadPool::new(2);
        let (sender, receiver) = std::sync::mpsc::channel();
        for _ in 0..10 {
            let sender = sender.clone();
            pool.dispatch(Box::new(move || sender.send(()).unwrap()));
        }
        drop(sender);
        assert_eq!(receiver.iter().count(), 10);
    }

    /// Verify that delayed tasks are not dispatched before their due time.
    #[test]
    fn delayed_tasks_not_early() {
        let dispatcher = AndroidDispatcher::new_headless();

        let ran = Arc::new(AtomicBool::new(false));
        let ran2 = Arc::clone(&ran);

        dispatcher.dispatch_after(Duration::from_secs(60), move || {
            ran2.store(true, Ordering::Relaxed);
        });

        dispatcher.tick();
        assert!(!ran.load(Ordering::Relaxed), "task should not run yet");
    }

    #[test]
    fn main_queue_wakes_once_per_burst_and_stays_ready_until_flushed() {
        let dispatcher = AndroidDispatcher::new_headless();
        for burst in 1..=2 {
            for _ in 0..1_000 {
                dispatcher.dispatch_on_main_thread(|| {});
            }
            assert_eq!(dispatcher.wake_requests.load(Ordering::Relaxed), burst);
            assert!(dispatcher.has_main_thread_tasks());
            dispatcher.flush_main_thread_tasks();
            assert!(!dispatcher.has_main_thread_tasks());
        }
    }

    #[test]
    fn earlier_timer_preempts_a_long_wait_without_running_later_tasks() {
        let dispatcher = AndroidDispatcher::new_headless();
        let (send, receive) = std::sync::mpsc::channel();
        dispatcher.dispatch_after(Duration::from_secs(60), || {});
        let first = dispatcher.next_delayed_due().unwrap();
        for seconds in 61..1_060 {
            dispatcher.dispatch_after(Duration::from_secs(seconds), || {});
        }
        assert_eq!(dispatcher.wake_requests.load(Ordering::Relaxed), 1);
        assert_eq!(dispatcher.next_delayed_due(), Some(first));

        dispatcher.dispatch_after(Duration::ZERO, move || send.send(()).unwrap());
        assert_eq!(dispatcher.wake_requests.load(Ordering::Relaxed), 2);
        assert!(dispatcher.next_delayed_due().unwrap() < first);
        dispatcher.tick();
        receive.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(dispatcher.next_delayed_due(), Some(first));
    }

    /// Main-thread tasks wait in the queue until the loop flushes it, and a
    /// task queued by a running task runs in the same flush.
    #[test]
    fn main_thread_tasks_run_on_flush() {
        let dispatcher = AndroidDispatcher::new_headless();
        let order = Arc::new(Mutex::new(Vec::new()));

        let first = Arc::clone(&order);
        let inner_dispatcher = Arc::clone(&dispatcher);
        dispatcher.dispatch_on_main_thread(move || {
            first.lock().push(1);
            let nested = Arc::clone(&first);
            inner_dispatcher.dispatch_on_main_thread(move || nested.lock().push(3));
        });
        let second = Arc::clone(&order);
        dispatcher.dispatch_on_main_thread(move || second.lock().push(2));

        assert!(order.lock().is_empty(), "nothing runs before the flush");
        dispatcher.flush_main_thread_tasks();
        assert_eq!(*order.lock(), vec![1, 2, 3]);
    }

    /// After `shutdown()` no new main-thread tasks are accepted.
    #[test]
    fn shutdown_drops_new_main_thread_tasks() {
        let dispatcher = AndroidDispatcher::new_headless();
        dispatcher.shutdown();

        let ran = Arc::new(AtomicBool::new(false));
        let ran2 = Arc::clone(&ran);
        dispatcher.dispatch_on_main_thread(move || ran2.store(true, Ordering::Relaxed));
        dispatcher.flush_main_thread_tasks();
        assert!(!ran.load(Ordering::Relaxed));
    }
}
