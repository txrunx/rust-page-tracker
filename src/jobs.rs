//! Keeps background checks orderly: one at a time per item, and a limited number overall.

use crate::error::{AppError, Result};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use tokio::sync::{Semaphore, SemaphorePermit};

pub struct Jobs {
    running: Mutex<HashSet<u64>>,
    slots: Semaphore,
}

/// Holds an item while it is being checked and frees it when dropped.
pub struct Claim {
    jobs: Arc<Jobs>,
    id: u64,
}

impl Jobs {
    pub fn new(at_once: usize) -> Arc<Self> {
        Arc::new(Self { running: Default::default(), slots: Semaphore::new(at_once) })
    }

    /// Returns nothing when this item is already being checked.
    pub fn claim(self: &Arc<Self>, id: u64) -> Option<Claim> {
        let free = self.running.lock().unwrap().insert(id);
        free.then(|| Claim { jobs: self.clone(), id })
    }
}

impl Claim {
    /// Waits for a turn.
    pub async fn turn(&self) -> Result<SemaphorePermit<'_>> {
        self.jobs.slots.acquire().await.map_err(AppError::internal)
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.jobs.running.lock().unwrap().remove(&self.id);
    }
}
