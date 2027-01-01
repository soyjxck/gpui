//! Drive GPUI foreground turns on UIKit's main queue. Background work and
//! dedicated threads share the standard Apple dispatcher.

use dispatch2::{DispatchQueue, MainThreadBound};
use gpui::{ForegroundExecutor, ForegroundSession, LocalDispatch, TurnKind};
use gpui_platform_apple::AppleDispatcher;
use objc2::MainThreadMarker;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, Weak},
};

#[cfg(feature = "file_selector")]
pub(crate) fn dispatch_get_main_queue() -> *mut std::ffi::c_void {
    std::ptr::from_ref(DispatchQueue::main()).cast_mut().cast()
}

// Queue callbacks can outlive their app. Upgrade only on the main thread, so
// the final session owner and all its local futures are dropped there too.
struct Session {
    foreground: ForegroundSession,
    // Each turn taken synchronously at launch already has a pending GCD wake.
    completed: Cell<usize>,
}

#[derive(Clone)]
pub(crate) struct IosDispatcher {
    session: Arc<MainThreadBound<Session>>,
    main_thread: MainThreadMarker,
}

impl IosDispatcher {
    pub(crate) fn new() -> Self {
        let main_thread = MainThreadMarker::new().expect("UIKit starts on the main thread");
        let session = Arc::new_cyclic(|weak: &Weak<MainThreadBound<Session>>| {
            let weak = weak.clone();
            let dispatcher = Arc::new(AppleDispatcher::new());
            let foreground = ForegroundSession::new(dispatcher, move |dispatch| {
                let weak = weak.clone();
                DispatchQueue::main().exec_async(move || {
                    if let Some(session) = weak.upgrade() {
                        let marker = MainThreadMarker::new().expect("UIKit main queue");
                        session.get(marker).run_scheduled_turn(dispatch);
                    }
                });
            });
            MainThreadBound::new(
                Session {
                    foreground,
                    completed: Cell::new(0),
                },
                main_thread,
            )
        });
        Self {
            session,
            main_thread,
        }
    }

    pub(crate) fn executor(&self) -> ForegroundExecutor {
        self.session.get(self.main_thread).foreground.executor()
    }

    /// The host calls `gpui_ios_get_window()` immediately after launching, but
    /// `App::open_window` opens its window in a foreground task. Mark the end
    /// of this normal FIFO batch after the host callback. This also accounts
    /// for work queued before launch, without running idle or self-woken work.
    pub(crate) fn run_with_main_thread_work(&self, f: impl FnOnce()) {
        f();
        let session = self.session.get(self.main_thread);
        if !session.foreground.has_pending_turns() {
            return;
        }
        let finished = Rc::new(Cell::new(false));
        let marker = finished.clone();
        self.executor()
            .spawn(async move { marker.set(true) })
            .detach();
        while !finished.get() && session.foreground.turn_kind(TurnKind::Normal) {
            session.completed.set(session.completed.get() + 1);
        }
    }
}

impl Session {
    fn run_scheduled_turn(&self, dispatch: LocalDispatch) {
        let kind = match dispatch {
            LocalDispatch::Normal => {
                // An already consumed wake must not pull a later task forward
                // past an intervening idle callback or UIKit event.
                if let Some(remaining) = self.completed.get().checked_sub(1) {
                    self.completed.set(remaining);
                    return;
                }
                TurnKind::Normal
            }
            // UIKit has no idle-time hook, so idle turns use the main queue too.
            LocalDispatch::WhenIdle { timeout: _ } => TurnKind::Idle,
        };
        self.foreground.turn_kind(kind);
    }
}
