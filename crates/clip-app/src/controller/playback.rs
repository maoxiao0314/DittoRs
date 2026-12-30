//! Keep the lifetime of a reserved queue entry tied to its load and write.
use super::*;

impl Controller {
    pub(super) fn revoke(&self) {
        self.copy_valid.store(false, Ordering::Release);
        self.media.invalidate();
        self.daemon.invalidate_media();
    }

    pub(super) fn invalidate(&mut self, id: Option<i64>, cx: &mut AsyncApp) {
        self.revoke();
        self.cancel(id, cx);
    }

    pub(super) fn cancel(&mut self, id: Option<i64>, cx: &mut AsyncApp) {
        let queued = self.operation.cancel(id);
        self.release_queue(queued, cx);
    }

    pub(super) fn release_queue(&self, queued: bool, cx: &mut AsyncApp) {
        if queued {
            self.view.update(cx, |v, cx| v.queue_finished(false, cx));
        }
    }

    pub(super) fn copy_guard(&mut self, sequence: u32) -> Box<dyn Fn() -> bool + Send> {
        self.copy_valid.store(false, Ordering::Release);
        self.copy_valid = Arc::new(AtomicBool::new(true));
        let valid = self.copy_valid.clone();
        Box::new(move || {
            valid.load(Ordering::Acquire) && sequence != 0 && sequence == Host::clipboard_sequence()
        })
    }

    pub(super) fn copy(&self, content: ClipboardCopy) {
        self.report(self.daemon.copy(content));
    }

    pub(super) fn edit(&mut self, edit: Edit, cx: &mut AsyncApp) {
        let affected = edit.replay_change();
        if self.submit(Job::Edit(edit))
            && let Some(id) = affected
        {
            self.invalidate(
                if self.operation.resolving_latest() {
                    None
                } else {
                    id
                },
                cx,
            );
        }
    }

    pub(super) fn load(&mut self, source: Source, paste: Paste, separator: String, action: Action) {
        self.number += 1;
        let latest = matches!(source, Source::Latest);
        let request = self.writes.request(self.number, source, paste, separator);
        self.operation.begin(&request, self.session, action);
        if !latest {
            return self.loader.send(request, &self.ui);
        }
        let (stage, loader, ui) = (self.stage.clone(), self.loader.clone(), self.ui.clone());
        if let Err(e) = self.daemon.after_captures(move |result| match result {
            Ok(()) => stage.send(Stage::Latest(loader, request)).is_ok(),
            Err(error) => ui.try_send(request.failure(error)).is_ok(),
        }) {
            self.operation.cancel(None);
            self.error(e);
        }
    }

    pub(super) fn load_selection(&mut self, key: ReplayKey, action: Action) {
        self.load(
            Source::Selection(vec![key]),
            Paste::new(PasteMode::AllFormats),
            String::new(),
            action,
        );
    }

    pub(super) fn choose(&mut self, keys: Vec<ReplayKey>, mut paste: Paste) {
        if let Some(previous) = self.target.clone()
            && !self.busy()
            && self.popup.is_foreground()
        {
            self.trace.mark("confirm");
            paste.mode = paste.mode.resolve(self.config.plain_text);
            let pending = Pending {
                guard: PasteGuard::selection(self.popup),
                previous,
                direct: false,
                queued: false,
            };
            self.load(
                Source::Selection(keys),
                paste,
                self.config.separator.clone(),
                Action::Paste(pending),
            );
        }
    }

    pub(super) fn hotkey(&mut self, event: Event, cx: &mut AsyncApp) {
        let direct = !self.popup.is_foreground();
        let (source, previous, sequence, queued) = match event {
            Event::ItemHotkey {
                id,
                target,
                sequence,
            } => (Source::Hotkey(id), target, sequence, false),
            Event::PlainHotkey { target, sequence } => (Source::Latest, target, sequence, false),
            Event::QueueHotkey { target, sequence } => {
                let Some(id) = self.view.update(cx, |v, _| v.queue.reserve()) else {
                    return self.post(Message::Notice(t::queue_empty().into()));
                };
                (Source::Selection(vec![id]), target, sequence, true)
            }
            _ => return,
        };
        let (previous, guard) = if direct {
            (previous.clone(), PasteGuard::direct(sequence, previous))
        } else if let Some(original) = self.target.clone() {
            (original, PasteGuard::selection(self.popup))
        } else {
            return self.release_queue(queued, cx);
        };
        let mode = if matches!(source, Source::Latest) {
            PasteMode::PlainText
        } else {
            PasteMode::Original.resolve(self.config.plain_text)
        };
        let pending = Pending {
            previous,
            guard,
            direct,
            queued,
        };
        self.load(
            source,
            Paste::new(mode),
            String::new(),
            Action::Paste(pending),
        );
    }

    pub(super) fn loaded(
        &mut self,
        ids: Vec<i64>,
        finished: u64,
        mode: PasteMode,
        item: Result<Box<ClipItem>>,
        drag_file: Option<tempfile::TempPath>,
        cx: &mut AsyncApp,
    ) {
        let Some(action) = self.operation.take(finished, self.session) else {
            return;
        };
        let item = match item {
            Ok(item) => item,
            Err(error) => {
                let reason = if action.queued() {
                    self.view
                        .update(cx, |v, cx| v.queue_load_failed(error.as_ref(), cx))
                } else {
                    error.to_string()
                };
                return self.post(Message::Error(reason));
            }
        };
        let Pending {
            guard,
            previous,
            direct,
            queued,
        } = match action {
            Action::Copy(sequence) => {
                let guard = self.copy_guard(sequence);
                return self.copy(ClipboardCopy::Guarded(item, guard));
            }
            Action::Drag(origin) => {
                let source = origin.unwrap_or(self.popup);
                if self.popup.is_visible() && self.popup.is_foreground() && source.is_visible() {
                    let mut item = item;
                    let file = drag_file.filter(|_| {
                        ids.first()
                            .is_some_and(|id| !self.view.read_with(cx, |v, _| v.private_image(*id)))
                    });
                    if let Some(path) = file.as_deref().and_then(std::path::Path::to_str) {
                        item.formats.push(clip_core::model::ClipFormat {
                            name: "CF_HDROP".into(),
                            win_format_id: Some(15),
                            data: clip_core::formats::encode_dropfiles(&[path]),
                            priority: 0,
                        });
                    }
                    // OLE pumps native messages. Keep the source visible and GPUI unborrowed.
                    match source.drag_out(item) {
                        Ok(true) => {
                            if let Some(file) = file {
                                // Some targets resolve the path only after returning from Drop.
                                if self.drag_files.len() == 16 {
                                    self.drag_files.pop_front();
                                }
                                let delay =
                                    cx.background_executor().timer(Duration::from_secs(600));
                                self.drag_files.push_back(cx.background_spawn(async move {
                                    delay.await;
                                    drop(file);
                                }));
                            }
                            if !self.view.read_with(cx, |v, _| v.keep_open) {
                                self.post(Message::Blur)
                            }
                        }
                        Ok(false) => {}
                        Err(error) => self.post(Message::Error(t::drag_failed(error))),
                    }
                }
                self.view.update(cx, |v, cx| v.finish_drag(cx));
                return;
            }
            Action::Paste(pending) => pending,
        };
        if !direct {
            if !self.popup.is_foreground() {
                return self.release_queue(queued, cx);
            }
            self.trace.mark("loaded");
        }
        let cancel = guard.cancellation();
        let actions = self.urgent.clone();
        if let Err(e) = self.daemon.paste(previous, item, guard, mode, move || {
            if direct {
                return Ok(());
            }
            let (done, ack) = mpsc::channel();
            actions
                .try_send(Message::HideAfterWrite(finished, done))
                .map_err(|_| Error::Stopped)?;
            ack.recv_timeout(Duration::from_secs(2))
                .map_err(|_| Error::Stopped)?
        }) {
            self.release_queue(queued, cx);
            return self.error(e);
        }
        self.operation = Operation::Writing {
            ids,
            queued,
            cancel,
            selection: !direct && !queued,
            plain: mode == PasteMode::PlainText,
        };
    }

    pub(super) fn pasted(&mut self, at: i64, outcome: PasteOutcome, cx: &mut AsyncApp) {
        if self.operation.selection() {
            self.trace.mark("completed");
        }
        let plain = matches!(
            self.operation,
            Operation::Writing {
                plain: true,
                queued: false,
                ..
            }
        );
        let written = self.operation.finish();
        if let Some(reason) = outcome.notice() {
            self.post(Message::Error(if matches!(written, Some((_, true))) {
                t::queued_failed(reason)
            } else {
                reason.into()
            }));
        } else if plain && outcome == PasteOutcome::Sent {
            self.post(Message::Notice(t::about::pasted_plain().into()));
        } else if outcome == PasteOutcome::Copied {
            let text = if capabilities().auto_paste {
                t::copied()
            } else {
                t::paste_manually()
            };
            self.post(Message::Notice(text.into()));
        }
        if let Some((ids, queued)) = written {
            if queued {
                // On copy-only hosts (e.g. Wayland without auto-paste), a clean
                // copy completes the queued step so the queue does not wedge on item 0.
                let sent = outcome == PasteOutcome::Sent
                    || (!capabilities().auto_paste && outcome == PasteOutcome::Copied);
                let Some((done, total)) = self.view.update(cx, |v, cx| v.queue_finished(sent, cx))
                else {
                    return;
                };
                self.post(Message::Notice(t::queue_progress(done, total)));
            }
            self.submit(Job::Used(ids, at));
        }
    }
}
