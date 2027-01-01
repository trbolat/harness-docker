use std::sync::mpsc;
use std::thread::{self, JoinHandle};

/// A thread that works until it is stopped.
pub(super) struct Background {
    stop: mpsc::Sender<()>,
    thread: JoinHandle<()>,
}

impl Background {
    /// `work` returns once its receiver is disconnected.
    pub fn start(work: impl FnOnce(mpsc::Receiver<()>) + Send + 'static) -> Background {
        let (stop, stopped) = mpsc::channel();
        Background { stop, thread: thread::spawn(move || work(stopped)) }
    }

    /// Returns once the thread has ended.
    pub fn stop(self) {
        drop(self.stop);
        if self.thread.join().is_err() {
            eprintln!("a background thread panicked");
        }
    }
}
