use std::sync::atomic::{AtomicBool, Ordering};

/// Run-local signal requesting completion at the next iteration boundary.
#[derive(Debug, Default)]
pub struct SteeringStop {
    requested: AtomicBool,
}

impl SteeringStop {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn request(&self) {
        self.requested.store(true, Ordering::Release);
    }

    pub fn is_requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }

    pub fn clear(&self) {
        self.requested.store(false, Ordering::Release);
    }
}
