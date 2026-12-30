use super::{Message, PrivacyRules, Reader, Request, Sender, SyntaxPalette, preview};
use clip_store::media::Details;
use gpui_kit::{App, RenderImage, Window};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
};

#[cfg(test)]
pub(super) mod tests;

const PREVIEW_EDGE: u32 = 720;
const ROW_EDGE: u32 = 64;
const MAX_IN_FLIGHT: usize = 3;

#[derive(Clone)]
pub struct Thumbnail {
    pub image: Arc<RenderImage>,
    pub dimensions: (u32, u32),
    pub(crate) hash: Option<Arc<str>>,
}

pub enum RowImage {
    Loaded(i64, Weak<()>, Option<Thumbnail>),
    Private(i64),
    Stopped,
}

pub(crate) fn sensitive(details: &Details, rules: &PrivacyRules) -> bool {
    rules.detect(&details.text).is_some() || rules.detect(&details.ocr_text).is_some()
}

fn decode(
    db: &Reader,
    details: &Details,
    edge: Option<u32>,
    cached: Option<Thumbnail>,
    allow_cache: bool,
) -> clip_store::Result<Thumbnail> {
    // A mixed-format import can contain secrets outside its summary.
    let eligible = allow_cache
        && details
            .formats
            .iter()
            .all(clip_store::media::FormatInfo::is_image);
    if eligible
        && let Some(entry) = cached
        && entry.hash.as_deref() == Some(&details.content_hash)
    {
        return Ok(entry);
    }
    let picture = db.picture(details.id, edge)?;
    let dimensions = (picture.width, picture.height);
    let scaled = dimensions != picture.pixels.dimensions();
    Ok(Thumbnail {
        image: preview::render_image(picture.pixels),
        dimensions,
        hash: (eligible && scaled).then(|| Arc::from(details.content_hash.as_str())),
    })
}

pub(crate) fn preview_image(
    db: &Reader,
    details: &Details,
    original: bool,
    cached: Option<Thumbnail>,
    sensitive: bool,
) -> clip_store::Result<Thumbnail> {
    decode(
        db,
        details,
        (!original).then_some(PREVIEW_EDGE),
        cached,
        !original && !sensitive,
    )
}

pub(super) fn row_image(
    db: &Reader,
    id: i64,
    rules: &PrivacyRules,
) -> clip_store::Result<Option<Thumbnail>> {
    let details = db.details(id)?;
    if sensitive(&details, rules) {
        return Ok(None);
    }
    decode(db, &details, Some(ROW_EDGE), None, true).map(Some)
}

// An image ID is immutable within a profile. Revalidate its content hash on
// every preview build, including OCR/metadata updates that retain the ID.
type Key = (i64, u32);

pub struct Thumbnails {
    entries: HashMap<Key, (Arc<Thumbnail>, u64)>,
    bytes: usize,
    limit: usize,
    tick: u64,
    stopped: bool,
    // Only this view owns strong references. Removing a request revokes it
    // both in the decoder queue and when a late result reaches the UI.
    pending: HashMap<i64, Arc<()>>,
    inspecting: Option<Arc<()>>,
    active_preview: Option<Key>,
    private: HashSet<i64>,
    // Uncacheable results and failed decodes live only for the visible row.
    transient: HashMap<i64, Option<Thumbnail>>,
}

impl Default for Thumbnails {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            bytes: 0,
            limit: 24 * 1024 * 1024,
            tick: 0,
            stopped: false,
            pending: HashMap::new(),
            inspecting: None,
            active_preview: None,
            private: HashSet::new(),
            transient: HashMap::new(),
        }
    }
}

fn bytes(thumb: &Thumbnail) -> usize {
    thumb.image.as_bytes(0).map_or(0, <[u8]>::len)
}

impl Thumbnails {
    fn touch(&mut self, key: Key) -> Option<&Arc<Thumbnail>> {
        let (entry, used) = self.entries.get_mut(&key)?;
        self.tick += 1;
        *used = self.tick;
        Some(entry)
    }

    fn remove(&mut self, key: Key, drop_image: &mut impl FnMut(Arc<RenderImage>)) {
        if let Some((entry, _)) = self.entries.remove(&key) {
            self.bytes -= bytes(&entry);
            drop_image(entry.image.clone());
        }
    }

    fn insert(
        &mut self,
        key: Key,
        thumb: Thumbnail,
        mut drop_image: impl FnMut(Arc<RenderImage>),
    ) -> bool {
        let cost = bytes(&thumb);
        if thumb.hash.is_none() || cost == 0 || cost > self.limit || self.private.contains(&key.0) {
            return false;
        }
        if self.touch(key).is_some_and(|old| old.image == thumb.image) {
            return true;
        }
        self.remove(key, &mut drop_image);
        while self.bytes + cost > self.limit || self.entries.len() >= 512 {
            let Some((&oldest, _)) = self
                .entries
                .iter()
                .filter(|&(&k, _)| Some(k) != self.active_preview)
                .min_by_key(|(_, (_, used))| *used)
            else {
                break;
            };
            self.remove(oldest, &mut drop_image);
        }
        self.bytes += cost;
        self.tick += 1;
        self.entries.insert(key, (Arc::new(thumb), self.tick));
        true
    }

    pub fn row(&self, id: i64) -> Option<&Thumbnail> {
        self.entries
            .get(&(id, ROW_EDGE))
            .map(|(entry, _)| entry.as_ref())
            .or_else(|| self.transient.get(&id)?.as_ref())
    }

    pub fn is_private(&self, id: i64) -> bool {
        self.private.contains(&id)
    }

    pub fn retain_rows(
        &mut self,
        ids: impl AsRef<[i64]>,
        ui: &Sender<Message>,
        window: &mut Window,
        cx: &mut App,
        load: bool,
    ) {
        let ids = ids.as_ref();
        self.request_rows(ids, ui, load);
        self.transient.retain(|id, entry| {
            if ids.contains(id) {
                return true;
            }
            if let Some(thumb) = entry.take() {
                cx.drop_image(thumb.image, Some(window));
            }
            false
        });
    }

    fn request_rows(&mut self, ids: impl AsRef<[i64]>, ui: &Sender<Message>, load: bool) {
        let ids = ids.as_ref();
        self.pending.retain(|id, _| ids.contains(id));
        if !load || self.stopped {
            return;
        }
        for &id in ids {
            if self.touch((id, ROW_EDGE)).is_some()
                || self.private.contains(&id)
                || self.transient.contains_key(&id)
                || self.pending.len() >= MAX_IN_FLIGHT
                || self.pending.contains_key(&id)
            {
                continue;
            }
            let active = Arc::new(());
            if ui
                .try_send(Message::Inspect(Request::Thumbnail {
                    id,
                    ticket: Arc::downgrade(&active),
                }))
                .is_ok()
            {
                self.pending.insert(id, active);
            }
        }
    }

    fn accept(
        &mut self,
        id: i64,
        ticket: Weak<()>,
        entry: Option<Thumbnail>,
        mut drop_image: impl FnMut(Arc<RenderImage>),
    ) -> bool {
        if ticket.strong_count() == 0 {
            if let Some(thumb) = entry {
                drop_image(thumb.image);
            }
            return false;
        }
        self.pending.remove(&id);
        if self.private.contains(&id) {
            if let Some(thumb) = entry {
                drop_image(thumb.image);
            }
            return false;
        }
        if !entry
            .as_ref()
            .is_some_and(|thumb| self.insert((id, ROW_EDGE), thumb.clone(), &mut drop_image))
            && let Some(Some(old)) = self.transient.insert(id, entry)
        {
            drop_image(old.image);
        }
        true
    }

    pub fn receive(&mut self, result: RowImage, cx: &mut App) -> bool {
        match result {
            RowImage::Loaded(id, ticket, entry) => {
                self.accept(id, ticket, entry, |image| cx.drop_image(image, None))
            }
            RowImage::Stopped => {
                self.pending.clear();
                self.stopped = true;
                false
            }
            RowImage::Private(id) => {
                self.private.insert(id);
                self.invalidate(id, cx);
                true
            }
        }
    }

    pub fn cancel_preview(&mut self) {
        self.inspecting = None;
        self.active_preview = None;
    }

    pub fn inspect(
        &mut self,
        ticket: u64,
        id: i64,
        original: bool,
        theme: Arc<SyntaxPalette>,
        ui: &Sender<Message>,
    ) -> bool {
        let cached = if original || self.private.contains(&id) {
            None
        } else {
            self.touch((id, PREVIEW_EDGE)).map(Arc::downgrade)
        };
        let active = self.inspecting.insert(Arc::new(()));
        ui.try_send(Message::Inspect(Request::Inspect {
            active: Arc::downgrade(active),
            ticket,
            id,
            original,
            theme,
            cached,
        }))
        .is_ok()
    }

    pub fn remember(&mut self, preview: &preview::Preview, cx: &mut App) {
        let key = (preview.id, PREVIEW_EDGE);
        if let Some(entry) = &preview.thumbnail
            && self.insert(key, entry.clone(), |image| cx.drop_image(image, None))
        {
            self.active_preview = Some(key);
        }
    }

    pub fn release(&self, image: Arc<RenderImage>, window: Option<&mut Window>, cx: &mut App) {
        if !self.entries.values().any(|(entry, _)| entry.image == image) {
            cx.drop_image(image, window);
        }
    }

    pub fn invalidate(&mut self, id: i64, cx: &mut App) {
        for edge in [ROW_EDGE, PREVIEW_EDGE] {
            self.remove((id, edge), &mut |image| cx.drop_image(image, None));
        }
        self.pending.remove(&id);
        if let Some(Some(entry)) = self.transient.remove(&id) {
            cx.drop_image(entry.image, None);
        }
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut App) {
        self.clear_cache(|image| cx.drop_image(image, Some(window)));
    }

    fn clear_cache(&mut self, mut drop_image: impl FnMut(Arc<RenderImage>)) {
        for (_, (entry, _)) in self.entries.drain() {
            drop_image(entry.image.clone());
        }
        for entry in self.transient.drain().filter_map(|(_, entry)| entry) {
            drop_image(entry.image);
        }
        self.cancel_preview();
        self.bytes = 0;
        self.pending.clear();
    }
}
