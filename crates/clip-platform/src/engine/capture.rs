use super::{CaptureBudget, CapturePermit};
use crate::Config;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

#[derive(Default)]
struct State {
    generation: u32,
    paused: bool,
    locked: bool,
    session: u64,
    config: Arc<Config>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    regular: CaptureBudget,
    private: CaptureBudget,
}

/// Clones share revocation and quotas. No lock is held across a native call or policy scan.
#[derive(Clone, Default)]
pub struct CaptureGate(Arc<Shared>);

impl CaptureGate {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub fn new(config: Config) -> Self {
        let gate = Self::default();
        gate.state().config = Arc::new(config);
        gate
    }
    pub fn budget(&self) -> &CaptureBudget {
        &self.0.regular
    }
    pub fn secret_budget(&self) -> &CaptureBudget {
        &self.0.private
    }
    pub fn config(&self) -> Arc<Config> {
        self.state().config.clone()
    }
    pub fn configure(&self, config: &Config) {
        let mut s = self.state();
        if s.config.policy != config.policy || s.config.sensitive_policy != config.sensitive_policy
        {
            s.generation = s.generation.wrapping_add(1);
        }
        s.config = Arc::new(config.clone());
    }
    pub fn snapshot(&self) -> Option<(u32, Arc<Config>)> {
        let s = self.state();
        (!s.paused && !s.locked).then(|| (s.generation, s.config.clone()))
    }
    pub fn revision(&self) -> u32 {
        self.state().generation
    }
    pub fn generation(&self) -> Option<u32> {
        let s = self.state();
        (!s.paused && !s.locked).then_some(s.generation)
    }
    pub fn paused(&self) -> bool {
        self.state().paused
    }
    pub fn locked(&self) -> bool {
        self.state().locked
    }
    pub fn invalidate(&self) {
        let mut s = self.state();
        s.generation = s.generation.wrapping_add(1);
    }
    pub fn toggle(&self) -> bool {
        let mut s = self.state();
        s.paused = !s.paused;
        s.generation = s.generation.wrapping_add(1);
        s.paused
    }
    pub fn set_locked(&self, locked: bool) {
        let mut s = self.state();
        if s.locked != locked {
            s.locked = locked;
            s.session = s.session.wrapping_add(1);
            s.generation = s.generation.wrapping_add(1);
        }
    }
    pub fn revoke_private(&self) {
        let mut s = self.state();
        s.session = s.session.wrapping_add(1);
    }
    pub fn protect(&self, permitted: Box<dyn Fn() -> bool + Send>) -> Box<dyn Fn() -> bool + Send> {
        let gate = self.clone();
        let session = self.state().session;
        Box::new(move || {
            if !permitted() {
                return false;
            }
            let s = gate.state();
            !s.locked && s.session == session
        })
    }
    pub fn admit(&self) -> crate::Result<(CapturePermit, Arc<Config>)> {
        let (generation, config) = self.snapshot().ok_or(crate::Error::Busy)?;
        let permit = self
            .reserve(config.policy.max_total_bytes, generation)
            .ok_or(crate::Error::Busy)?;
        Ok((permit, config))
    }
    pub fn reserve(&self, bytes: usize, generation: u32) -> Option<CapturePermit> {
        if self.generation() != Some(generation) {
            return None;
        }
        self.budget().reserve(bytes, self, generation)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retry {
    pub generation: u32,
    pub sequence: u32,
    pub pressured: bool,
    pub recheck: bool,
    pub due: Duration,
}

/// Read new sequences immediately. Debounce an empty offer, never an entire rapid burst.
#[derive(Default)]
pub struct DebounceRetry {
    pub last: Option<u32>,
    pub retry: Option<Retry>,
    pub failed: bool,
}

impl DebounceRetry {
    pub fn backoff(read: bool, attempt: u32) -> Duration {
        let (initial, cap) = if read { (1, 16) } else { (10, 200) };
        Duration::from_millis((initial << attempt.min(5)).min(cap))
    }
    pub fn pending(&mut self, generation: Option<u32>) -> Option<Retry> {
        self.retry = self.retry.filter(|r| Some(r.generation) == generation);
        self.retry
    }
    pub fn blocked(&self) -> bool {
        self.failed || self.retry.is_some()
    }
    pub fn defer(
        &mut self,
        now: Duration,
        generation: u32,
        sequence: u32,
        delay: Duration,
        pressured: bool,
        recheck: bool,
    ) {
        self.retry = Some(Retry {
            generation,
            sequence,
            pressured,
            recheck,
            due: now.saturating_add(delay),
        });
    }
    pub fn accepted(&mut self, sequence: u32) -> bool {
        self.last = Some(sequence);
        self.failed = false;
        self.retry.take().is_some_and(|r| r.pressured)
    }
}

#[derive(Default)]
pub struct SelfWriteGuard {
    markers: VecDeque<(u32, Option<String>, Duration)>,
}
impl SelfWriteGuard {
    pub fn record(&mut self, now: Duration, sequence: u32, token: Option<String>) {
        if sequence == 0 && token.is_none() {
            return;
        }
        if self.markers.len() == 8 {
            self.markers.pop_front();
        }
        let expiry = if token.is_some() {
            Duration::MAX
        } else {
            now.saturating_add(Duration::from_secs(2))
        };
        self.markers.push_back((sequence, token, expiry));
    }
    pub fn matches(&self, now: Duration, sequence: u32, token: Option<&str>) -> bool {
        self.markers.iter().any(|(seq, t, expires)| {
            now < *expires
                && match token {
                    Some(token) => {
                        t.as_deref() == Some(token) && (sequence == 0 || *seq == sequence)
                    }
                    None => sequence != 0 && *seq == sequence && t.is_none(),
                }
        })
    }
    pub fn consume_token(&mut self, matches: impl Fn(&str) -> bool) -> bool {
        if let Some(pos) = self
            .markers
            .iter()
            .position(|(_, t, _)| t.as_deref().is_some_and(&matches))
        {
            self.markers.drain(..=pos);
            return true;
        }
        false
    }
}
