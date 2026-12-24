use super::CaptureGate;
use crate::Permit;
use std::sync::{Arc, Mutex};

pub const CAPTURE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_CAPTURES: usize = 16;

#[derive(Default)]
struct Usage {
    bytes: usize,
    count: usize,
}

#[derive(Default, Clone)]
pub struct CaptureBudget(Arc<Mutex<Usage>>);

/// The snapshot and then the downstream writer own the reservation, including on failure.
pub struct CapturePermit {
    budget: CaptureBudget,
    gate: CaptureGate,
    pub generation: u32,
    bytes: usize,
}

impl CaptureBudget {
    pub fn reserve(
        &self,
        bytes: usize,
        gate: &CaptureGate,
        generation: u32,
    ) -> Option<CapturePermit> {
        let mut usage = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let total = usage.bytes.checked_add(bytes)?;
        if usage.count >= MAX_CAPTURES || (total > CAPTURE_BYTES && usage.count != 0) {
            return None;
        }
        usage.bytes = total;
        usage.count += 1;
        Some(CapturePermit {
            budget: self.clone(),
            gate: gate.clone(),
            generation,
            bytes,
        })
    }
}

impl CapturePermit {
    pub fn bytes(&self) -> usize {
        self.bytes
    }
    pub fn is_oversize(&self) -> bool {
        self.bytes > CAPTURE_BYTES
    }

    pub fn shrink(&mut self, bytes: usize) {
        let bytes = self.bytes.min(bytes);
        let mut usage = self.budget.0.lock().unwrap_or_else(|p| p.into_inner());
        usage.bytes -= self.bytes - bytes;
        self.bytes = bytes;
    }

    /// Reclassify without ever borrowing regular history capacity for a private delivery.
    pub fn into_secret(self, bytes: usize) -> Option<Self> {
        if bytes > CAPTURE_BYTES || !self.is_current() {
            return None;
        }
        self.gate
            .secret_budget()
            .reserve(bytes, &self.gate, self.generation)
    }
}

impl Permit for CapturePermit {
    fn is_current(&self) -> bool {
        self.gate.generation() == Some(self.generation)
    }
}

impl Drop for CapturePermit {
    fn drop(&mut self) {
        let mut usage = self.budget.0.lock().unwrap_or_else(|p| p.into_inner());
        usage.bytes -= self.bytes;
        usage.count -= 1;
    }
}
