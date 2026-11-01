//! What every screen shares: the account, its database, the sync worker,
//! audio, decoded images, and the numbers the top bar, the deck list, and
//! the menu bar item show.
//!
//! Screens hold an `Entity<AppState>`. A screen that writes calls
//! [`AppState::changed`]; screens that show synced data subscribe to
//! [`StateEvent`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use futures::StreamExt as _;
use gpui_kit::*;
use inza_core::sched::DueCounts;
use inza_core::{DeckView, RecordStatus, ShownCard, Store, StudyFilter};

use crate::account::{Account, Config, ThemeChoice};
use crate::audio::Audio;
use crate::lock;
use crate::media::{self, ImageCache};
use crate::net::Prompt;
use crate::sync::{Event, SyncError, SyncHandle};

/// A deck with today's numbers (DeckRow).
#[derive(Clone)]
pub struct DeckRow {
    pub deck: DeckView,
    pub counts: DueCounts,
    /// Answers today.
    pub done: u32,
    pub cards: u32,
}

/// The cards left to study in `c`.
pub fn due(c: &DueCounts) -> u32 {
    c.new + c.learning + c.review
}

impl DeckRow {
    pub fn left(&self) -> u32 {
        due(&self.counts)
    }
}

/// The numbers outside the screens.
#[derive(Default)]
pub struct Overview {
    /// Live decks, by title.
    pub decks: Vec<DeckRow>,
    /// Every deck together.
    pub all: DueCounts,
    pub open_conflicts: usize,
    /// Local changes the server has not confirmed.
    pub unacked: usize,
    /// False until the first read finishes.
    pub loaded: bool,
}

impl Overview {
    pub fn due(&self) -> u32 {
        due(&self.all)
    }

    pub fn deck_title(&self, id: &str) -> String {
        self.decks
            .iter()
            .find(|r| r.deck.id == id)
            .map_or_else(|| id.to_string(), |r| r.deck.title.clone())
    }
}

#[derive(Default)]
pub struct SyncStatus {
    pub syncing: bool,
    pub last_ok: Option<SystemTime>,
    pub error: Option<SyncError>,
    /// The sign-in attempt in progress. Events of earlier attempts, such
    /// as the end of a cancelled one, are ignored.
    pub signing_in: Option<u64>,
    pub prompt: Option<Prompt>,
    pub sign_in_error: Option<String>,
}

/// What screens hear about besides their own writes.
pub enum StateEvent {
    /// A sync finished: records may have changed.
    Synced,
    /// Media that a shown card needed arrived.
    MediaFetched,
    /// Images that a shown card needed were decoded.
    ImagesReady,
}

pub struct AppState {
    store: Arc<Mutex<Store>>,
    acct: Arc<Mutex<Account>>,
    sync: Option<SyncHandle>,
    /// The number of the last sign-in attempt.
    sign_ins: u64,
    audio: Option<Audio>,
    pub images: ImageCache,
    pub overview: Overview,
    pub sync_status: SyncStatus,
    /// An error from reading the overview.
    pub error: Option<String>,
    /// `--dark`: dark for this run, not saved, until the learner picks a
    /// theme.
    pub dark_for_run: bool,
    /// The overview being read off the main thread, and whether a change
    /// came in since it started.
    reading: Option<Task<()>>,
    read_again: bool,
    /// A read after local changes, when they pause ([`RELOAD_AFTER`]).
    read_soon: Option<Task<()>>,
    /// The device's next event number after this app's last change (or
    /// at open). The core's undo takes back the newest change of the
    /// database, whatever program made it: when this moved, another
    /// program (another Inza window, the CLI) changed the account since,
    /// and undo here would take back its change.
    undo_mark: Option<u64>,
    _events: Option<Task<()>>,
}

impl EventEmitter<StateEvent> for AppState {}

impl AppState {
    /// `services`: start the sync worker, audio, and the menu bar item.
    /// Off for offscreen screenshots and tests.
    pub fn new(store: Store, acct: Account, services: bool, cx: &mut Context<Self>) -> Self {
        let acct = Arc::new(Mutex::new(acct));
        let (sync, events) = if services {
            let (handle, mut events) = crate::sync::start(acct.clone());
            let task = cx.spawn(async move |this, cx| {
                while let Some(ev) = events.next().await {
                    if this
                        .update(cx, |this, cx| this.on_sync_event(ev, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            (Some(handle), Some(task))
        } else {
            (None, None)
        };
        let mut state = AppState {
            store: Arc::new(Mutex::new(store)),
            acct,
            sync,
            sign_ins: 0,
            audio: services.then(Audio::start),
            images: ImageCache::default(),
            overview: Overview::default(),
            sync_status: SyncStatus::default(),
            error: None,
            dark_for_run: false,
            reading: None,
            read_again: false,
            read_soon: None,
            undo_mark: None,
            _events: events,
        };
        state.undo_mark = state.next_seq();
        // Off the main thread too: on a large store it takes seconds, and
        // the window opens at once. The deck list waits for it.
        state.reload(cx);
        state
    }

    pub fn store(&self) -> MutexGuard<'_, Store> {
        lock(&self.store)
    }

    /// The database, for work off the main thread.
    pub fn store_handle(&self) -> Arc<Mutex<Store>> {
        self.store.clone()
    }

    /// Opens a new connection to the account database, for a long read
    /// off the main thread that must not hold the app's connection (an
    /// export).
    pub fn connect(&self) -> impl FnOnce() -> Result<Store, String> + Send + 'static {
        let acct = self.acct.clone();
        move || lock(&acct).open_store()
    }

    pub fn account(&self) -> MutexGuard<'_, Account> {
        lock(&self.acct)
    }

    pub fn signed_in(&self) -> bool {
        self.account().signed_in()
    }

    /// Reloads the overview from the database, off the main thread: on a
    /// large store it takes seconds, and it follows every answer. One read
    /// at a time; changes during it read once more after it.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.reading.is_some() {
            self.read_again = true;
            return;
        }
        let store = self.store.clone();
        let read = cx
            .background_executor()
            .spawn(async move { read_overview(&store) });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let r = read.await;
            this.update(cx, |this, cx| {
                this.reading = None;
                this.set_overview(r, cx);
                if std::mem::take(&mut this.read_again) {
                    this.reload(cx);
                }
            })
            .ok();
        }));
    }

    fn set_overview(&mut self, r: inza_core::Result<Overview>, cx: &mut Context<Self>) {
        match r {
            Ok(o) => {
                self.overview = o;
                self.error = None;
            }
            Err(e) => self.error = Some(self.problem("read the decks", &e)),
        }
        if self.sync.is_some() {
            crate::status::set_due(self.overview.due());
        }
        cx.notify();
    }

    fn next_seq(&self) -> Option<u64> {
        self.store()
            .device()
            .state()
            .ok()
            .map(|s| s.next_device_seq)
    }

    /// Whether the newest change of the database is this app's, so undo
    /// takes back the learner's own change.
    pub fn undo_is_ours(&self) -> bool {
        self.undo_mark.is_some() && self.next_seq() == self.undo_mark
    }

    /// What the learner reads when a database call fails: what to do
    /// about a problem only they can fix (another program holds the
    /// database, the disk is full), else what failed and why. `doing`
    /// completes "Inza could not …".
    pub fn problem(&self, doing: &str, e: &inza_core::Error) -> String {
        crate::account::storage_problem(e, &self.account().store_path())
            .unwrap_or_else(|| format!("Inza could not {doing}: {e}"))
    }

    /// A local change was written: refresh the numbers and sync soon
    /// (SYNC §8.7 debounce).
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        self.undo_mark = self.next_seq();
        if let Some(s) = &self.sync {
            s.changed();
        }
        self.read_soon = None;
        self.reload(cx);
    }

    /// An answer was written: as [`changed`](Self::changed), but the
    /// numbers refresh when the answers pause. A read per answer would
    /// hold the database while the learner answers the next card.
    pub fn answered(&mut self, cx: &mut Context<Self>) {
        self.undo_mark = self.next_seq();
        if let Some(s) = &self.sync {
            s.changed();
        }
        let timer = cx.background_executor().timer(RELOAD_AFTER);
        self.read_soon = Some(cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| {
                this.read_soon = None;
                this.reload(cx);
            })
            .ok();
        }));
    }

    /// A screen that shows the numbers opens: a read waiting for the
    /// changes to pause runs now.
    pub fn reload_if_stale(&mut self, cx: &mut Context<Self>) {
        if self.read_soon.take().is_some() {
            self.reload(cx);
        }
    }

    /// Syncs at once: the learner asks, or the app goes to the background
    /// (SYNC §8.7) or comes back to the foreground (§8.8).
    pub fn sync_now(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &self.sync {
            s.now();
        }
        cx.notify();
    }

    pub fn sign_in(&mut self, user: String, cx: &mut Context<Self>) {
        self.sign_ins += 1;
        self.sync_status.signing_in = Some(self.sign_ins);
        self.sync_status.sign_in_error = None;
        self.sync_status.prompt = None;
        if let Some(s) = &self.sync {
            s.sign_in(user, self.sign_ins);
        }
        cx.notify();
    }

    pub fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        if let (Some(s), Some(attempt)) = (&self.sync, self.sync_status.signing_in) {
            s.cancel_sign_in(attempt);
        }
        self.sync_status.signing_in = None;
        self.sync_status.prompt = None;
        cx.notify();
    }

    pub fn sign_out(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let r = self.account().update(Config::sign_out);
        self.sync_status = SyncStatus::default();
        cx.notify();
        r
    }

    /// Saves the theme of this computer; the window follows it.
    pub fn set_theme(&mut self, choice: ThemeChoice, cx: &mut Context<Self>) -> Result<(), String> {
        self.dark_for_run = false;
        let r = self.account().update(|c| {
            c.theme = choice;
            Ok(())
        });
        cx.notify();
        r
    }

    /// Saves a new server URL; a token belongs to its server, so a change
    /// signs out.
    pub fn set_server(&mut self, url: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let url = url.trim().trim_end_matches('/');
        let r = self.account().update(|c| {
            let old = c
                .server
                .as_deref()
                .unwrap_or(crate::account::DEFAULT_SERVER);
            if old.trim_end_matches('/') != url {
                c.sign_out()?;
            }
            c.server = (!url.is_empty()).then(|| url.to_string());
            Ok(())
        });
        cx.notify();
        r
    }

    /// Asks the sync worker for blobs a shown side names but this device
    /// lacks (SYNC §10, on demand).
    pub fn fetch_missing(&self, shown: &ShownCard) {
        let missing: Vec<String> = shown
            .media
            .values()
            .filter(|m| !m.available)
            .map(|m| m.sha256.clone())
            .collect();
        if let (Some(s), false) = (&self.sync, missing.is_empty()) {
            s.fetch(missing);
        }
    }

    /// The decoded images of a side, by asset path. An image not decoded
    /// yet starts to decode off the main thread, and
    /// [`StateEvent::ImagesReady`] follows; the painter draws a placeholder
    /// meanwhile.
    pub fn card_images(
        &mut self,
        shown: &ShownCard,
        cx: &mut Context<Self>,
    ) -> HashMap<String, Arc<RenderImage>> {
        let mut out = HashMap::new();
        for (src, sha) in media::card_images(&shown.card, &shown.media) {
            match self.images.get(&sha) {
                Some(Some(img)) => {
                    out.insert(src, img);
                }
                Some(None) => {}
                None => self.decode(sha, cx),
            }
        }
        out
    }

    fn decode(&mut self, sha: String, cx: &mut Context<Self>) {
        if !self.images.decoding.insert(sha.clone()) {
            return;
        }
        let store = self.store.clone();
        let read = cx.background_executor().spawn({
            let sha = sha.clone();
            async move {
                let bytes = lock(&store).get_media(&sha).ok().flatten()?;
                Some(media::decode(&bytes))
            }
        });
        cx.spawn(async move |this, cx| {
            let decoded = read.await;
            this.update(cx, |this, cx| {
                this.images.decoding.remove(&sha);
                // Not on this device: asked again next time (a sync may
                // bring it).
                let Some(img) = decoded else { return };
                this.images.insert(&sha, img);
                cx.emit(StateEvent::ImagesReady);
                // Images the cache dropped: the window frees their
                // textures when it draws next.
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Plays these assets of a side in order, stopping what plays. Assets
    /// not on this device are skipped.
    pub fn play(&self, shown: &ShownCard, srcs: &[String]) {
        let Some(audio) = &self.audio else { return };
        let store = self.store();
        let files = srcs
            .iter()
            .filter_map(|src| {
                let info = shown.media.get(src)?;
                store.get_media(&info.sha256).ok().flatten()
            })
            .collect();
        audio.play(files);
    }

    pub fn stop_audio(&self) {
        if let Some(a) = &self.audio {
            a.stop();
        }
    }

    pub(crate) fn on_sync_event(&mut self, ev: Event, cx: &mut Context<Self>) {
        match ev {
            Event::Started => self.sync_status.syncing = true,
            Event::Finished(r) => {
                self.sync_status.syncing = false;
                match r {
                    Ok(()) => {
                        self.sync_status.error = None;
                        self.sync_status.last_ok = Some(SystemTime::now());
                    }
                    Err(e) => self.sync_status.error = Some(e),
                }
                self.reload(cx);
                cx.emit(StateEvent::Synced);
            }
            Event::Prompt(attempt, p) => {
                if self.sync_status.signing_in != Some(attempt) {
                    return;
                }
                match &p {
                    Prompt::OpenUrl(url) => cx.open_url(url),
                    Prompt::DeviceCode { uri, .. } => cx.open_url(uri),
                }
                self.sync_status.prompt = Some(p);
            }
            Event::SignedIn(attempt, r) => {
                if self.sync_status.signing_in != Some(attempt) {
                    return;
                }
                self.sync_status.signing_in = None;
                self.sync_status.prompt = None;
                self.sync_status.sign_in_error = r.err();
            }
            Event::MediaFetched => cx.emit(StateEvent::MediaFetched),
        }
        cx.notify();
    }
}

/// How long local changes pause before the overview is read again.
const RELOAD_AFTER: Duration = Duration::from_secs(2);

/// The lock is taken per call, so a study answer waits for one call at most.
fn read_overview(store: &Mutex<Store>) -> inza_core::Result<Overview> {
    let s = || lock(store);
    // Counts, answers today and cards of every deck in one call.
    let mut counts: HashMap<String, inza_core::DeckCounts> = s()
        .deck_counts()?
        .into_iter()
        .map(|d| (d.deck_id.clone(), d))
        .collect();
    let mut decks: Vec<DeckRow> = s()
        .decks()?
        .into_iter()
        .filter(|d| d.status == RecordStatus::Live)
        .map(|deck| {
            let c = counts.remove(&deck.id);
            DeckRow {
                counts: c.as_ref().map(|c| c.counts).unwrap_or_default(),
                cards: c.as_ref().map_or(0, |c| c.total_cards),
                done: c.map_or(0, |c| c.reviews_today),
                deck,
            }
        })
        .collect();
    decks.sort_by_cached_key(|r| r.deck.title.to_lowercase());
    // One lock per statement: a guard lives to the end of its statement.
    let all = s().queue(&StudyFilter::default())?.counts;
    let open_conflicts = s().conflicts(true)?.len();
    let unacked = s().device().unacked()?;
    Ok(Overview {
        decks,
        all,
        open_conflicts,
        unacked,
        loaded: true,
    })
}
