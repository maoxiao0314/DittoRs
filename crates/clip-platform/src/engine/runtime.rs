//! Native backends choose their worker loop and termination command. The event
//! receiver, join order and Unix signal subscription have the same lifetime.
use crate::{Desktop, Error, Event, PasteOutcome, Result};
use clip_core::model::ClipItem;
use std::{
    sync::mpsc::{Receiver, Sender},
    thread::{self, JoinHandle},
};

pub fn dispatch<J>(sender: &Sender<J>, job: J) -> Result<()> {
    sender.send(job).map_err(|_| Error::Stopped)
}

pub struct WorkerThread<H: Desktop> {
    events: Option<Receiver<Event<H>>>,
    join: Option<JoinHandle<()>>,
    #[cfg(unix)]
    signals: Option<async_channel::Sender<()>>,
}

impl<H: Desktop> WorkerThread<H> {
    pub fn spawn(
        name: &str,
        events: Receiver<Event<H>>,
        run: impl FnOnce() + Send + 'static,
    ) -> Result<Self> {
        Ok(Self {
            join: Some(thread::Builder::new().name(name.into()).spawn(run)?),
            events: Some(events),
            #[cfg(unix)]
            signals: None,
        })
    }

    pub fn take_events(&mut self) -> Result<Receiver<Event<H>>> {
        self.events.take().ok_or(Error::Stopped)
    }

    #[cfg(unix)]
    pub fn stop_on_ctrl_c(&mut self, events: Sender<Event<H>>) -> Result<()>
    where
        H: 'static,
    {
        use async_signal::Signal;
        use futures_lite::{StreamExt, future};
        // Both desktop modes share this owner. The headless entry point can
        // request the same subscription after start_app has installed it.
        if self.signals.is_some() {
            return Ok(());
        }
        let mut signals = async_signal::Signals::new([Signal::Int, Signal::Term, Signal::Hup])?;
        let (tx, rx) = async_channel::bounded(1);
        thread::Builder::new()
            .name("clipboard-stop".into())
            .spawn(move || {
                future::block_on(future::race(
                    async {
                        if signals.next().await.is_some() {
                            let _ = events.send(Event::Stopped);
                        }
                    },
                    async {
                        let _ = rx.recv().await;
                    },
                ))
            })?;
        self.signals = Some(tx);
        Ok(())
    }

    /// Called while native owners are still live. A main-thread dispatcher may
    /// need to drain callbacks synchronously awaited by the exiting worker.
    pub fn stop(&mut self, signal: impl FnOnce(), mut pump: impl FnMut() -> bool) {
        #[cfg(unix)]
        self.signals.take();
        if let Some(worker) = self.join.take() {
            signal();
            while !worker.is_finished() && pump() {}
            let _ = worker.join();
        }
    }
}

pub fn paste_event<H: Desktop>(
    mut item: Box<ClipItem>,
    copy_only: bool,
    write: impl FnOnce(&ClipItem) -> Result<u32>,
    hide: impl FnOnce() -> Result<()>,
    send: impl FnOnce(u32) -> Result<PasteOutcome>,
) -> Result<Event<H>> {
    let (sequence, outcome) = crate::execute_paste(copy_only, || write(&item), hide, send)?;
    // Account once per successful write. Native clipboard events may be coalesced or repeated.
    item.last_used_at_ms = jiff::Timestamp::now().as_millisecond();
    item.paste_count = item.paste_count.saturating_add(1);
    Ok(Event::Pasted {
        sequence,
        item,
        outcome,
    })
}
