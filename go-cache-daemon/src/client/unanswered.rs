use std::sync::{Condvar, Mutex};

/// Counts the requests still owed an answer.
#[derive(Default)]
pub(super) struct Unanswered {
    count: Mutex<u64>,
    none: Condvar,
}

impl Unanswered {
    pub fn begin(&self) {
        *self.count.lock().unwrap() += 1;
    }

    pub fn end(&self) {
        let mut count = self.count.lock().unwrap();
        *count -= 1;
        if *count == 0 {
            self.none.notify_all();
        }
    }

    pub fn wait(&self) {
        let count = self.count.lock().unwrap();
        drop(self.none.wait_while(count, |count| *count > 0).unwrap());
    }
}
