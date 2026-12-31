use super::*;
use crate::Host;
use clip_platform::{Desktop, OcrEngine as _};
type Engine = <Host as Desktop>::Ocr;
use clip_store::media::OcrSource;
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
use zeroize::Zeroizing;

const LIMIT: usize = 32;

#[derive(Default)]
struct Epoch {
    policy: AtomicU64,
    interactive: AtomicU64,
    copy: AtomicU64,
}

struct Permit {
    epoch: Arc<Epoch>,
    policy: u64,
    interactive: Option<u64>,
    copy: Option<(u64, u32)>,
}

impl Permit {
    fn active(&self) -> bool {
        self.epoch.policy.load(Ordering::Acquire) == self.policy
            && self
                .interactive
                .is_none_or(|id| id == self.epoch.interactive.load(Ordering::Acquire))
            && self
                .copy
                .is_none_or(|(op, _)| op == self.epoch.copy.load(Ordering::Acquire))
    }

    fn can_copy(&self) -> bool {
        self.active()
            && self.copy.is_some_and(|(_, sequence)| {
                sequence != 0 && sequence == Host::clipboard_sequence()
            })
    }
}

struct Job {
    id: i64,
    selected: Option<ReplayKey>,
    how: Recognition,
    policy: SensitivePolicy,
    language: String,
    permit: Permit,
}

impl Job {
    fn should_run(&self, unavailable: Option<u64>) -> bool {
        self.permit.active()
            && (self.how != Recognition::Automatic || unavailable != Some(self.permit.policy))
    }
}

type Pending = Arc<Mutex<VecDeque<Job>>>;

pub(super) struct Queue {
    wake: mpsc::SyncSender<()>,
    pending: Pending,
    epoch: Arc<Epoch>,
}

impl Queue {
    pub(super) fn channel() -> (Self, mpsc::Receiver<()>) {
        let (wake, rx) = mpsc::sync_channel(1);
        (
            Self {
                wake,
                pending: Pending::default(),
                epoch: Arc::default(),
            },
            rx,
        )
    }

    // Retiring a popup cancels only its selections. Automatic capture has
    // its own lifetime and must still complete sensitive-content routing.
    pub(super) fn retire_ui(&self) {
        self.epoch.interactive.fetch_add(1, Ordering::AcqRel);
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|job| job.permit.active());
    }

    pub(super) fn invalidate(&self) {
        self.epoch.policy.fetch_add(1, Ordering::AcqRel);
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub(super) fn enqueue(
        &self,
        id: i64,
        selected: Option<ReplayKey>,
        how: Recognition,
        config: &clip_platform::Config,
    ) -> std::result::Result<(), &'static str> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|j| j.permit.active());
        if how == Recognition::Automatic
            && pending.iter().any(|j| {
                j.id == id
                    && j.policy == config.sensitive_policy
                    && j.language == config.ocr_language
                    && j.how == Recognition::Automatic
            })
        {
            return Ok(());
        }
        if how == Recognition::Manual && selected.is_none() {
            pending.retain(|j| j.id != id || j.how != Recognition::Automatic);
        }
        if pending.len() >= LIMIT {
            if how != Recognition::Automatic
                && pending
                    .back()
                    .is_some_and(|j| j.how == Recognition::Automatic)
            {
                pending.pop_back();
            } else {
                return Err(t::busy());
            }
        }
        let copy = (how == Recognition::Copy).then(|| {
            (
                self.epoch
                    .copy
                    .fetch_add(1, Ordering::AcqRel)
                    .wrapping_add(1),
                Host::clipboard_sequence(),
            )
        });
        let permit = Permit {
            epoch: self.epoch.clone(),
            policy: self.epoch.policy.load(Ordering::Acquire),
            interactive: (how != Recognition::Automatic)
                .then(|| self.epoch.interactive.load(Ordering::Acquire)),
            copy,
        };
        let job = Job {
            id,
            selected,
            how,
            policy: config.sensitive_policy,
            language: config.ocr_language.clone(),
            permit,
        };
        if how == Recognition::Automatic {
            pending.push_back(job);
        } else {
            let i = pending.partition_point(|j| j.how != Recognition::Automatic);
            pending.insert(i, job);
        }
        match self.wake.try_send(()) {
            Ok(()) | Err(mpsc::TrySendError::Full(())) => Ok(()),
            Err(mpsc::TrySendError::Disconnected(())) => {
                pending.clear();
                Err(t::ocr_stopped())
            }
        }
    }

    pub(super) fn start(
        mut images: WorkerReader,
        updates: Sender<Message>,
        mut log: MediaLog,
        decoder: Arc<Mutex<()>>,
    ) -> Result<Self> {
        let (queue, work) = Self::channel();
        let pending = queue.pending.clone();
        thread::Builder::new()
            .name("offline-ocr".into())
            .spawn(move || {
                let mut engine = None;
                // Missing languages stay unavailable until a config change or an explicit retry.
                let mut unavailable = None;
                while recv_idle(&work, Duration::from_secs(30), || {
                    engine = None;
                    images.close();
                })
                .is_some()
                {
                    loop {
                        let Some(job) = pending
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .pop_front()
                        else {
                            break;
                        };
                        if !job.should_run(unavailable) {
                            continue;
                        }
                        match images
                            .get()
                            .map_err(Into::into)
                            .and_then(|db| recognize(db, &mut engine, &job, &decoder, &mut log))
                        {
                            Ok((source, text, cached)) if job.permit.active() => {
                                if !cached {
                                    unavailable = None;
                                }
                                let result = OcrResult {
                                    job,
                                    source,
                                    text,
                                    cached,
                                };
                                if updates
                                    .try_send(Message::Recognized(Box::new(result)))
                                    .is_err()
                                {
                                    return;
                                }
                            }
                            Ok(_) => {}
                            Err(error) => {
                                log.warn(error.as_ref());
                                engine = None;
                                let unsupported = matches!(
                                    error.downcast_ref::<clip_platform::Error>(),
                                    Some(clip_platform::Error::Unsupported)
                                );
                                if unsupported {
                                    unavailable = Some(job.permit.policy);
                                }
                                if job.how != Recognition::Automatic && job.permit.active() {
                                    let reason = if unsupported {
                                        t::settings::ocr_unavailable().to_owned()
                                    } else {
                                        t::ocr_failed(error)
                                    };
                                    let _ = updates.try_send(Message::Error(reason));
                                }
                            }
                        }
                    }
                }
            })?;
        Ok(queue)
    }
}

fn engine_for_frame<'a>(
    engine: &'a mut Option<(String, Engine)>,
    language: &str,
) -> Result<&'a mut Engine> {
    engine.take_if(|(tag, _)| tag != language);
    match engine {
        Some((_, current)) => Ok(current),
        None => Ok(&mut engine
            .insert((language.to_owned(), Engine::for_language(language)?))
            .1),
    }
}

enum CopyProbe {
    NeedEngine,
    Store(clip_store::StoreError),
}

impl From<clip_store::StoreError> for CopyProbe {
    fn from(error: clip_store::StoreError) -> Self {
        Self::Store(error)
    }
}

fn recognize(
    db: &Reader,
    engine: &mut Option<(String, Engine)>,
    job: &Job,
    decoder: &Mutex<()>,
    log: &mut MediaLog,
) -> Result<(OcrSource, Zeroizing<String>, bool)> {
    // Initialize the OCR engine before locking the shared image decoder so
    // preview/thumbnail decodes are never stalled behind engine startup.
    if job.how != Recognition::Manual
        && engine
            .as_ref()
            .is_none_or(|(language, _)| *language != job.language)
    {
        let probe = {
            let _decode = decoder.lock().unwrap_or_else(|e| e.into_inner());
            db.ocr_frame_for(job.id, job.selected, |cached| {
                if cached {
                    // Validate the decoded representation without starting the engine.
                    Ok(Some(1))
                } else {
                    Err(CopyProbe::NeedEngine)
                }
            })
        };
        match probe {
            Ok((source, _)) if !source.cached().is_empty() => {
                let text = Zeroizing::new(source.cached().to_owned());
                return Ok((source, text, true));
            }
            Ok(_) | Err(CopyProbe::NeedEngine) => {}
            Err(CopyProbe::Store(error)) => return Err(error.into()),
        }
    }
    let max_edge = engine_for_frame(engine, &job.language)?.max_dimension();
    let (source, picture) = {
        let _decode = decoder.lock().unwrap_or_else(|e| e.into_inner());
        db.ocr_frame_for(job.id, job.selected, |cached| -> Result<_> {
            if job.how != Recognition::Manual && cached {
                return Ok(Some(1));
            }
            Ok(Some(max_edge))
        })?
    };
    if job.how != Recognition::Manual && !source.cached().is_empty() {
        let text = Zeroizing::new(source.cached().to_owned());
        return Ok((source, text, true));
    }
    let recognizer = engine_for_frame(engine, &job.language)?;
    let text = Zeroizing::new(recognizer.recognize(picture.pixels)?);
    check_partial(recognizer.is_partial(), source.cached(), log)?;
    Ok((source, text, false))
}

fn check_partial(partial: bool, previous: &str, log: &mut MediaLog) -> Result<()> {
    if partial {
        if !previous.is_empty() {
            return Err(clip_platform::Error::Invalid(t::ocr_incomplete()).into());
        }
        log.record("ocr", "secondary recognizer unavailable");
    }
    Ok(())
}

pub struct OcrResult {
    job: Job,
    source: OcrSource,
    text: Zeroizing<String>,
    cached: bool,
}

impl OcrResult {
    pub fn commit(self, db: &mut Store, ui: &Sender<Message>) -> Result<Option<Message>> {
        let Self {
            job,
            source,
            mut text,
            cached,
        } = self;
        let Job {
            id,
            policy,
            how,
            permit,
            ..
        } = job;
        let matched = db.privacy_rules().detect(&text);
        let private = matched.is_some();
        let empty = text.trim().is_empty();
        let update = (!private && !cached && !empty).then_some(text.as_str());
        if !permit.active()
            || !db.commit_ocr(&source, update, || permit.active())?
            || !permit.active()
        {
            return Ok(None);
        }
        if let Some(kind) = matched {
            if policy == SensitivePolicy::Skip
                && db.privacy_rules().options().notify_skips
                && let Some(category) = crate::i18n::privacy_rules::category(kind.category())
            {
                let _ = ui.try_send(Message::Notice(crate::i18n::privacy_rules::skipped(
                    category,
                )));
            }
            let _ = ui.try_send(Message::Thumbnail(RowImage::Private(id)));
            let secret = Secret::new(std::mem::take(&mut *text), policy);
            return Ok(Some(Message::SecretCommand(
                secrets::Command::GuardedCapture(secret, Box::new(move || permit.active())),
            )));
        }
        // A blank retry must not clear a correction or tell a pinned image it lost its text.
        if empty && how == Recognition::Manual && !source.cached().is_empty() {
            return Ok(Some(Message::Notice(t::no_text().into())));
        }
        if how == Recognition::Copy && !empty {
            let _ = ui.try_send(Message::CopyOcrResult(OcrCopy { text, permit }));
        }
        Ok((!cached).then_some(Message::Indexed(id, empty, how)))
    }
}

pub struct OcrCopy {
    text: Zeroizing<String>,
    permit: Permit,
}

impl OcrCopy {
    pub fn into_clipboard(self) -> clip_platform::ClipboardCopy {
        let Self { text, permit } = self;
        clip_platform::ClipboardCopy::Guarded(
            Box::new(ClipItem::text(&text)),
            Box::new(move || permit.can_copy()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ocr_jobs_snapshot_language_and_discard_work_on_config_change() {
        let (queue, _rx) = Queue::channel();
        let en = clip_platform::Config::parse("ocr_language='en-US'").unwrap();
        let zh = clip_platform::Config::parse("ocr_language='zh-Hans-CN'").unwrap();
        queue.enqueue(1, None, Recognition::Automatic, &en).unwrap();
        let first = queue.pending.lock().unwrap().pop_front().unwrap();
        assert_eq!(first.language, "en-US");
        queue.invalidate();
        queue.enqueue(1, None, Recognition::Manual, &zh).unwrap();
        assert!(!first.permit.active());
        assert_eq!(
            queue.pending.lock().unwrap().front().unwrap().language,
            "zh-Hans-CN"
        );
    }

    #[test]
    fn missing_ocr_language_pauses_automatic_jobs_but_permits_retry_and_config_change() {
        let (queue, _rx) = Queue::channel();
        let next = |how| {
            queue
                .enqueue(1, None, how, &clip_platform::Config::default())
                .unwrap();
            queue.pending.lock().unwrap().pop_front().unwrap()
        };
        let missing = Some(next(Recognition::Automatic).permit.policy);
        assert!(!next(Recognition::Automatic).should_run(missing));
        assert!(next(Recognition::Manual).should_run(missing));
        assert!(next(Recognition::Copy).should_run(missing));
        queue.invalidate();
        assert!(next(Recognition::Automatic).should_run(missing));
    }

    #[test]
    fn automatic_ocr_is_bounded_coalesced_and_yields_to_manual_jobs() {
        let (queue, _rx) = Queue::channel();
        for id in 0..LIMIT as i64 {
            for _ in 0..2 {
                queue
                    .enqueue(
                        id,
                        None,
                        Recognition::Automatic,
                        &clip_platform::Config::default(),
                    )
                    .unwrap();
            }
        }
        assert!(
            queue
                .enqueue(
                    100,
                    None,
                    Recognition::Automatic,
                    &clip_platform::Config::default()
                )
                .is_err()
        );
        queue
            .enqueue(
                101,
                Some(ReplayKey::default().with_id(101)),
                Recognition::Manual,
                &clip_platform::Config::default(),
            )
            .unwrap();
        let first = queue.pending.lock().unwrap().pop_front().unwrap();
        assert_eq!(first.id, 101);
        queue.invalidate();
        assert!(!first.permit.active());
        assert!(queue.pending.lock().unwrap().is_empty());
    }

    #[test]
    fn ui_exit_preserves_automatic_ocr_but_revokes_interactive_work() {
        let (queue, _rx) = Queue::channel();
        for (id, how) in [
            (1, Recognition::Automatic),
            (2, Recognition::Manual),
            (3, Recognition::Automatic),
            (4, Recognition::Copy),
        ] {
            queue
                .enqueue(id, None, how, &clip_platform::Config::default())
                .unwrap();
        }
        let mut jobs = queue.pending.lock().unwrap();
        let manual = jobs.pop_front().unwrap();
        let automatic = jobs.pop_back().unwrap();
        drop(jobs);
        queue.retire_ui();
        assert!(!manual.permit.active());
        assert!(automatic.permit.active());
        let pending = queue.pending.lock().unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].how == Recognition::Automatic && pending[0].permit.active());
        drop(pending);
        queue.invalidate();
        assert!(!automatic.permit.active());
    }

    #[test]
    fn rejected_copy_when_full_does_not_revoke_existing_copy_permit() {
        let (queue, _rx) = Queue::channel();
        for id in 0..LIMIT as i64 {
            queue
                .enqueue(
                    id,
                    Some(ReplayKey::default().with_id(id)),
                    Recognition::Manual,
                    &clip_platform::Config::default(),
                )
                .unwrap();
        }
        let first_epoch = queue.epoch.copy.load(Ordering::Acquire);
        assert!(
            queue
                .enqueue(
                    999,
                    Some(ReplayKey::default().with_id(999)),
                    Recognition::Copy,
                    &clip_platform::Config::default(),
                )
                .is_err()
        );
        assert_eq!(queue.epoch.copy.load(Ordering::Acquire), first_epoch);
    }

    #[test]
    fn correcting_one_image_keeps_other_ocr_and_privacy_jobs_alive() -> Result<()> {
        use super::super::thumbnails::tests::clip;
        use crate::history::Edit;
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let ids = db.insert_batch(&[clip(1, 1, 1)?, clip(1, 1, 2)?, clip(1, 1, 3)?])?;
        let reader = db.reader()?;
        let (queue, _wake) = Queue::channel();
        let (ui, _rx) = async_channel::unbounded();
        for &id in &ids {
            queue
                .enqueue(
                    id,
                    None,
                    Recognition::Automatic,
                    &clip_platform::Config::default(),
                )
                .unwrap();
        }
        let next = |text: &str| -> Result<OcrResult> {
            let job = queue.pending.lock().unwrap().pop_front().unwrap();
            let (source, _) = reader.ocr_frame(job.id, None)?;
            Ok(OcrResult {
                job,
                source,
                text: Zeroizing::new(text.to_owned()),
                cached: false,
            })
        };
        let stale = next("late OCR")?;
        let other = next("invoice")?;
        for (text, success) in [("password=synthetic;", false), ("corrected", true)] {
            let key = reader.key(ids[0])?;
            let edit = Edit::CorrectOcr(
                key,
                String::new(),
                Zeroizing::new(text.into()),
                async_channel::bounded(1).0,
            );
            assert_eq!(edit.replay_change(), None);
            assert_eq!(db.correct_ocr(key, "", text).is_ok(), success);
            assert!(other.job.permit.active());
            assert_eq!(queue.pending.lock().unwrap().len(), 1);
        }
        assert!(stale.commit(&mut db, &ui)?.is_none());
        assert!(
            matches!(other.commit(&mut db, &ui)?, Some(Message::Indexed(id, false, _)) if id == ids[1])
        );
        assert!(matches!(
            next("password=synthetic;")?.commit(&mut db, &ui)?,
            Some(Message::SecretCommand(_))
        ));
        drop(reader);
        drop(db);
        let saved = Store::open(dir.path())?.reader()?;
        assert_eq!(saved.details(ids[0])?.ocr_text, "corrected");
        assert_eq!(saved.details(ids[1])?.ocr_text, "invoice");
        assert_eq!(saved.details(ids[2])?.ocr_text, "");
        Ok(())
    }

    #[test]
    fn partial_recognition_can_seed_an_index_but_never_replace_a_correction() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut log = MediaLog::new(dir.path().join("ocr.log"));
        assert!(check_partial(true, "corrected", &mut log).is_err());
        check_partial(false, "corrected", &mut log)?;
        check_partial(true, "", &mut log)?;
        Ok(())
    }

    #[test]
    fn blank_manual_retry_preserves_corrections_and_ignores_stale_results() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let id = db.insert_batch(&[super::super::thumbnails::tests::clip(1, 1, 20)?])?[0];
        let reader = db.reader()?;
        let (queue, _wake) = Queue::channel();
        let (ui, rx) = async_channel::unbounded();
        let retry = |text: &str| -> Result<OcrResult> {
            queue
                .enqueue(
                    id,
                    None,
                    Recognition::Manual,
                    &clip_platform::Config::default(),
                )
                .unwrap();
            Ok(OcrResult {
                job: queue.pending.lock().unwrap().pop_front().unwrap(),
                source: reader.ocr_frame(id, None)?.0,
                text: Zeroizing::new(text.to_owned()),
                cached: false,
            })
        };
        db.correct_ocr(reader.key(id)?, "", "INVOICE 123")?;
        for blank in ["", " \r\n\t"] {
            assert!(matches!(
                retry(blank)?.commit(&mut db, &ui)?,
                Some(Message::Notice(text)) if text == t::no_text()
            ));
            assert_eq!(reader.details(id)?.ocr_text, "INVOICE 123");
        }
        let stale = retry("")?;
        db.correct_ocr(reader.key(id)?, "INVOICE 123", "INVOICE 124")?;
        assert!(stale.commit(&mut db, &ui)?.is_none());
        assert_eq!(reader.details(id)?.ocr_text, "INVOICE 124");
        assert!(rx.is_empty());
        Ok(())
    }

    #[test]
    fn automatic_ocr_queued_before_a_correction_preserves_the_manual_text() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let id = db.insert_batch(&[super::super::thumbnails::tests::clip(1, 1, 20)?])?[0];
        let reader = db.reader()?;
        let (queue, _wake) = Queue::channel();
        queue
            .enqueue(
                id,
                None,
                Recognition::Automatic,
                &clip_platform::Config::default(),
            )
            .unwrap();
        db.correct_ocr(reader.key(id)?, "", "INVOICE 123")?;
        let job = queue.pending.lock().unwrap().pop_front().unwrap();
        let mut engine = None;
        let (_, text, cached) = recognize(
            &reader,
            &mut engine,
            &job,
            &Mutex::new(()),
            &mut MediaLog::new(dir.path().join("ocr.log")),
        )?;
        assert!(engine.is_none() && cached);
        assert_eq!(text.as_str(), "INVOICE 123");
        Ok(())
    }

    #[test]
    fn cached_ocr_copy_is_verified_before_private_routing_or_clipboard_delivery() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let mut item = super::super::thumbnails::tests::clip(1, 1, 20)?;
        item.ocr_text = "password=synthetic;".into();
        let id = db.insert_batch(&[item])?[0];
        let reader = db.reader()?;
        let (queue, _wake) = Queue::channel();
        let (ui, rx) = async_channel::unbounded();
        let cached = || -> Result<OcrResult> {
            queue
                .enqueue(
                    id,
                    Some(reader.key(id)?),
                    Recognition::Copy,
                    &clip_platform::Config::default(),
                )
                .unwrap();
            let job = queue.pending.lock().unwrap().pop_front().unwrap();
            let mut engine = None;
            let (source, text, cached) = recognize(
                &reader,
                &mut engine,
                &job,
                &Mutex::new(()),
                &mut MediaLog::new(dir.path().join("ocr.log")),
            )?;
            assert!(engine.is_none() && cached);
            Ok(OcrResult {
                job,
                source,
                text,
                cached,
            })
        };
        assert!(
            matches!(cached()?.commit(&mut db,&ui)?,Some(Message::SecretCommand(secrets::Command::GuardedCapture(secret,valid))) if secret.policy==SensitivePolicy::Skip && valid())
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(Message::Thumbnail(RowImage::Private(_)))
        ));
        let stale = cached()?;
        assert!(db.commit_ocr(&stale.source, Some("ordinary text"), || true)?);
        assert!(stale.commit(&mut db, &ui)?.is_none());
        assert!(rx.is_empty());
        cached()?.commit(&mut db, &ui)?;
        let Message::CopyOcrResult(result) = rx.try_recv()? else {
            panic!("expected copy")
        };
        assert_eq!(*result.text, "ordinary text");
        queue.invalidate();
        assert!(!result.permit.active());
        Ok(())
    }
}
