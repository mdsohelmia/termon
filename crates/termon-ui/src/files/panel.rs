use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    menu::{ContextMenuExt as _, PopupMenuItem},
    notification::Notification,
    scroll::ScrollableElement as _,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, DispatchPhase,
    DragMoveEvent, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, Modifiers, MouseUpEvent,
    ParentElement as _, PathPromptOptions, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px,
};
use termon_core::{
    Cancel, Entry, EntryKind, RemoteFiles, RemotePath, SessionInput, SftpError, check_name,
};

use super::listing::{Column, Item, Listing, Pick};
use super::local::{DragChip, DraggedFile, LocalPane};
use super::{
    ShowHidden, download_folder, human_size, local_start, resolve_remote, short_date, show_hidden,
};

const WIDTH: f32 = 340.;
/// Redraw rate while transfers run, for their progress.
const PROGRESS_TICK: Duration = Duration::from_millis(200);
const ROW_HEIGHT: f32 = 28.;
const SIZE_WIDTH: f32 = 72.;
const DATE_WIDTH: f32 = 132.;

pub(crate) enum FilesPanelEvent {
    /// The user closed the panel.
    Close,
    /// Open this server file in an editor tab.
    Edit(RemotePath),
    /// Full width: the user wants the terminal back.
    ShowTerminal,
    /// Narrow: the user wants the files across the whole tab.
    Expand,
}

enum Status {
    /// Waiting for SFTP to open on the connection.
    Opening,
    /// Listing a folder; the previous listing stays shown meanwhile.
    Loading,
    Ready,
    /// Not connected, or SFTP is unavailable.
    Offline(String),
}

enum Editing {
    NewFolder(Entity<InputState>),
    Rename {
        from: String,
        input: Entity<InputState>,
    },
}

/// One of the two panes of a full-width tab. The narrow panel only has the
/// server's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Local,
    Remote,
}

impl Side {
    fn id(self) -> &'static str {
        match self {
            Side::Local => "local",
            Side::Remote => "files",
        }
    }

    /// Row ids: `local-row-<name>`, `file-row-<name>`.
    fn row_prefix(self) -> &'static str {
        match self {
            Side::Local => "local-row",
            Side::Remote => "file-row",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum TransferState {
    Running,
    Done,
    Failed(String),
    /// An upload found a file of that name; the user decides.
    Exists,
}

enum Direction {
    /// `saved` is where it landed, once done.
    Down {
        saved: Option<PathBuf>,
    },
    Up {
        local: PathBuf,
        into: RemotePath,
    },
}

struct Transfer {
    id: u64,
    name: String,
    direction: Direction,
    total: u64,
    done: Arc<AtomicU64>,
    cancel: Cancel,
    state: TransferState,
}

/// One tab's Files panel.
pub(crate) struct FilesPanel {
    input: Option<SessionInput>,
    files: Option<RemoteFiles>,
    dir: Option<RemotePath>,
    home: Option<RemotePath>,
    /// The server folder's entries, as listed (for deleting and renaming).
    entries: Vec<Entry>,
    /// What the server pane shows of them.
    listing: Listing,
    status: Status,
    editing: Option<Editing>,
    /// A path being typed into a pane's path bar.
    path_edit: Option<(Side, Entity<InputState>)>,
    /// The pane keyboard commands go to.
    active: Side,
    transfers: Vec<Transfer>,
    next_transfer: u64,
    scroll: ScrollHandle,
    focus: FocusHandle,
    /// Files being dragged in from the Finder, and whether they're over the
    /// server pane.
    dragging: Option<(Vec<PathBuf>, bool)>,
    /// Full width, with this computer's files beside the server's.
    wide: bool,
    local: Option<LocalPane>,
    _load: Option<Task<()>>,
    _ticker: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
    _path_subscription: Option<Subscription>,
}

impl EventEmitter<FilesPanelEvent> for FilesPanel {}

impl Focusable for FilesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn item_of(entry: &Entry) -> Item {
    Item {
        name: entry.name.clone(),
        folder: entry.kind == EntryKind::Folder,
        file: entry.kind == EntryKind::File,
        link: entry.link,
        size: if entry.kind == EntryKind::File {
            entry.size
        } else {
            0
        },
        modified: entry.modified,
    }
}

/// ⌘ on macOS, Ctrl elsewhere.
fn secondary(m: &Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.platform
    } else {
        m.control
    }
}

fn pick_of(m: Modifiers) -> Pick {
    if m.shift {
        Pick::Range
    } else if secondary(&m) {
        Pick::Toggle
    } else {
        Pick::Only
    }
}

impl FilesPanel {
    pub(crate) fn new(input: Option<SessionInput>, cx: &mut Context<Self>) -> Self {
        let hidden = show_hidden(cx);
        let mut panel = Self {
            input: None,
            files: None,
            dir: None,
            home: None,
            entries: Vec::new(),
            listing: Listing::new(hidden),
            status: Status::Offline("Waiting for the connection…".into()),
            editing: None,
            path_edit: None,
            active: Side::Remote,
            transfers: Vec::new(),
            next_transfer: 0,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            dragging: None,
            wide: false,
            local: None,
            _load: None,
            _ticker: None,
            _subscriptions: Vec::new(),
            _path_subscription: None,
        };
        if let Some(input) = input {
            panel.connected(input, cx);
        }
        panel
    }

    /// The session has a (new) shell: open SFTP on its connection, staying
    /// in the same folder.
    pub(crate) fn connected(&mut self, input: SessionInput, cx: &mut Context<Self>) {
        self.input = Some(input.clone());
        self.files = None;
        self.status = Status::Opening;
        let keep = self.dir.clone();
        self._load = Some(cx.spawn(async move |this, cx| {
            let opened = async {
                let files = input.open_files().await?;
                let home = files.home().await?;
                let dir = keep.unwrap_or_else(|| home.clone());
                let entries = files.list(dir.clone()).await?;
                Ok::<_, SftpError>((files, home, dir, entries))
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                match opened {
                    Ok((files, home, dir, entries)) => {
                        this.files = Some(files);
                        this.home = Some(home);
                        this.show(dir, entries);
                    }
                    Err(error) => this.status = Status::Offline(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The connection dropped; transfers in flight fail on their own.
    pub(crate) fn disconnected(&mut self, cx: &mut Context<Self>) {
        self.files = None;
        self._load = None;
        self.status = Status::Offline("Reconnecting…".into());
        cx.notify();
    }

    /// Full width with a local pane (starting in the home folder), or the
    /// narrow panel beside a terminal.
    pub(crate) fn set_wide(&mut self, wide: bool, cx: &mut Context<Self>) {
        self.wide = wide;
        if wide && self.local.is_none() {
            let start = local_start(cx)
                .or_else(local_home)
                .unwrap_or_else(|| download_folder(cx));
            self.local = Some(LocalPane::new(start, self.listing.show_hidden()));
        }
        if !wide {
            self.active = Side::Remote;
        }
        cx.notify();
    }

    /// Where downloads land: the local pane's folder when it's shown.
    fn download_target(&self, cx: &App) -> PathBuf {
        match (&self.local, self.wide) {
            (Some(local), true) => local.dir.clone(),
            _ => download_folder(cx),
        }
    }

    fn show(&mut self, dir: RemotePath, entries: Vec<Entry>) {
        if self.dir.as_ref() != Some(&dir) {
            self.listing.clear();
            self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        }
        self.listing
            .set_items(entries.iter().map(item_of).collect());
        self.dir = Some(dir);
        self.entries = entries;
        self.status = Status::Ready;
    }

    fn load(&mut self, dir: RemotePath, select: Option<String>, cx: &mut Context<Self>) {
        let Some(files) = self.files.clone() else {
            return;
        };
        self.status = Status::Loading;
        self._load = Some(cx.spawn(async move |this, cx| {
            let listed = files.list(dir.clone()).await;
            let _ = this.update(cx, |this, cx| {
                match listed {
                    Ok(entries) => {
                        this.show(dir, entries);
                        if let Some(name) = select {
                            this.listing.reveal(&name);
                            this.scroll_to_cursor(Side::Remote);
                        }
                    }
                    Err(SftpError::Closed) => {
                        this.status = Status::Offline(SftpError::Closed.to_string());
                    }
                    Err(error) => {
                        // Stay where we were and say why.
                        this.status = Status::Ready;
                        notify(cx, format!("Couldn’t open {dir}. {error}"));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(local) = self.local.as_mut() {
            local.refresh();
        }
        match (&self.files, self.dir.clone(), self.input.clone()) {
            (Some(_), Some(dir), _) => self.load(dir, None, cx),
            (None, _, Some(input)) => self.connected(input, cx),
            _ => {}
        }
    }

    /// The SFTP connection, while there is one (the editor saves through it).
    pub(crate) fn remote_files(&self) -> Option<RemoteFiles> {
        self.files.clone()
    }

    /// A file in `dir` was saved from an editor: show its new size and date.
    pub(crate) fn saved_in(&mut self, dir: &RemotePath, cx: &mut Context<Self>) {
        if self.dir.as_ref() == Some(dir) && self.files.is_some() {
            let keep = self.listing.cursor().map(str::to_owned);
            self.load(dir.clone(), keep, cx);
        }
    }

    /// Opens server file `name` in an editor tab.
    fn edit(&mut self, name: &str, cx: &mut Context<Self>) {
        let (Some(entry), Some(dir)) = (self.entry(name), self.dir.as_ref()) else {
            return;
        };
        if entry.kind != EntryKind::File {
            return;
        }
        if let Ok(path) = dir.join(name) {
            cx.emit(FilesPanelEvent::Edit(path));
        }
    }

    fn entry(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }

    fn open_entry(&mut self, name: &str, cx: &mut Context<Self>) {
        let (Some(entry), Some(dir)) = (self.entry(name), self.dir.clone()) else {
            return;
        };
        match entry.kind {
            EntryKind::Folder => {
                if let Ok(path) = dir.join(name) {
                    self.load(path, None, cx);
                }
            }
            EntryKind::File => {
                let into = self.download_target(cx);
                self.download(name, into, cx);
            }
            EntryKind::Other => {}
        }
    }

    fn go_up(&mut self, cx: &mut Context<Self>) {
        if let Some(dir) = self.dir.clone()
            && !dir.is_root()
        {
            let from = dir.name().map(str::to_owned);
            self.load(dir.parent(), from, cx);
        }
    }

    // Panes

    fn listing(&self, side: Side) -> Option<&Listing> {
        match side {
            Side::Remote => Some(&self.listing),
            Side::Local => self.local.as_ref().map(|l| &l.listing),
        }
    }

    fn listing_mut(&mut self, side: Side) -> Option<&mut Listing> {
        match side {
            Side::Remote => Some(&mut self.listing),
            Side::Local => self.local.as_mut().map(|l| &mut l.listing),
        }
    }

    /// Keeps the keyboard's row in view.
    fn scroll_to_cursor(&self, side: Side) {
        let Some(listing) = self.listing(side) else {
            return;
        };
        let Some(at) = listing
            .cursor()
            .and_then(|c| listing.visible().position(|i| i.name == c))
        else {
            return;
        };
        let (scroll, offset) = match side {
            Side::Remote => (
                &self.scroll,
                usize::from(matches!(self.editing, Some(Editing::NewFolder(_)))),
            ),
            Side::Local => match &self.local {
                Some(local) => (&local.scroll, 0),
                None => return,
            },
        };
        scroll.scroll_to_item(at + offset);
    }

    fn activate(&mut self, side: Side, cx: &mut Context<Self>) {
        if self.active != side {
            self.active = side;
            cx.notify();
        }
    }

    fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        let show = !self.listing.show_hidden();
        cx.set_global(ShowHidden(show));
        self.listing.set_show_hidden(show);
        if let Some(local) = self.local.as_mut() {
            local.listing.set_show_hidden(show);
        }
        cx.notify();
    }

    fn sort_by(&mut self, side: Side, column: Column, cx: &mut Context<Self>) {
        if let Some(listing) = self.listing_mut(side) {
            let sort = listing.sort().clicked(column);
            listing.set_sort(sort);
        }
        cx.notify();
    }

    /// Server files selected (or `name` alone when it isn't selected): what
    /// a drag or a menu command acts on.
    fn remote_targets(&self, name: &str) -> Vec<String> {
        if self.listing.is_selected(name) {
            self.listing
                .selection()
                .into_iter()
                .map(|i| i.name.clone())
                .collect()
        } else {
            vec![name.to_owned()]
        }
    }

    fn local_targets(&self, name: &str) -> Vec<PathBuf> {
        let Some(local) = &self.local else {
            return Vec::new();
        };
        if local.listing.is_selected(name) {
            local
                .listing
                .selection()
                .into_iter()
                .filter(|i| i.file)
                .map(|i| local.path_of(&i.name))
                .collect()
        } else {
            vec![local.path_of(name)]
        }
    }

    /// Downloads the named server files into `into`; folders are skipped
    /// (and said so).
    fn download_many(&mut self, names: Vec<String>, into: PathBuf, cx: &mut Context<Self>) {
        let mut skipped = 0;
        for name in names {
            match self.entry(&name).map(|e| e.kind) {
                Some(EntryKind::File) => self.download(&name, into.clone(), cx),
                _ => skipped += 1,
            }
        }
        if skipped > 0 {
            notify(cx, skipped_message(skipped));
        }
    }

    /// Uploads local files; folders are skipped (and said so).
    fn upload_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let (files, folders): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| p.is_file());
        self.upload(files, cx);
        if !folders.is_empty() {
            notify(cx, skipped_message(folders.len()));
        }
    }

    /// The selected server files to the local pane's folder.
    fn copy_down(&mut self, cx: &mut Context<Self>) {
        let names: Vec<String> = self
            .listing
            .selection()
            .into_iter()
            .map(|i| i.name.clone())
            .collect();
        let into = self.download_target(cx);
        self.download_many(names, into, cx);
    }

    /// The selected local files to the server folder shown.
    fn copy_up(&mut self, cx: &mut Context<Self>) {
        let Some(local) = &self.local else {
            return;
        };
        let paths: Vec<PathBuf> = local
            .listing
            .selection()
            .into_iter()
            .map(|i| local.path_of(&i.name))
            .collect();
        self.upload_files(paths, cx);
    }

    /// Enter or a double-click: a folder opens; files are copied to the
    /// other side (downloaded to the Downloads folder in the narrow panel).
    fn open_selection(&mut self, side: Side, cx: &mut Context<Self>) {
        let Some(listing) = self.listing(side) else {
            return;
        };
        let selection: Vec<Item> = listing.selection().into_iter().cloned().collect();
        if let [only] = selection.as_slice()
            && only.folder
        {
            match side {
                Side::Remote => self.open_entry(&only.name, cx),
                Side::Local => {
                    if let Some(local) = self.local.as_mut() {
                        let path = local.path_of(&only.name);
                        local.open(path);
                    }
                }
            }
        } else if !selection.is_empty() {
            match side {
                Side::Remote => self.copy_down(cx),
                Side::Local => self.copy_up(cx),
            }
        }
        cx.notify();
    }

    fn go_up_in(&mut self, side: Side, cx: &mut Context<Self>) {
        match side {
            Side::Remote => self.go_up(cx),
            Side::Local => {
                if let Some(local) = self.local.as_mut() {
                    local.up();
                }
                self.scroll_to_cursor(Side::Local);
            }
        }
        cx.notify();
    }

    // Typing a path

    fn start_path_edit(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let current = match side {
            Side::Remote => match &self.dir {
                Some(dir) => dir.to_string(),
                None => return,
            },
            Side::Local => match &self.local {
                Some(local) => local.dir.display().to_string(),
                None => return,
            },
        };
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(current, window, cx);
            state
        });
        self._path_subscription = Some(cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.commit_path_edit(window, cx),
                InputEvent::Blur => this.cancel_path_edit(cx),
                _ => {}
            },
        ));
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.active = side;
        self.path_edit = Some((side, input));
        cx.notify();
    }

    fn cancel_path_edit(&mut self, cx: &mut Context<Self>) {
        if self.path_edit.take().is_some() {
            self._path_subscription = None;
            cx.notify();
        }
    }

    fn commit_path_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((side, input)) = self.path_edit.take() else {
            return;
        };
        self._path_subscription = None;
        let typed = input.read(cx).value().to_string();
        match side {
            Side::Remote => {
                let target = self
                    .dir
                    .as_ref()
                    .and_then(|dir| resolve_remote(&typed, dir, self.home.as_ref()));
                match target {
                    Some(path) => self.load(path, None, cx),
                    None => notify(cx, format!("“{}” isn’t a folder path.", typed.trim())),
                }
            }
            Side::Local => {
                let home = local_home();
                if let Some(local) = self.local.as_mut()
                    && !local.go_to(&typed, home.as_deref())
                    && let Some(error) = local.error.take()
                {
                    notify(cx, error);
                }
            }
        }
        self.focus_list(window, cx);
        cx.notify();
    }

    // Transfers

    fn add_transfer(
        &mut self,
        name: String,
        direction: Direction,
        total: u64,
    ) -> (u64, Arc<AtomicU64>, Cancel) {
        self.next_transfer += 1;
        let id = self.next_transfer;
        let done = Arc::new(AtomicU64::new(0));
        let cancel = Cancel::default();
        self.transfers.push(Transfer {
            id,
            name,
            direction,
            total,
            done: done.clone(),
            cancel: cancel.clone(),
            state: TransferState::Running,
        });
        (id, done, cancel)
    }

    fn transfer_mut(&mut self, id: u64) -> Option<&mut Transfer> {
        self.transfers.iter_mut().find(|t| t.id == id)
    }

    /// Redraws while anything is moving, for the progress bars.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self._ticker.is_some() {
            return;
        }
        self._ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_TICK).await;
                let running = this.update(cx, |this, cx| {
                    cx.notify();
                    let running = this
                        .transfers
                        .iter()
                        .any(|t| t.state == TransferState::Running);
                    if !running {
                        this._ticker = None;
                    }
                    running
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn download(&mut self, name: &str, into: PathBuf, cx: &mut Context<Self>) {
        let (Some(files), Some(dir)) = (self.files.clone(), self.dir.clone()) else {
            return;
        };
        let Some(entry) = self.entry(name).cloned() else {
            return;
        };
        let Ok(path) = dir.join(name) else {
            return;
        };
        let (id, done, cancel) =
            self.add_transfer(entry.name, Direction::Down { saved: None }, entry.size);
        let task = files.download(path, into.clone(), cancel, done);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(local) = this.local.as_mut()
                    && local.dir == into
                {
                    local.refresh();
                }
                if let Some(transfer) = this.transfer_mut(id) {
                    match result {
                        Ok(saved) => {
                            transfer.direction = Direction::Down { saved: Some(saved) };
                            transfer.state = TransferState::Done;
                        }
                        Err(error) => transfer.state = TransferState::Failed(error.to_string()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        self.tick(cx);
        cx.notify();
    }

    fn download_to(&mut self, name: String, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download Here".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.download(&name, folder, cx));
            }
        })
        .detach();
    }

    fn upload(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(into) = self.dir.clone() else {
            return;
        };
        for path in paths {
            self.start_upload(path, into.clone(), false, cx);
        }
    }

    fn start_upload(
        &mut self,
        local: PathBuf,
        into: RemotePath,
        replace: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = self.files.clone() else {
            return;
        };
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let total = std::fs::metadata(&local).map(|m| m.len()).unwrap_or(0);
        let (id, done, cancel) = self.add_transfer(
            name,
            Direction::Up {
                local: local.clone(),
                into: into.clone(),
            },
            total,
        );
        let task = files.upload(local, into.clone(), replace, cancel, done);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(transfer) = this.transfer_mut(id) {
                    transfer.state = match result {
                        Ok(_) => TransferState::Done,
                        Err(SftpError::Exists(_)) => TransferState::Exists,
                        Err(error) => TransferState::Failed(error.to_string()),
                    };
                }
                if this.dir.as_ref() == Some(&into) {
                    this.refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
        self.tick(cx);
        cx.notify();
    }

    fn pick_uploads(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                let _ = this.update(cx, |this, cx| this.upload(paths, cx));
            }
        })
        .detach();
    }

    /// Uploads again over the existing file, after the user said so.
    fn replace(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(at) = self.transfers.iter().position(|t| t.id == id) else {
            return;
        };
        let transfer = self.transfers.remove(at);
        if let Direction::Up { local, into } = transfer.direction {
            self.start_upload(local, into, true, cx);
        }
    }

    fn cancel(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(transfer) = self.transfer_mut(id) {
            transfer.cancel.cancel();
        }
        cx.notify();
    }

    fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        self.transfers.retain(|t| t.id != id);
        cx.notify();
    }

    fn clear_finished(&mut self, cx: &mut Context<Self>) {
        self.transfers.retain(|t| t.state == TransferState::Running);
        cx.notify();
    }

    /// The mouse was released: if files were dragged over the panel, they're
    /// dropped here.
    fn release(&mut self, dropping: bool, cx: &mut Context<Self>) {
        if let Some((paths, inside)) = self.dragging.take() {
            if dropping && inside {
                self.upload(paths, cx);
            }
            cx.notify();
        }
    }

    // Editing

    fn edit_input(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(text.to_owned(), window, cx);
            state
        });
        self._subscriptions =
            vec![
                cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::PressEnter { .. } => this.commit_edit(window, cx),
                        InputEvent::Blur => this.cancel_edit(cx),
                        _ => {}
                    }
                }),
            ];
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        input
    }

    fn start_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.files.is_none() {
            return;
        }
        let input = self.edit_input("New folder", window, cx);
        self.editing = Some(Editing::NewFolder(input));
        self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        cx.notify();
    }

    fn start_rename(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.edit_input(&name, window, cx);
        self.editing = Some(Editing::Rename { from: name, input });
        cx.notify();
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            self._subscriptions.clear();
            cx.notify();
        }
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(files), Some(dir)) = (self.files.clone(), self.dir.clone()) else {
            return;
        };
        let Some(editing) = self.editing.take() else {
            return;
        };
        self._subscriptions.clear();
        let (input, from) = match editing {
            Editing::NewFolder(input) => (input, None),
            Editing::Rename { from, input } => (input, Some(from)),
        };
        let name = input.read(cx).value().trim().to_owned();
        if from.as_deref() == Some(name.as_str()) {
            cx.notify();
            return;
        }
        if let Err(error) = check_name(&name) {
            window.push_notification(Notification::error(error.to_string()), cx);
            cx.notify();
            return;
        }
        let task = match &from {
            Some(from) => {
                let rename = files.rename(dir.clone(), from.clone(), name.clone());
                cx.background_executor().spawn(rename)
            }
            None => {
                let create = files.create_folder(dir.clone(), name.clone());
                cx.background_executor()
                    .spawn(async move { create.await.map(|_| ()) })
            }
        };
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.load(dir, Some(name), cx),
                Err(error) => notify(cx, error.to_string()),
            });
        })
        .detach();
        self.focus_list(window, cx);
        cx.notify();
    }

    /// Asks, then deletes `names` from the server folder shown (folders
    /// only when empty).
    fn confirm_delete(&mut self, names: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(files), Some(dir)) = (self.files.clone(), self.dir.clone()) else {
            return;
        };
        let entries: Vec<Entry> = names
            .iter()
            .filter_map(|n| self.entry(n).cloned())
            .collect();
        let title = match entries.as_slice() {
            [] => return,
            [one] => format!("Delete “{}”?", one.name),
            many => format!("Delete {} items?", many.len()),
        };
        let folders = entries
            .iter()
            .any(|e| e.kind == EntryKind::Folder && !e.link);
        let what = if folders {
            "They’re removed from the server. Only empty folders can be deleted. This can’t be undone."
        } else {
            "They’re removed from the server. This can’t be undone."
        };
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (files, dir, entries, this) =
                (files.clone(), dir.clone(), entries.clone(), this.clone());
            alert
                .title(SharedString::from(title.clone()))
                .description(what)
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let tasks: Vec<_> = entries
                        .iter()
                        .map(|entry| (entry.name.clone(), files.delete(dir.clone(), entry.clone())))
                        .collect();
                    let dir = dir.clone();
                    let this = this.clone();
                    cx.spawn(async move |cx| {
                        let mut failed = Vec::new();
                        for (name, task) in tasks {
                            if let Err(error) = task.await {
                                failed.push(format!("{name}: {error}"));
                            }
                        }
                        let _ = this.update(cx, |this, cx| {
                            if !failed.is_empty() {
                                notify(cx, format!("Couldn’t delete. {}", failed.join("; ")));
                            }
                            this.load(dir, None, cx);
                        });
                    })
                    .detach();
                    true
                })
        });
    }

    fn copy_path(&self, name: &str, cx: &mut Context<Self>) {
        if let Some(path) = self.dir.as_ref().and_then(|d| d.join(name).ok()) {
            cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
        }
    }

    fn focus_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() || self.path_edit.is_some() {
            if event.keystroke.key == "escape" {
                self.cancel_edit(cx);
                self.cancel_path_edit(cx);
                self.focus_list(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        let side = self.active;
        let m = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        let plain = !m.modified();
        let handled = match key {
            "down" | "up" if !secondary(&m) && !m.alt => {
                if let Some(listing) = self.listing_mut(side) {
                    listing.step(if key == "down" { 1 } else { -1 }, m.shift);
                }
                self.scroll_to_cursor(side);
                true
            }
            "a" if secondary(&m) && !m.shift => {
                if let Some(listing) = self.listing_mut(side) {
                    listing.select_all();
                }
                true
            }
            "l" if secondary(&m) && !m.shift => {
                self.start_path_edit(side, window, cx);
                true
            }
            "g" if secondary(&m) && m.shift => {
                self.start_path_edit(side, window, cx);
                true
            }
            "." | ">" if secondary(&m) && m.shift => {
                self.toggle_hidden(cx);
                true
            }
            "enter" if plain => {
                self.open_selection(side, cx);
                true
            }
            "e" if secondary(&m) && !m.shift && side == Side::Remote => {
                if let Some(name) = self.listing.cursor().map(str::to_owned) {
                    self.edit(&name, cx);
                }
                true
            }
            "backspace" if secondary(&m) => {
                if side == Side::Remote {
                    let names: Vec<String> = self
                        .listing
                        .selection()
                        .into_iter()
                        .map(|i| i.name.clone())
                        .collect();
                    self.confirm_delete(names, window, cx);
                }
                true
            }
            "backspace" | "left" if plain => {
                self.go_up_in(side, cx);
                true
            }
            "right" if plain => {
                let folder = self
                    .listing(side)
                    .and_then(|l| l.cursor().and_then(|c| l.item(c)))
                    .is_some_and(|i| i.folder);
                if folder {
                    self.open_selection(side, cx);
                }
                true
            }
            "escape" if plain => {
                if let Some(listing) = self.listing_mut(side) {
                    listing.clear();
                }
                true
            }
            _ => {
                // Letters jump to a name, as in the Finder.
                match &event.keystroke.key_char {
                    Some(text)
                        if !secondary(&m)
                            && !m.control
                            && !m.alt
                            && !text.trim().is_empty()
                            && text.chars().all(|c| !c.is_control()) =>
                    {
                        let text = text.clone();
                        if let Some(listing) = self.listing_mut(side) {
                            listing.type_ahead(&text, Instant::now());
                        }
                        self.scroll_to_cursor(side);
                        true
                    }
                    _ => false,
                }
            }
        };
        if handled {
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Tab: switch panes in the two-pane tab; elsewhere, the next control
    /// as usual.
    fn switch_pane(
        &mut self,
        _: &crate::sessions::SwitchPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.wide {
            window.focus_next(cx);
            return;
        }
        self.active = match self.active {
            Side::Local => Side::Remote,
            Side::Remote => Side::Local,
        };
        cx.notify();
    }

    // Rendering

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.files.is_some();
        let hidden = self.listing.show_hidden();
        h_flex()
            .h(px(40.))
            .flex_none()
            .px_3()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .child("Files"),
            )
            .child(
                Button::new("files-upload")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Upload))
                    .tooltip("Upload files… (or drop them here)")
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_uploads(cx))),
            )
            .child(
                Button::new("files-new-folder")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::FolderPlus))
                    .tooltip("New folder on the server")
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.start_new_folder(window, cx))),
            )
            .child(
                Button::new("files-hidden")
                    .ghost()
                    .small()
                    .icon(Icon::new(if hidden {
                        IconName::Eye
                    } else {
                        IconName::EyeOff
                    }))
                    .selected(hidden)
                    .tooltip(if hidden {
                        "Hide dot files (⌘⇧.)"
                    } else {
                        "Show dot files (⌘⇧.)"
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_hidden(cx))),
            )
            .child(
                Button::new("files-refresh")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::RefreshCw))
                    .tooltip("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .map(|this| {
                if self.wide {
                    this.child(
                        Button::new("files-show-terminal")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::SquareTerminal))
                            .label("Terminal")
                            .tooltip("Show the terminal")
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(FilesPanelEvent::ShowTerminal)),
                            ),
                    )
                } else {
                    this.child(
                        Button::new("files-expand")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Maximize2))
                            .tooltip("Files only, with this Mac beside the server")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FilesPanelEvent::Expand))),
                    )
                    .child(
                        Button::new("files-close")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::X))
                            .tooltip("Close Files")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FilesPanelEvent::Close))),
                    )
                }
            })
    }

    /// The path input, when `side`'s path is being typed.
    fn path_input(&self, side: Side, cx: &App) -> Option<AnyElement> {
        match &self.path_edit {
            Some((editing, input)) if *editing == side => Some(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        crate::theme::components::text_input(input, cx)
                            .xsmall()
                            .id(SharedString::from(format!("{}-path-input", side.id()))),
                    )
                    .into_any_element(),
            ),
            _ => None,
        }
    }

    fn render_path(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let dir = self.dir.clone()?;
        let theme = cx.theme().clone();
        let bar = h_flex()
            .h(px(32.))
            .flex_none()
            .px_2()
            .gap_1()
            .text_xs()
            .font_family(theme.mono_font_family.clone())
            .child(
                Button::new("files-up")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::CornerLeftUp))
                    .tooltip("Enclosing folder")
                    .disabled(dir.is_root())
                    .on_click(cx.listener(|this, _, _, cx| this.go_up(cx))),
            );
        if let Some(input) = self.path_input(Side::Remote, cx) {
            return Some(bar.child(input));
        }
        let ancestors = dir.ancestors();
        // The last few folders; earlier ones fold into "…".
        let keep = if self.wide { 6 } else { 3 };
        let shown = ancestors.len().saturating_sub(keep);
        let mut crumbs = h_flex().min_w_0().flex_none().gap_0p5().overflow_hidden();
        if shown > 0 {
            crumbs = crumbs.child(div().text_color(theme.muted_foreground).child("…/"));
        }
        for (i, path) in ancestors.into_iter().enumerate().skip(shown) {
            let label = path.name().map_or("/".to_owned(), |n| format!("{n}/"));
            let last = path == dir;
            crumbs = crumbs.child(
                div()
                    .id(("files-crumb", i))
                    .test_support()
                    .flex_none()
                    .px_0p5()
                    .rounded_sm()
                    .text_color(if last {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .when(!last, |this| {
                        this.cursor_pointer()
                            .hover(|style| style.text_color(theme.foreground))
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.load(path.clone(), None, cx))),
            );
        }
        Some(
            bar.child(crumbs)
                // The rest of the bar: click to type a path (or ⌘L).
                .child(
                    div()
                        .id("files-path-edit")
                        .test_support()
                        .flex_1()
                        .h_full()
                        .cursor_text()
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("Type a path (⌘L)")
                                .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_path_edit(Side::Remote, window, cx)
                        })),
                )
                .when(matches!(self.status, Status::Loading), |this| {
                    this.child(Spinner::new().xsmall())
                }),
        )
    }

    fn render_local_path(&self, local: &LocalPane, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let at_top = local.dir.parent().is_none();
        let bar = h_flex()
            .h(px(32.))
            .flex_none()
            .px_2()
            .gap_1()
            .text_xs()
            .font_family(theme.mono_font_family.clone())
            .child(
                Button::new("local-up")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::CornerLeftUp))
                    .tooltip("Enclosing folder")
                    .disabled(at_top)
                    .on_click(cx.listener(|this, _, _, cx| this.go_up_in(Side::Local, cx))),
            );
        match self.path_input(Side::Local, cx) {
            Some(input) => bar.child(input),
            None => bar.child(
                div()
                    .id("local-path")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .cursor_text()
                    .text_color(theme.muted_foreground)
                    .hover(|style| style.text_color(theme.foreground))
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("Type a path (⌘L)")
                            .build(window, cx)
                    })
                    .child(div().truncate().child(local.dir.display().to_string()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start_path_edit(Side::Local, window, cx)
                    })),
            ),
        }
    }

    fn pane_title(&self, side: Side, title: &'static str, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let active = self.wide && self.active == side;
        div()
            .flex_none()
            .px_3()
            .pt_2()
            .text_xs()
            .text_color(if active {
                theme.foreground
            } else {
                theme.muted_foreground
            })
            .child(title.to_uppercase())
    }

    /// Name / Size / Modified headings; click to sort.
    fn render_columns(&self, side: Side, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let sort = self.listing(side).map(Listing::sort).unwrap_or_default();
        let heading = |column: Column, label: &'static str, cx: &mut Context<Self>| {
            let sorted = sort.column == column;
            let id = SharedString::from(format!("{}-sort-{}", side.id(), label.to_lowercase()));
            h_flex()
                .id(id)
                .test_support()
                .gap_0p5()
                .cursor_pointer()
                // Sizes line up on the right, under their heading.
                .when(column == Column::Size, |this| this.justify_end())
                .text_color(if sorted {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .hover(|style| style.text_color(theme.foreground))
                .child(label)
                .when(sorted, |this| {
                    this.child(
                        Icon::new(if sort.descending {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronUp
                        })
                        .xsmall(),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.sort_by(side, column, cx)))
        };
        h_flex()
            .h(px(24.))
            .flex_none()
            .px_3()
            .gap_2()
            .text_xs()
            .border_b_1()
            .border_color(theme.border)
            .child(div().w(px(16.)).flex_none())
            .child(heading(Column::Name, "Name", cx).flex_1().min_w_0())
            .child(
                heading(Column::Size, "Size", cx)
                    .w(px(SIZE_WIDTH))
                    .flex_none(),
            )
            .when(self.wide, |this| {
                this.child(
                    heading(Column::Modified, "Modified", cx)
                        .w(px(DATE_WIDTH))
                        .flex_none(),
                )
            })
    }

    /// A row's icon, name (or `name_slot`), size and date.
    fn row_cells(&self, item: &Item, name_slot: Option<AnyElement>, cx: &App) -> Vec<AnyElement> {
        let theme = cx.theme();
        let icon = match (item.folder, item.link) {
            (true, false) => IconName::Folder,
            (true, true) => IconName::FolderSymlink,
            (false, true) => IconName::FileSymlink,
            (false, false) => IconName::File,
        };
        let mut cells = vec![
            Icon::new(icon)
                .small()
                .text_color(if item.folder {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .into_any_element(),
            name_slot.unwrap_or_else(|| {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(item.hidden(), |this| this.opacity(0.7))
                    .child(item.name.clone())
                    .into_any_element()
            }),
            div()
                .w(px(SIZE_WIDTH))
                .flex_none()
                .flex()
                .justify_end()
                .text_xs()
                .text_color(theme.muted_foreground)
                .children(item.file.then(|| human_size(item.size)))
                .into_any_element(),
        ];
        if self.wide {
            cells.push(
                div()
                    .w(px(DATE_WIDTH))
                    .flex_none()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .children(item.modified.map(short_date))
                    .into_any_element(),
            );
        }
        cells
    }

    fn row_shell(&self, side: Side, item: &Item, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
        let theme = cx.theme();
        let selected = self
            .listing(side)
            .is_some_and(|l| l.is_selected(&item.name));
        // The active pane's selection is strong; the other's is muted.
        let strong = !self.wide || self.active == side;
        h_flex()
            .id(SharedString::from(format!(
                "{}-{}",
                side.row_prefix(),
                item.name
            )))
            .h(px(ROW_HEIGHT))
            .flex_none()
            .px_3()
            .gap_2()
            .text_sm()
            .cursor_pointer()
            .when(selected, |this| {
                this.bg(if strong {
                    theme.list_active
                } else {
                    theme.list_hover
                })
            })
            .when(!selected, |this| {
                this.hover(|style| style.bg(theme.list_hover))
            })
    }

    fn render_row(&self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let name = item.name.clone();
        let editing = match &self.editing {
            Some(Editing::Rename { from, input }) if *from == name => Some(input.clone()),
            _ => None,
        };
        let name_slot = editing.map(|input| {
            div()
                .flex_1()
                .min_w_0()
                .child(crate::theme::components::text_input(&input, cx).xsmall())
                .into_any_element()
        });
        let cells = self.row_cells(item, name_slot, cx);
        let weak = cx.entity().downgrade();
        let is_file = item.file;
        let dragged = DraggedFile::Remote(self.remote_targets(&name));
        let targets = self.remote_targets(&name);
        let many = targets.len() > 1;
        self.row_shell(Side::Remote, item, cx)
            .test_support()
            .children(cells)
            .when(is_file, |this| {
                this.on_drag(dragged, |dragged, _, _, cx| {
                    let label = dragged.label();
                    cx.new(|_| DragChip(label))
                })
            })
            .on_click(cx.listener({
                let name = name.clone();
                move |this, event: &ClickEvent, window, cx| {
                    this.active = Side::Remote;
                    this.focus_list(window, cx);
                    if event.click_count() >= 2 {
                        this.listing.pick(&name, Pick::Only);
                        this.open_selection(Side::Remote, cx);
                    } else {
                        this.listing.pick(&name, pick_of(event.modifiers()));
                    }
                    cx.notify();
                }
            }))
            .context_menu(move |menu, _, _| {
                let action = |weak: &WeakEntity<FilesPanel>,
                              name: &str,
                              f: fn(
                    &mut FilesPanel,
                    String,
                    &mut Window,
                    &mut Context<FilesPanel>,
                )| {
                    let (weak, name) = (weak.clone(), name.to_owned());
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        let _ = weak.update(cx, |this, cx| f(this, name.clone(), window, cx));
                    }
                };
                let menu = if many {
                    menu.item(
                        PopupMenuItem::new(format!("Download {} Items", targets.len()))
                            .icon(Icon::new(IconName::Download))
                            .on_click(action(&weak, &name, |this, name, _, cx| {
                                let names = this.remote_targets(&name);
                                let into = this.download_target(cx);
                                this.download_many(names, into, cx)
                            })),
                    )
                } else if is_file {
                    menu.item(
                        PopupMenuItem::new("Edit")
                            .icon(Icon::new(IconName::SquarePen))
                            .on_click(action(&weak, &name, |this, name, _, cx| {
                                this.edit(&name, cx)
                            })),
                    )
                    .item(
                        PopupMenuItem::new("Download")
                            .icon(Icon::new(IconName::Download))
                            .on_click(action(&weak, &name, |this, name, _, cx| {
                                let into = this.download_target(cx);
                                this.download(&name, into, cx)
                            })),
                    )
                    .item(PopupMenuItem::new("Download to…").on_click(action(
                        &weak,
                        &name,
                        |this, name, _, cx| this.download_to(name, cx),
                    )))
                } else {
                    menu.item(
                        PopupMenuItem::new("Open")
                            .icon(Icon::new(IconName::FolderOpen))
                            .on_click(action(&weak, &name, |this, name, _, cx| {
                                this.open_entry(&name, cx)
                            })),
                    )
                };
                let menu = if many {
                    menu
                } else {
                    menu.separator()
                        .item(
                            PopupMenuItem::new("Rename…")
                                .icon(Icon::new(IconName::Pencil))
                                .on_click(action(&weak, &name, |this, name, window, cx| {
                                    this.start_rename(name, window, cx)
                                })),
                        )
                        .item(
                            PopupMenuItem::new("Copy Path")
                                .icon(Icon::new(IconName::Copy))
                                .on_click(action(&weak, &name, |this, name, _, cx| {
                                    this.copy_path(&name, cx)
                                })),
                        )
                };
                menu.separator().item(
                    PopupMenuItem::new(if many {
                        format!("Delete {} Items…", targets.len())
                    } else {
                        "Delete…".to_owned()
                    })
                    .danger()
                    .on_click(action(
                        &weak,
                        &name,
                        |this, name, window, cx| {
                            let names = this.remote_targets(&name);
                            this.confirm_delete(names, window, cx)
                        },
                    )),
                )
            })
            .into_any_element()
    }

    fn render_local_row(&self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let name = item.name.clone();
        let cells = self.row_cells(item, None, cx);
        let dragged = DraggedFile::Local(self.local_targets(&name));
        self.row_shell(Side::Local, item, cx)
            .test_support()
            .children(cells)
            .when(item.file, |this| {
                this.on_drag(dragged, |dragged, _, _, cx| {
                    let label = dragged.label();
                    cx.new(|_| DragChip(label))
                })
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.active = Side::Local;
                this.focus_list(window, cx);
                if let Some(local) = this.local.as_mut() {
                    if event.click_count() >= 2 {
                        local.listing.pick(&name, Pick::Only);
                    } else {
                        local.listing.pick(&name, pick_of(event.modifiers()));
                    }
                }
                if event.click_count() >= 2 {
                    this.open_selection(Side::Local, cx);
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// This computer's side of a full-width tab.
    fn render_local(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(local) = &self.local else {
            return div().into_any_element();
        };
        let rows: Vec<AnyElement> = local
            .listing
            .visible()
            .map(|item| self.render_local_row(item, cx))
            .collect();
        let drop_bg = theme.drop_target;
        v_flex()
            .id("files-local")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, _, cx| this.activate(Side::Local, cx)),
            )
            // Rows dragged from the server download here.
            .drag_over::<DraggedFile>(move |style, dragged, _, _| match dragged {
                DraggedFile::Remote(_) => style.bg(drop_bg),
                DraggedFile::Local(_) => style,
            })
            .on_drop(cx.listener(|this, dragged: &DraggedFile, _, cx| {
                if let (DraggedFile::Remote(names), Some(local)) = (dragged, &this.local) {
                    let into = local.dir.clone();
                    this.download_many(names.clone(), into, cx);
                }
            }))
            .child(self.pane_title(Side::Local, "This Mac", cx))
            .child(self.render_local_path(local, cx))
            .child(self.render_columns(Side::Local, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        v_flex()
                            .id("local-scroll")
                            .test_support()
                            .size_full()
                            .py_1()
                            .overflow_y_scroll()
                            .track_scroll(&local.scroll)
                            .children(rows)
                            .when(local.listing.is_empty(), |this| {
                                this.child(
                                    div()
                                        .p_6()
                                        .text_sm()
                                        .text_center()
                                        .text_color(theme.muted_foreground)
                                        .child("Empty folder"),
                                )
                            }),
                    )
                    .vertical_scrollbar(&local.scroll),
            )
            .into_any_element()
    }

    /// Between the panes: copy the selection across.
    fn render_copy_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let ready = self.files.is_some();
        let up = self
            .local
            .as_ref()
            .is_some_and(|l| l.listing.selection().iter().any(|i| i.file));
        let down = self.listing.selection().iter().any(|i| i.file);
        v_flex()
            .w(px(40.))
            .flex_none()
            .h_full()
            .items_center()
            .justify_center()
            .gap_2()
            .border_l_1()
            .border_r_1()
            .border_color(theme.border)
            .child(
                Button::new("files-copy-up")
                    .small()
                    .icon(Icon::new(IconName::ArrowRight))
                    .tooltip("Upload the selected files to the server")
                    .disabled(!(ready && up))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_up(cx))),
            )
            .child(
                Button::new("files-copy-down")
                    .small()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .tooltip("Download the selected files to this Mac")
                    .disabled(!(ready && down))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_down(cx))),
            )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        if let Status::Offline(reason) = &self.status {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .p_6()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(reason.clone())
                .when(self.input.is_some(), |this| {
                    this.child(
                        Button::new("files-retry")
                            .small()
                            .label("Try Again")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                })
                .into_any_element();
        }
        if matches!(self.status, Status::Opening) {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Spinner::new())
                .into_any_element();
        }
        let new_folder = match &self.editing {
            Some(Editing::NewFolder(input)) => Some(
                h_flex()
                    .h(px(32.))
                    .flex_none()
                    .px_3()
                    .gap_2()
                    .child(Icon::new(IconName::FolderPlus).small())
                    .child(
                        div()
                            .flex_1()
                            .child(crate::theme::components::text_input(input, cx).xsmall()),
                    ),
            ),
            _ => None,
        };
        let items: Vec<Item> = self.listing.visible().cloned().collect();
        let rows: Vec<AnyElement> = items.iter().map(|item| self.render_row(item, cx)).collect();
        let empty = rows.is_empty() && new_folder.is_none();
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .child(
                v_flex()
                    .id("files-scroll")
                    .test_support()
                    .size_full()
                    .py_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(new_folder)
                    .children(rows)
                    .when(empty, |this| {
                        this.child(
                            div()
                                .p_6()
                                .text_sm()
                                .text_center()
                                .text_color(theme.muted_foreground)
                                .child("This folder is empty. Drop files here to upload."),
                        )
                    }),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }

    fn render_transfer(&self, transfer: &Transfer, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let id = transfer.id;
        let done = transfer.done.load(Ordering::Relaxed);
        let fraction = if transfer.total == 0 {
            if transfer.state == TransferState::Done {
                1.
            } else {
                0.
            }
        } else {
            (done as f32 / transfer.total as f32).clamp(0., 1.)
        };
        let upload = matches!(transfer.direction, Direction::Up { .. });
        let detail: SharedString = match &transfer.state {
            TransferState::Running => {
                format!("{} of {}", human_size(done), human_size(transfer.total)).into()
            }
            TransferState::Done if upload => "Uploaded".into(),
            TransferState::Done => "Downloaded".into(),
            TransferState::Failed(reason) => reason.clone().into(),
            TransferState::Exists => "A file with this name exists.".into(),
        };
        let failed = matches!(transfer.state, TransferState::Failed(_));
        let saved = match &transfer.direction {
            Direction::Down { saved: Some(path) } => Some(path.clone()),
            _ => None,
        };
        v_flex()
            .id(("transfer", id as usize))
            .test_support()
            .gap_1()
            .px_3()
            .py_1p5()
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        Icon::new(if upload {
                            IconName::ArrowUp
                        } else {
                            IconName::ArrowDown
                        })
                        .xsmall()
                        .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(transfer.name.clone()),
                    )
                    .map(|this| match &transfer.state {
                        TransferState::Running => this.child(
                            Button::new(("transfer-cancel", id as usize))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .tooltip("Cancel")
                                .on_click(cx.listener(move |this, _, _, cx| this.cancel(id, cx))),
                        ),
                        TransferState::Exists => this
                            .child(
                                Button::new(("transfer-replace", id as usize))
                                    .xsmall()
                                    .label("Replace")
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.replace(id, cx)),
                                    ),
                            )
                            .child(
                                Button::new(("transfer-skip", id as usize))
                                    .ghost()
                                    .xsmall()
                                    .label("Skip")
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.dismiss(id, cx)),
                                    ),
                            ),
                        _ => this
                            .children(saved.map(|path| {
                                Button::new(("transfer-reveal", id as usize))
                                    .ghost()
                                    .xsmall()
                                    .label("Show")
                                    .tooltip("Show in Finder")
                                    .on_click(move |_, _, cx| cx.reveal_path(&path))
                            }))
                            .child(
                                Button::new(("transfer-dismiss", id as usize))
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(IconName::X))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.dismiss(id, cx)),
                                    ),
                            ),
                    }),
            )
            .child(
                div()
                    .h(px(3.))
                    .w_full()
                    .rounded_full()
                    .bg(theme.border)
                    .child(
                        div()
                            .h_full()
                            .w(gpui_kit::relative(fraction))
                            .rounded_full()
                            .bg(if failed { theme.danger } else { theme.primary }),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .truncate()
                    .text_color(if failed {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    })
                    .child(detail),
            )
    }

    fn render_transfers(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.transfers.is_empty() {
            return None;
        }
        let finished = self
            .transfers
            .iter()
            .any(|t| t.state != TransferState::Running);
        let rows: Vec<AnyElement> = self
            .transfers
            .iter()
            .rev()
            .take(5)
            .map(|t| self.render_transfer(t, cx).into_any_element())
            .collect();
        Some(
            v_flex()
                .flex_none()
                .border_t_1()
                .border_color(cx.theme().border)
                .py_1()
                .child(
                    h_flex()
                        .px_3()
                        .h(px(24.))
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(div().flex_1().child("Transfers"))
                        .when(finished, |this| {
                            this.child(
                                Button::new("transfers-clear")
                                    .ghost()
                                    .xsmall()
                                    .label("Clear")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.clear_finished(cx)),
                                    ),
                            )
                        }),
                )
                .children(rows),
        )
    }
}

impl Render for FilesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.dragging.is_some() && !cx.has_active_drag() {
            // The drag left the window without a drop.
            self.dragging = None;
        }
        let theme = cx.theme().clone();
        let can_drop = self.files.is_some();
        let dragging_over = self.dragging.as_ref().is_some_and(|d| d.1);
        let weak = cx.entity().downgrade();
        let finder = can_drop.then(|| {
            cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                let inside = event.bounds.contains(&event.event.position);
                let paths = event.drag(cx).paths().to_vec();
                if this.dragging.as_ref().map(|d| d.1) != Some(inside) {
                    cx.notify();
                }
                this.dragging = Some((paths, inside));
            })
        });
        let drop_bg = theme.drop_target;
        let remote = v_flex()
            .id("files-remote")
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, _, cx| this.activate(Side::Remote, cx)),
            )
            // GPUI ignores hover (and so `on_drop`) while the last input was
            // the keyboard, which is the case after typing in the terminal
            // and then dragging from the Finder. Track Finder drags and the
            // release ourselves instead (see `release`).
            .when_some(finder, |this, listener| this.on_drag_move(listener))
            .when(dragging_over, |this| this.bg(theme.drop_target))
            // Rows dragged from the local pane upload here.
            .drag_over::<DraggedFile>(move |style, dragged, _, _| match dragged {
                DraggedFile::Local(_) => style.bg(drop_bg),
                DraggedFile::Remote(_) => style,
            })
            .on_drop(cx.listener(|this, dragged: &DraggedFile, _, cx| {
                if let DraggedFile::Local(paths) = dragged {
                    this.upload_files(paths.clone(), cx);
                }
            }))
            .when(self.wide, |this| {
                this.child(self.pane_title(Side::Remote, "Server", cx))
            })
            .children(self.render_path(cx))
            .when(self.dir.is_some(), |this| {
                this.child(self.render_columns(Side::Remote, cx))
            })
            .child(self.render_list(cx));
        let body = if self.wide {
            // Stretch, not h_flex's centring: each column takes the body's
            // height and scrolls inside it.
            h_flex()
                .items_stretch()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(self.render_local(cx))
                .child(self.render_copy_buttons(cx))
                .child(remote)
                .into_any_element()
        } else {
            remote.into_any_element()
        };
        v_flex()
            .id("files-panel")
            .test_support()
            .track_focus(&self.focus)
            .key_context(crate::sessions::FILES_CONTEXT)
            .map(|this| {
                if self.wide {
                    this.flex_1().w_full()
                } else {
                    this.w(px(WIDTH))
                        .flex_none()
                        .border_l_1()
                        .border_color(theme.border)
                }
            })
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .bg(crate::theme::colors::colors(cx).surface)
            .on_action(cx.listener(Self::switch_pane))
            .on_key_down(cx.listener(Self::on_key_down))
            .when(can_drop, |this| {
                this.child(
                    gpui_kit::canvas(
                        |_, _, _| {},
                        move |_, _, window, _| {
                            let weak = weak.clone();
                            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture {
                                    let dropping = cx.has_active_drag();
                                    let _ = weak.update(cx, |this, cx| this.release(dropping, cx));
                                }
                            });
                        },
                    )
                    .absolute()
                    .size_0(),
                )
            })
            .child(self.render_header(cx))
            .child(body)
            .children(self.render_transfers(cx))
    }
}

fn notify(cx: &mut App, message: String) {
    if let Some(window) = cx.active_window() {
        let _ = window.update(cx, |_, window, cx| {
            window.push_notification(Notification::error(message), cx);
        });
    }
}

fn skipped_message(folders: usize) -> String {
    if folders == 1 {
        "Folders aren’t copied yet; one was skipped.".into()
    } else {
        format!("Folders aren’t copied yet; {folders} were skipped.")
    }
}

/// The user's home folder on this computer.
fn local_home() -> Option<PathBuf> {
    directories::UserDirs::new().map(|dirs| dirs.home_dir().to_path_buf())
}
