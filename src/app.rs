use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use ratatui_image::picker::Picker;
use vt100::MouseProtocolMode;

use crate::config::AppPaths;
use crate::data::context::{
    read_statusline_snapshot, ContextEngine, ContextSummary, StatusLineSnapshot,
};
use crate::data::conversations::{
    delete_cli_conversation, find_newest_active_cli_conversation, rename_conversation,
    ConversationItem, ConversationStore, ListScope, ProjectGroup,
};
use crate::data::export::export_conversation;
use crate::data::quota::{
    fetch_agy_quota, has_expired_quota_reset, quota_data_from_statusline, resolve_agy_executable,
    QuotaData, QUOTA_REFRESH_INTERVAL_MS,
};
use crate::data::{file_fingerprint, is_valid_id, now_ms};
use crate::keymap::{
    apply_input_edit, map_key_event, map_text_input_key, Action, Focus, InputEdit, KeyOutcome,
};
use crate::pty::importer::{DesktopImporter, ImportStepAction};
use crate::pty::session::PtySession;
use crate::pty::terminal::format_passthrough_for_terminal;
use crate::pty::{encode_key_event, encode_mouse_event, encode_paste};
use crate::system::clipboard::{self, ClipboardContent};
use crate::system::portal::{self, PortalOutcome};
use crate::ui::clip_preview::{ClipPreviewOutcome, ClipPreviewState};
use crate::ui::composer::{ComposerOutcome, ComposerState};
use crate::ui::copy_mode::{CopyModeState, CopyOutcome};
use crate::ui::modals::ModalState;
use crate::ui::sidebar::{flatten_tree, SidebarRow};
use crate::ui::text_input::TextInput;
use crate::ui::{self, LayoutRects};

const DEFAULT_SIDEBAR_WIDTH: u16 = 44;
const POLL_INTERVAL: Duration = Duration::from_millis(750);
const EVENT_TICK: Duration = Duration::from_millis(16);
const STATUS_TTL: Duration = Duration::from_secs(4);

pub enum BgResult {
    Deleted {
        id: String,
        result: std::result::Result<(), String>,
    },
    PickedFolder(PortalOutcome<PathBuf>),
    PickedFiles(PortalOutcome<Vec<PathBuf>>),
    LoadedClipboard(ClipboardContent),
    Exported {
        status: String,
    },
}

pub struct App {
    pub paths: AppPaths,
    store: ConversationStore,
    context_engine: ContextEngine,
    pub groups: Vec<ProjectGroup>,
    pub rows: Vec<SidebarRow>,
    pub collapsed: HashSet<String>,
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub active_conv_id: Option<String>,
    pub scope: ListScope,
    pub search_mode: bool,
    pub search_input: TextInput,
    pub focus: Focus,
    pub sidebar_width: u16,
    dragging_divider: bool,
    pub context: ContextSummary,
    pub quota_data: QuotaData,
    last_available_quota: Option<QuotaData>,
    pub quota_updated_at: i64,
    pub quota_refreshing: bool,
    quota_tx: mpsc::Sender<QuotaData>,
    quota_rx: mpsc::Receiver<QuotaData>,
    bg_tx: mpsc::Sender<BgResult>,
    bg_rx: mpsc::Receiver<BgResult>,
    pub exporting: bool,
    pub status_msg: Option<(String, Instant)>,
    pub layout: LayoutRects,
    pub pty_session: Option<PtySession>,
    statusline_cache: Option<(String, StatusLineSnapshot)>,
    pub composer_open: bool,
    pub composer: ComposerState,
    composer_drafts: HashMap<String, ComposerState>,
    pub copy_mode: Option<CopyModeState>,
    image_picker: Picker,
    pub clip_preview: Option<ClipPreviewState>,
    picking_files: bool,
    loading_clipboard: bool,
    pending_osc52: Option<String>,
    pending_passthrough: Vec<Vec<u8>>,
    pub modal: Option<ModalState>,
    pub importing_desktop_id: Option<String>,
    pub tracking_new_session: bool,
    importer: Option<DesktopImporter>,
    pub should_quit: bool,
    last_poll: Instant,
    last_quota_fetch: Instant,
}

impl App {
    pub fn new(paths: AppPaths, spawn_background_quota: bool) -> Self {
        let (quota_tx, quota_rx) = mpsc::channel();
        let (bg_tx, bg_rx) = mpsc::channel();
        let store = ConversationStore::new(paths.clone());
        let context_engine = ContextEngine::new(paths.clone());
        let now = Instant::now();

        let mut app = Self {
            paths,
            store,
            context_engine,
            groups: Vec::new(),
            rows: Vec::new(),
            collapsed: HashSet::new(),
            selected_idx: 0,
            scroll_offset: 0,
            active_conv_id: None,
            scope: ListScope::Cli,
            search_mode: false,
            search_input: TextInput::new(),
            focus: Focus::Sidebar,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            dragging_divider: false,
            context: ContextSummary::default(),
            quota_data: QuotaData::default(),
            last_available_quota: None,
            quota_updated_at: 0,
            quota_refreshing: false,
            quota_tx,
            quota_rx,
            bg_tx,
            bg_rx,
            exporting: false,
            status_msg: None,
            layout: LayoutRects::default(),
            pty_session: None,
            statusline_cache: None,
            composer_open: false,
            composer: ComposerState::new(),
            composer_drafts: HashMap::new(),
            copy_mode: None,
            image_picker: Picker::halfblocks(),
            clip_preview: None,
            picking_files: false,
            loading_clipboard: false,
            pending_osc52: None,
            pending_passthrough: Vec::new(),
            modal: None,
            importing_desktop_id: None,
            tracking_new_session: false,
            importer: None,
            should_quit: false,
            last_poll: now,
            last_quota_fetch: now,
        };
        app.refresh_data();
        if spawn_background_quota {
            app.trigger_quota_refresh();
        }
        app
    }

    pub fn set_image_picker(&mut self, picker: Picker) {
        self.image_picker = picker;
    }

    pub fn effective_quota(&self) -> &QuotaData {
        if self.quota_data.available {
            &self.quota_data
        } else if let Some(ref cached) = self.last_available_quota {
            cached
        } else {
            &self.quota_data
        }
    }

    pub fn flash_status(&mut self, msg: impl Into<String>) {
        self.status_msg = Some((msg.into(), Instant::now()));
    }

    pub fn trigger_quota_refresh(&mut self) {
        if self.quota_refreshing {
            return;
        }
        self.quota_refreshing = true;
        self.last_quota_fetch = Instant::now();
        let tx = self.quota_tx.clone();
        thread::spawn(move || {
            let result = fetch_agy_quota(None, 15_000);
            let _ = tx.send(result);
        });
    }

    fn selected_row_key(&self) -> Option<String> {
        match self.rows.get(self.selected_idx) {
            Some(SidebarRow::Conversation { item, .. }) => Some(format!("conv:{}", item.id)),
            Some(SidebarRow::Project { key, .. }) => Some(format!("proj:{key}")),
            None => None,
        }
    }

    fn selected_conversation(&self) -> Option<ConversationItem> {
        match self.rows.get(self.selected_idx) {
            Some(SidebarRow::Conversation { item, .. }) => Some(item.clone()),
            _ => None,
        }
    }

    fn selected_project_context(&self) -> (Option<PathBuf>, String) {
        match self.rows.get(self.selected_idx) {
            Some(SidebarRow::Project { dir, name, .. }) => (dir.clone(), name.clone()),
            Some(SidebarRow::Conversation { item, .. }) => {
                (item.project_dir.clone(), item.project_name.clone())
            }
            None => (None, "No Project".to_string()),
        }
    }

    pub fn refresh_data(&mut self) {
        let prev_key = self.selected_row_key();
        self.groups = self.store.list(self.scope, self.search_input.as_str());
        self.rows = flatten_tree(&self.groups, &self.collapsed);

        if let Some(target_key) = prev_key {
            if let Some(new_idx) = self.rows.iter().position(|r| match r {
                SidebarRow::Conversation { item, .. } => format!("conv:{}", item.id) == target_key,
                SidebarRow::Project { key, .. } => format!("proj:{key}") == target_key,
            }) {
                self.selected_idx = new_idx;
            }
        }
        if !self.rows.is_empty() {
            self.selected_idx = self.selected_idx.min(self.rows.len() - 1);
        } else {
            self.selected_idx = 0;
        }

        self.refresh_context();
    }

    fn apply_live_quota_from_statusline(&mut self, snap: &StatusLineSnapshot) -> bool {
        let now = now_ms();
        let fallback_plan = self.effective_quota().plan.clone();
        let Some(live_q) = quota_data_from_statusline(snap, now, fallback_plan.as_deref()) else {
            return false;
        };
        self.last_available_quota = Some(live_q.clone());
        self.quota_data = live_q;
        self.quota_updated_at = now;
        self.last_quota_fetch = Instant::now();
        true
    }

    /// Đọc snapshot `statusLine` live của phiên PTY đang chạy kèm cache theo `mtime:size`.
    fn read_live_statusline(&mut self) -> (Option<StatusLineSnapshot>, bool) {
        let Some(path) = self
            .pty_session
            .as_ref()
            .and_then(PtySession::statusline_path)
        else {
            return (None, false);
        };
        let fp = file_fingerprint(path);
        if fp.is_empty() {
            return (None, false);
        }
        if let Some((ref cached_fp, ref snap)) = self.statusline_cache {
            if cached_fp == &fp {
                return (Some(snap.clone()), false);
            }
        }
        let Some(snap) = read_statusline_snapshot(path) else {
            return (None, false);
        };
        self.statusline_cache = Some((fp, snap.clone()));
        self.apply_live_quota_from_statusline(&snap);
        (Some(snap), true)
    }

    fn refresh_context(&mut self) {
        let (live_snap, _) = if self.pty_session.is_some() {
            self.read_live_statusline()
        } else {
            (None, false)
        };

        if self.active_conv_id.is_none() && self.tracking_new_session && self.pty_session.is_some()
        {
            let mut summary = self.context_engine.read(None, None);
            if let Some(ref snap) = live_snap {
                summary.apply_statusline(snap);
            }
            self.context = summary;
            return;
        }

        let target_id = self.active_conv_id.as_deref().or_else(|| {
            self.rows.get(self.selected_idx).and_then(|r| match r {
                SidebarRow::Conversation { item, .. } => Some(item.id.as_str()),
                SidebarRow::Project { .. } => None,
            })
        });

        let Some(id) = target_id else {
            self.context = self.context_engine.read(None, None);
            return;
        };

        let is_desktop = self
            .groups
            .iter()
            .flat_map(|g| g.conversations.iter())
            .find(|c| c.id == id)
            .is_some_and(|c| c.is_desktop);
        let data_dir = if is_desktop {
            &self.paths.desktop_dir
        } else {
            &self.paths.cli_dir
        };
        let mut summary = self.context_engine.read(Some(id), Some(data_dir));
        if self.active_conv_id.as_deref() == Some(id) {
            if let Some(ref snap) = live_snap {
                let sl_id = snap.conversation_id.trim();
                if sl_id.is_empty() || sl_id == id {
                    summary.apply_statusline(snap);
                }
            }
        }
        self.context = summary;
    }

    fn pty_dimensions(&self) -> (u16, u16) {
        let inner = self.layout.agent_inner;
        if inner.width >= 10 && inner.height >= 4 {
            (inner.height, inner.width)
        } else {
            (30, 80)
        }
    }

    fn active_draft_key(&self) -> Option<String> {
        self.active_conv_id
            .clone()
            .or_else(|| self.pty_session.as_ref().map(|_| "__new__".to_string()))
    }

    fn save_current_draft(&mut self) {
        let Some(key) = self.active_draft_key() else {
            return;
        };
        if self.composer.is_empty() {
            self.composer_drafts.remove(&key);
        } else {
            self.composer_drafts.insert(key, self.composer.clone());
        }
    }

    fn load_draft_for(&mut self, key: &str) {
        self.composer = self
            .composer_drafts
            .get(key)
            .cloned()
            .unwrap_or_else(ComposerState::new);
        self.composer_open = false;
    }

    fn migrate_new_draft_to(&mut self, new_id: &str) {
        if let Some(draft) = self.composer_drafts.remove("__new__") {
            self.composer_drafts
                .entry(new_id.to_string())
                .or_insert(draft);
        }
    }

    pub fn close_pty_session(&mut self) {
        self.save_current_draft();
        if let Some(ref mut session) = self.pty_session {
            self.pending_passthrough.extend(session.take_passthrough());
            session.shutdown();
        }
        self.pty_session = None;
        self.statusline_cache = None;
        self.composer_open = false;
        self.composer = ComposerState::new();
        self.copy_mode = None;
        self.active_conv_id = None;
        self.importing_desktop_id = None;
        self.tracking_new_session = false;
        self.importer = None;
    }

    pub fn open_cli_session(&mut self, conv_id: &str, project_dir: Option<&Path>) {
        self.close_pty_session();
        let (rows, cols) = self.pty_dimensions();
        match PtySession::spawn_agy(&self.paths, Some(conv_id), project_dir, rows, cols) {
            Ok(session) => {
                self.pty_session = Some(session);
                self.active_conv_id = Some(conv_id.to_string());
                self.load_draft_for(conv_id);
                self.focus = Focus::Agent;
                self.refresh_context();
            }
            Err(err) => {
                self.flash_status(format!("Failed to launch agy: {err}"));
            }
        }
    }

    pub fn open_new_session(&mut self, project_dir: Option<&Path>) {
        self.close_pty_session();
        let (rows, cols) = self.pty_dimensions();
        match PtySession::spawn_agy(&self.paths, None, project_dir, rows, cols) {
            Ok(session) => {
                self.pty_session = Some(session);
                self.active_conv_id = None;
                self.composer = ComposerState::new();
                self.composer_open = false;
                self.tracking_new_session = true;
                self.focus = Focus::Agent;
                self.refresh_context();
                self.flash_status("Started new conversation");
            }
            Err(err) => {
                self.flash_status(format!("Failed to start new chat: {err}"));
            }
        }
    }

    pub fn start_desktop_import(&mut self, item: ConversationItem) {
        self.close_pty_session();
        let (rows, cols) = self.pty_dimensions();
        match PtySession::spawn_agy(&self.paths, None, item.project_dir.as_deref(), rows, cols) {
            Ok(session) => {
                let query_title = if item.raw_title.is_empty() {
                    item.title.as_str()
                } else {
                    item.raw_title.as_str()
                };
                self.importer = Some(DesktopImporter::new(&item.id, query_title));
                self.importing_desktop_id = Some(item.id);
                self.pty_session = Some(session);
                self.active_conv_id = None;
                self.focus = Focus::Agent;
                self.flash_status("Importing from Desktop…");
            }
            Err(err) => {
                self.flash_status(format!("Failed to start import: {err}"));
            }
        }
    }

    fn move_selection(&mut self, delta: isize) {
        if self.rows.is_empty() {
            self.selected_idx = 0;
            return;
        }
        let max_idx = (self.rows.len() - 1) as isize;
        let next = (self.selected_idx as isize + delta).clamp(0, max_idx) as usize;
        if next != self.selected_idx {
            self.selected_idx = next;
            self.refresh_context();
        }
    }

    fn open_or_focus_cli_session(&mut self, conv_id: &str, project_dir: Option<&Path>) {
        if self.pty_session.is_some() && self.active_conv_id.as_deref() == Some(conv_id) {
            self.focus = Focus::Agent;
        } else {
            self.open_cli_session(conv_id, project_dir);
        }
    }

    fn activate_selected(&mut self) {
        let Some(row) = self.rows.get(self.selected_idx).cloned() else {
            return;
        };
        match row {
            SidebarRow::Project { key, collapsed, .. } => {
                if collapsed {
                    self.collapsed.remove(&key);
                } else {
                    self.collapsed.insert(key);
                }
                self.refresh_data();
            }
            SidebarRow::Conversation { item, .. } => {
                if item.is_desktop {
                    if let Some(clone_id) = self.store.find_cli_clone_for_desktop(&item.id) {
                        self.open_or_focus_cli_session(&clone_id, item.project_dir.as_deref());
                    } else {
                        self.modal = Some(ModalState::ImportConfirm { item });
                    }
                } else {
                    self.open_or_focus_cli_session(&item.id, item.project_dir.as_deref());
                }
            }
        }
    }

    fn apply_search_edit(&mut self, edit: InputEdit) {
        apply_input_edit(&mut self.search_input, edit);
        self.refresh_data();
    }

    fn start_export(&mut self, item: ConversationItem) {
        if self.exporting {
            return;
        }
        self.exporting = true;
        self.flash_status("Exporting Markdown…");
        let paths = self.paths.clone();
        let tx = self.bg_tx.clone();
        thread::spawn(move || {
            let status = match export_conversation(&paths, &item) {
                Err(err) => format!("Export error: {err}"),
                Ok(exported) => {
                    match portal::save_markdown_file(&exported.filename, "Lưu đoạn chat (.md)")
                    {
                        PortalOutcome::Selected(dest) => match fs::write(&dest, &exported.markdown)
                        {
                            Ok(()) => {
                                let name = dest
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or(&exported.filename);
                                format!("Saved {name} ({} turns)", exported.turn_count)
                            }
                            Err(err) => format!("Save failed: {err}"),
                        },
                        PortalOutcome::Cancelled => "Export cancelled".to_string(),
                        PortalOutcome::Unavailable(reason) => {
                            format!("Save dialog failed: {reason}")
                        }
                    }
                }
            };
            let _ = tx.send(BgResult::Exported { status });
        });
    }

    fn close_active_pty_for(&mut self, conv_id: &str) {
        if self.active_conv_id.as_deref() == Some(conv_id)
            || self.importing_desktop_id.as_deref() == Some(conv_id)
        {
            self.close_pty_session();
            self.focus = Focus::Sidebar;
        }
    }

    fn start_delete(&mut self, item: ConversationItem) {
        self.close_active_pty_for(&item.id);
        self.modal = Some(ModalState::DeleteConfirm {
            item: item.clone(),
            busy: true,
        });
        let paths = self.paths.clone();
        let tx = self.bg_tx.clone();
        let id = item.id;
        thread::spawn(move || {
            let agy_bin = resolve_agy_executable().unwrap_or_else(|| PathBuf::from("agy"));
            let result =
                delete_cli_conversation(&paths, &agy_bin, &id).map_err(|e| format!("{e:#}"));
            let _ = tx.send(BgResult::Deleted { id, result });
        });
    }

    fn start_folder_picker(&mut self, current_dir: Option<PathBuf>, current_name: String) {
        self.modal = Some(ModalState::NewChat {
            current_dir: current_dir.clone(),
            current_name,
            picking: true,
        });
        let tx = self.bg_tx.clone();
        thread::spawn(move || {
            let outcome = portal::pick_directory("Select Project Folder", current_dir.as_deref());
            let _ = tx.send(BgResult::PickedFolder(outcome));
        });
    }

    fn active_start_dir(&self) -> PathBuf {
        if let Some(ref session) = self.pty_session {
            let cwd = session.cwd();
            if cwd.is_dir() && cwd != self.paths.no_project_dir {
                return cwd.to_path_buf();
            }
        }
        if let (Some(dir), _) = self.selected_project_context() {
            if dir.is_dir() {
                return dir;
            }
        }
        if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
            let downloads = home.join("Downloads");
            if downloads.is_dir() {
                return downloads;
            }
            if home.is_dir() {
                return home;
            }
        }
        PathBuf::from("/")
    }

    fn sanitize_raw_prompt_insert(text: &str) -> String {
        text.replace(['\r', '\n'], " ")
    }

    fn inject_raw_text_to_pty(&mut self, text: &str) -> bool {
        let Some(ref mut session) = self.pty_session else {
            return false;
        };
        let clean = Self::sanitize_raw_prompt_insert(text);
        if session.write_bytes(clean.as_bytes()).is_ok() {
            self.focus = Focus::Agent;
            true
        } else {
            false
        }
    }

    fn inject_text_to_pty(&mut self, text: &str) -> bool {
        let Some(ref mut session) = self.pty_session else {
            return false;
        };
        let bracketed = session
            .terminal()
            .lock()
            .map(|vt| vt.bracketed_paste())
            .unwrap_or(true);
        let bytes = encode_paste(text, bracketed);
        if session.write_bytes(&bytes).is_ok() {
            self.focus = Focus::Agent;
            true
        } else {
            false
        }
    }

    fn inject_composer_prompt_to_pty(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        if !text.contains('\n') {
            return self.inject_raw_text_to_pty(text);
        }
        let Some(ref mut session) = self.pty_session else {
            return false;
        };
        let bracketed = session
            .terminal()
            .lock()
            .map(|vt| vt.bracketed_paste())
            .unwrap_or(true);
        let bytes = if bracketed {
            encode_paste(text, true)
        } else {
            text.replace('\n', "\x1b\r").into_bytes()
        };
        if session.write_bytes(&bytes).is_ok() {
            self.focus = Focus::Agent;
            true
        } else {
            false
        }
    }

    fn handle_clip_preview_key(&mut self, key_event: KeyEvent) {
        let Some(outcome) = self
            .clip_preview
            .as_ref()
            .map(|preview| preview.handle_key(key_event))
        else {
            return;
        };

        match outcome {
            ClipPreviewOutcome::Stay => {}
            ClipPreviewOutcome::Cancel => {
                self.clip_preview = None;
            }
            ClipPreviewOutcome::SaveAndInsertImage { bytes, ext } => {
                self.clip_preview = None;
                match clipboard::save_clipboard_image(
                    &self.paths,
                    self.active_conv_id.as_deref(),
                    &bytes,
                    &ext,
                ) {
                    Ok(saved_path) => {
                        let prompt_text = clipboard::format_paths_for_prompt(&[&saved_path]);
                        let name = saved_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("image");
                        if self.composer_open {
                            self.composer.insert_text(&prompt_text);
                            self.focus = Focus::Agent;
                            self.flash_status(format!("Inserted {name} into draft"));
                        } else if self.inject_raw_text_to_pty(&prompt_text) {
                            self.flash_status(format!("Inserted {name}"));
                        } else {
                            self.flash_status(format!(
                                "Saved {} (open a chat to insert)",
                                saved_path.display()
                            ));
                        }
                    }
                    Err(err) => {
                        self.flash_status(format!("Save image failed: {err}"));
                    }
                }
            }
            ClipPreviewOutcome::NativeCtrlV => {
                self.clip_preview = None;
                if let Some(ref mut session) = self.pty_session {
                    if session.write_bytes(b"\x16").is_ok() {
                        self.focus = Focus::Agent;
                        if self.composer_open {
                            self.composer.native_images += 1;
                            self.flash_status(format!(
                                "Attached clipboard image to agy (+{})",
                                self.composer.native_images
                            ));
                        } else {
                            self.flash_status("Sent Ctrl+V to agy");
                        }
                    } else {
                        self.flash_status("Failed to write Ctrl+V to agy");
                    }
                } else {
                    self.flash_status("Open a conversation first");
                }
            }
            ClipPreviewOutcome::InsertPaths(paths) => {
                self.clip_preview = None;
                let count = paths.len();
                let prompt_text = clipboard::format_paths_for_prompt(&paths);
                if prompt_text.is_empty() {
                    self.flash_status("No valid paths to insert");
                } else if self.composer_open {
                    self.composer.insert_text(&prompt_text);
                    self.focus = Focus::Agent;
                    self.flash_status(format!("Inserted {count} path(s) into draft"));
                } else if self.inject_raw_text_to_pty(&prompt_text) {
                    self.flash_status(format!("Inserted {count} path(s)"));
                } else {
                    self.flash_status("Open a conversation first");
                }
            }
        }
    }

    fn handle_modal_key(&mut self, key_event: KeyEvent) {
        if key_event.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key_event.code, KeyCode::Char('c' | 'C'))
        {
            self.should_quit = true;
            return;
        }

        let Some(current) = self.modal.take() else {
            return;
        };

        match current {
            ModalState::ImportConfirm { item } => match key_event.code {
                KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                    self.start_desktop_import(item);
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {}
                _ => self.modal = Some(ModalState::ImportConfirm { item }),
            },
            ModalState::DeleteConfirm { item, busy } => {
                if busy {
                    self.modal = Some(ModalState::DeleteConfirm { item, busy: true });
                    return;
                }
                match key_event.code {
                    KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                        self.start_delete(item);
                    }
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => {}
                    _ => self.modal = Some(ModalState::DeleteConfirm { item, busy: false }),
                }
            }
            ModalState::Rename {
                item,
                mut input,
                error: _,
            } => match key_event.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    match rename_conversation(&self.paths, &item.id, input.as_str()) {
                        Ok(_) => {
                            self.store.invalidate();
                            self.refresh_data();
                            self.flash_status("Renamed");
                        }
                        Err(err) => {
                            self.modal = Some(ModalState::Rename {
                                item,
                                input,
                                error: Some(err.to_string()),
                            });
                        }
                    }
                }
                _ => {
                    if let Some(edit) = map_text_input_key(key_event) {
                        apply_input_edit(&mut input, edit);
                    }
                    self.modal = Some(ModalState::Rename {
                        item,
                        input,
                        error: None,
                    });
                }
            },
            ModalState::NewChat {
                current_dir,
                current_name,
                picking,
            } => {
                if picking {
                    if key_event.code != KeyCode::Esc {
                        self.modal = Some(ModalState::NewChat {
                            current_dir,
                            current_name,
                            picking: true,
                        });
                    }
                    return;
                }
                match key_event.code {
                    KeyCode::Esc | KeyCode::Char('q') => {}
                    KeyCode::Char('1') | KeyCode::Enter => {
                        self.open_new_session(current_dir.as_deref());
                    }
                    KeyCode::Char('2') => {
                        self.open_new_session(None);
                    }
                    KeyCode::Char('3') => {
                        self.start_folder_picker(current_dir, current_name);
                    }
                    KeyCode::Char('4') => {
                        self.modal = Some(ModalState::NewChatPath {
                            input: TextInput::new(),
                            error: None,
                        });
                    }
                    _ => {
                        self.modal = Some(ModalState::NewChat {
                            current_dir,
                            current_name,
                            picking: false,
                        });
                    }
                }
            }
            ModalState::NewChatPath {
                mut input,
                error: _,
            } => match key_event.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let home = env::var_os("HOME").map(PathBuf::from);
                    let expanded = portal::expand_tilde(input.as_str(), home.as_deref());
                    if input.as_str().trim().is_empty() {
                        self.modal = Some(ModalState::NewChatPath {
                            input,
                            error: Some("Path cannot be empty".into()),
                        });
                    } else if !expanded.is_dir() {
                        self.modal = Some(ModalState::NewChatPath {
                            input,
                            error: Some("Folder does not exist".into()),
                        });
                    } else {
                        self.open_new_session(Some(&expanded));
                    }
                }
                _ => {
                    if let Some(edit) = map_text_input_key(key_event) {
                        apply_input_edit(&mut input, edit);
                    }
                    self.modal = Some(ModalState::NewChatPath { input, error: None });
                }
            },
        }
    }

    pub fn handle_key_event(&mut self, key_event: KeyEvent) {
        if key_event.kind == KeyEventKind::Release {
            return;
        }

        if self.clip_preview.is_some() {
            self.handle_clip_preview_key(key_event);
            return;
        }

        if self.modal.is_some() {
            self.handle_modal_key(key_event);
            return;
        }

        if self.focus == Focus::Agent && self.copy_mode.is_some() {
            if let KeyOutcome::Action(act) =
                map_key_event(key_event, self.focus, false, self.pty_session.is_some())
            {
                if matches!(
                    act,
                    Action::FocusSidebar
                        | Action::ToggleComposer
                        | Action::ToggleCopyMode
                        | Action::CloseSession
                ) {
                    self.handle_action(act);
                    return;
                }
            }
            if let Some(ref mut cm) = self.copy_mode {
                match cm.handle_key(key_event) {
                    CopyOutcome::Stay => {}
                    CopyOutcome::Exit => {
                        self.copy_mode = None;
                    }
                    CopyOutcome::Yank { text, lines } => {
                        let sys_ok = clipboard::copy_to_clipboard(&text);
                        self.pending_osc52 = Some(clipboard::format_osc52(&text));
                        self.copy_mode = None;
                        let chars = text.chars().count();
                        let suffix = if sys_ok { "" } else { " (OSC 52)" };
                        self.flash_status(format!("Copied {chars} chars ({lines} lines){suffix}"));
                    }
                }
            }
            return;
        }

        if self.focus == Focus::Agent && self.composer_open {
            if let KeyOutcome::Action(act) =
                map_key_event(key_event, self.focus, false, self.pty_session.is_some())
            {
                if matches!(
                    act,
                    Action::FocusSidebar
                        | Action::FocusAgent
                        | Action::CloseSession
                        | Action::ToggleComposer
                        | Action::ToggleCopyMode
                        | Action::PickFiles
                        | Action::PreviewClipboard
                        | Action::ToggleScope
                        | Action::RefreshAll
                        | Action::ShrinkSidebar
                        | Action::GrowSidebar
                ) {
                    self.handle_action(act);
                    return;
                }
            }
            match self.composer.handle_key(key_event) {
                ComposerOutcome::Stay => {}
                ComposerOutcome::Hide => {
                    self.composer_open = false;
                    self.flash_status("Draft hidden (Alt+i to resume)");
                }
                ComposerOutcome::Yanked { text, lines } => {
                    let sys_ok = clipboard::copy_to_clipboard(&text);
                    self.pending_osc52 = Some(clipboard::format_osc52(&text));
                    let chars = text.chars().count();
                    let suffix = if sys_ok { "" } else { " (OSC 52)" };
                    self.flash_status(format!("Yanked {chars} chars ({lines} lines){suffix}"));
                }
                ComposerOutcome::Send { text, clear_after } => {
                    if text.is_empty() && self.composer.native_images == 0 {
                        self.flash_status("Prompt is empty");
                    } else {
                        if !text.is_empty() {
                            self.inject_composer_prompt_to_pty(&text);
                        }
                        self.composer_open = false;
                        self.focus = Focus::Agent;
                        if clear_after {
                            self.composer.clear_after_send();
                            self.flash_status("Sent to agy (draft cleared)");
                        } else {
                            self.composer.reset_native_images();
                            self.flash_status("Sent to agy (draft kept)");
                        }
                    }
                }
            }
            return;
        }

        match map_key_event(
            key_event,
            self.focus,
            self.search_mode,
            self.pty_session.is_some(),
        ) {
            KeyOutcome::Action(action) => self.handle_action(action),
            KeyOutcome::ForwardToPty(ev) => {
                if let Some(ref mut session) = self.pty_session {
                    let app_cursor = session
                        .terminal()
                        .lock()
                        .map(|vt| vt.application_cursor())
                        .unwrap_or(false);
                    let bytes = encode_key_event(ev, app_cursor);
                    if !bytes.is_empty() {
                        let _ = session.write_bytes(&bytes);
                    }
                }
            }
            KeyOutcome::Ignore => {}
        }
    }

    pub fn handle_action(&mut self, action: Action) {
        match action {
            Action::FocusSidebar => self.focus = Focus::Sidebar,
            Action::FocusAgent => self.focus = Focus::Agent,
            Action::CloseSession => {
                if self.pty_session.is_some() {
                    self.close_pty_session();
                    self.focus = Focus::Sidebar;
                    self.store.invalidate();
                    self.refresh_data();
                    self.flash_status("Session closed");
                } else {
                    self.flash_status("No active session");
                }
            }
            Action::ToggleComposer => {
                if self.pty_session.is_none() {
                    self.flash_status("Open a conversation first");
                } else if self.composer_open {
                    self.composer_open = false;
                } else {
                    self.copy_mode = None;
                    self.composer.on_open();
                    self.composer_open = true;
                    self.focus = Focus::Agent;
                }
            }
            Action::ToggleCopyMode => {
                self.composer_open = false;
                if self.copy_mode.is_some() {
                    self.copy_mode = None;
                    self.flash_status("Exited Copy Mode");
                } else if let Some(ref session) = self.pty_session {
                    let snapshot = session.terminal().lock().ok().map(|mut vt| {
                        let sb = vt.scrollback();
                        let (r, c) = vt.cursor_position();
                        let buf = vt.snapshot_all_lines();
                        (buf, r, c, sb)
                    });
                    if let Some((buf, r, c, sb)) = snapshot {
                        self.copy_mode = Some(CopyModeState::enter(buf, r, c, sb));
                        self.focus = Focus::Agent;
                    } else {
                        self.flash_status("Terminal buffer locked");
                    }
                } else {
                    self.flash_status("Open a conversation first");
                }
            }
            Action::PickFiles => {
                if self.pty_session.is_none() {
                    self.flash_status("Open a conversation first");
                    return;
                }
                if self.picking_files {
                    return;
                }
                self.picking_files = true;
                self.flash_status("Opening file picker…");
                let start_dir = self.active_start_dir();
                let tx = self.bg_tx.clone();
                thread::spawn(move || {
                    let outcome = portal::pick_files("Select Files or Images", Some(&start_dir));
                    let _ = tx.send(BgResult::PickedFiles(outcome));
                });
            }
            Action::PreviewClipboard => {
                if self.loading_clipboard {
                    return;
                }
                self.loading_clipboard = true;
                self.flash_status("Reading clipboard…");
                let tx = self.bg_tx.clone();
                thread::spawn(move || {
                    let content = clipboard::read_clipboard_content();
                    let _ = tx.send(BgResult::LoadedClipboard(content));
                });
            }
            Action::ToggleScope => {
                self.scope = match self.scope {
                    ListScope::Cli => ListScope::All,
                    ListScope::All => ListScope::Cli,
                };
                self.refresh_data();
                let label = match self.scope {
                    ListScope::All => "Showing [All] (CLI + Desktop)",
                    ListScope::Cli => "Showing [CLI] only",
                };
                self.flash_status(label);
            }
            Action::RefreshAll => {
                self.store.invalidate();
                self.refresh_data();
                self.trigger_quota_refresh();
                self.flash_status("Refreshing conversations & quotas…");
            }
            Action::ShrinkSidebar => {
                self.sidebar_width = self.sidebar_width.saturating_sub(2).max(22);
            }
            Action::GrowSidebar => {
                self.sidebar_width = self.sidebar_width.saturating_add(2);
            }
            Action::SelectNext => self.move_selection(1),
            Action::SelectPrev => self.move_selection(-1),
            Action::SelectFirst => {
                self.selected_idx = 0;
                self.refresh_context();
            }
            Action::SelectLast => {
                if !self.rows.is_empty() {
                    self.selected_idx = self.rows.len() - 1;
                    self.refresh_context();
                }
            }
            Action::PageDown => {
                let step = self.layout.tree_area.height.max(5) as isize;
                self.move_selection(step);
            }
            Action::PageUp => {
                let step = self.layout.tree_area.height.max(5) as isize;
                self.move_selection(-step);
            }
            Action::ActivateSelected => self.activate_selected(),
            Action::CollapseGroup => match self.rows.get(self.selected_idx).cloned() {
                Some(SidebarRow::Project {
                    key,
                    collapsed: false,
                    ..
                }) => {
                    self.collapsed.insert(key);
                    self.refresh_data();
                }
                Some(SidebarRow::Conversation { project_key, .. }) => {
                    if let Some(proj_idx) = self.rows.iter().position(
                        |r| matches!(r, SidebarRow::Project { key, .. } if key == &project_key),
                    ) {
                        self.selected_idx = proj_idx;
                        self.refresh_context();
                    }
                }
                _ => {}
            },
            Action::ExpandGroup => {
                if let Some(SidebarRow::Project {
                    key,
                    collapsed: true,
                    ..
                }) = self.rows.get(self.selected_idx).cloned()
                {
                    self.collapsed.remove(&key);
                    self.refresh_data();
                }
            }
            Action::StartSearch => {
                self.search_mode = true;
                self.focus = Focus::Sidebar;
            }
            Action::SearchConfirm => {
                self.search_mode = false;
            }
            Action::SearchCancel => {
                self.search_mode = false;
                if !self.search_input.is_empty() {
                    self.search_input.clear();
                    self.refresh_data();
                }
            }
            Action::SearchInput(edit) => self.apply_search_edit(edit),
            Action::ClearFilterOrStatus => {
                if !self.search_input.is_empty() {
                    self.search_input.clear();
                    self.refresh_data();
                } else {
                    self.status_msg = None;
                }
            }
            Action::NewChat => {
                let (current_dir, current_name) = self.selected_project_context();
                self.modal = Some(ModalState::NewChat {
                    current_dir,
                    current_name,
                    picking: false,
                });
            }
            Action::RenameChat => {
                let Some(item) = self.selected_conversation() else {
                    self.flash_status("Select a conversation first");
                    return;
                };
                if item.is_desktop {
                    self.flash_status("Cannot rename Desktop chat (import first)");
                    return;
                }
                let input = TextInput::with_value(&item.title);
                self.modal = Some(ModalState::Rename {
                    item,
                    input,
                    error: None,
                });
            }
            Action::DeleteChat => {
                let Some(item) = self.selected_conversation() else {
                    self.flash_status("Select a conversation first");
                    return;
                };
                if item.is_desktop {
                    self.flash_status("Cannot delete Desktop chat");
                    return;
                }
                self.modal = Some(ModalState::DeleteConfirm { item, busy: false });
            }
            Action::ExportMarkdown => {
                let Some(item) = self.selected_conversation() else {
                    self.flash_status("Select a conversation first");
                    return;
                };
                self.start_export(item);
            }
            Action::Quit => self.should_quit = true,
        }
    }

    pub fn handle_paste(&mut self, text: String) {
        if self.clip_preview.is_some() {
            return;
        }
        if let Some(ref mut modal) = self.modal {
            match modal {
                ModalState::Rename { input, error, .. }
                | ModalState::NewChatPath { input, error } => {
                    input.insert_str(&text);
                    *error = None;
                }
                _ => {}
            }
            return;
        }
        if self.search_mode {
            self.search_input.insert_str(&text);
            self.refresh_data();
            return;
        }
        if self.focus == Focus::Agent {
            if let Some(ref mut cm) = self.copy_mode {
                cm.handle_paste(&text);
                return;
            }
            if self.composer_open {
                self.composer.insert_text(&text);
                return;
            }
            let _ = self.inject_text_to_pty(&text);
        }
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent, term_width: u16) {
        if self.clip_preview.is_some() || self.modal.is_some() {
            return;
        }
        let div_x = self.layout.divider_x;
        let on_divider = mouse.column == div_x || mouse.column + 1 == div_x;

        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if on_divider && div_x > 0 {
                    self.dragging_divider = true;
                    return;
                }
                let s = self.layout.sidebar_area;
                let a = self.layout.agent_area;
                if mouse.column >= s.x
                    && mouse.column < s.x + s.width
                    && mouse.row >= s.y
                    && mouse.row < s.y + s.height
                {
                    self.focus = Focus::Sidebar;
                    let t = self.layout.tree_area;
                    if mouse.row >= t.y && mouse.row < t.y + t.height {
                        let clicked = self.scroll_offset + (mouse.row - t.y) as usize;
                        if clicked < self.rows.len() {
                            let same = self.selected_idx == clicked;
                            self.selected_idx = clicked;
                            if same
                                || matches!(
                                    self.rows.get(clicked),
                                    Some(SidebarRow::Project { .. })
                                )
                            {
                                self.activate_selected();
                            } else {
                                self.refresh_context();
                            }
                        }
                    }
                    return;
                }
                if mouse.column >= a.x && mouse.column < a.x + a.width {
                    self.focus = Focus::Agent;
                    self.forward_or_scroll_agent_mouse(mouse);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.dragging_divider => {
                let max_w = (term_width / 2).max(24).min(term_width.saturating_sub(12));
                self.sidebar_width = mouse.column.clamp(22, max_w);
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if self.dragging_divider {
                    self.dragging_divider = false;
                } else {
                    self.forward_or_scroll_agent_mouse(mouse);
                }
            }
            MouseEventKind::ScrollDown => {
                let s = self.layout.sidebar_area;
                if mouse.column >= s.x && mouse.column < s.x + s.width {
                    self.move_selection(1);
                } else {
                    self.forward_or_scroll_agent_mouse(mouse);
                }
            }
            MouseEventKind::ScrollUp => {
                let s = self.layout.sidebar_area;
                if mouse.column >= s.x && mouse.column < s.x + s.width {
                    self.move_selection(-1);
                } else {
                    self.forward_or_scroll_agent_mouse(mouse);
                }
            }
            _ => {
                self.forward_or_scroll_agent_mouse(mouse);
            }
        }
    }

    fn forward_or_scroll_agent_mouse(&mut self, mouse: MouseEvent) {
        let inner = self.layout.agent_inner;
        if mouse.column < inner.x
            || mouse.column >= inner.x + inner.width
            || mouse.row < inner.y
            || mouse.row >= inner.y + inner.height
        {
            return;
        }
        if let Some(ref mut cm) = self.copy_mode {
            match mouse.kind {
                MouseEventKind::ScrollUp => cm.scroll_view(-3),
                MouseEventKind::ScrollDown => cm.scroll_view(3),
                _ => {}
            }
            return;
        }
        if self.composer_open {
            let c = self.layout.composer_area;
            if mouse.column >= c.x
                && mouse.column < c.x + c.width
                && mouse.row >= c.y
                && mouse.row < c.y + c.height
            {
                match mouse.kind {
                    MouseEventKind::ScrollUp => self.composer.scroll_view(-2),
                    MouseEventKind::ScrollDown => self.composer.scroll_view(2),
                    _ => {}
                }
                return;
            }
        }
        let Some(ref mut session) = self.pty_session else {
            return;
        };

        let col_1 = (mouse.column - inner.x) + 1;
        let row_1 = (mouse.row - inner.y) + 1;

        let encoded = if let Ok(mut vt) = session.terminal().lock() {
            let mode = vt.mouse_protocol_mode();
            let encoding = vt.mouse_protocol_encoding();
            if mode == MouseProtocolMode::None {
                match mouse.kind {
                    MouseEventKind::ScrollUp => vt.scroll_up(3),
                    MouseEventKind::ScrollDown => vt.scroll_down(3),
                    _ => {}
                }
                None
            } else {
                encode_mouse_event(mouse, col_1, row_1, mode, encoding)
            }
        } else {
            None
        };

        if let Some(bytes) = encoded {
            let _ = session.write_bytes(&bytes);
        }
    }

    /// Cập nhật trạng thái nền: trả về `true` nếu cần vẽ lại màn hình.
    pub fn tick(&mut self) -> bool {
        let mut changed = false;

        while let Ok(q) = self.quota_rx.try_recv() {
            self.quota_refreshing = false;
            if q.available {
                self.last_available_quota = Some(q.clone());
                self.quota_updated_at = now_ms();
            }
            self.quota_data = q;
            changed = true;
        }

        while let Ok(bg) = self.bg_rx.try_recv() {
            changed = true;
            match bg {
                BgResult::Deleted { id, result } => {
                    self.modal = None;
                    match result {
                        Ok(()) => {
                            self.close_active_pty_for(&id);
                            self.store.invalidate();
                            self.refresh_data();
                            self.flash_status("Deleted conversation");
                        }
                        Err(err) => {
                            self.flash_status(format!("Delete failed: {err}"));
                        }
                    }
                }
                BgResult::PickedFolder(outcome) => {
                    let still_picking =
                        matches!(self.modal, Some(ModalState::NewChat { picking: true, .. }));
                    self.modal = None;
                    if still_picking {
                        match outcome {
                            PortalOutcome::Selected(dir) => {
                                self.open_new_session(Some(&dir));
                            }
                            PortalOutcome::Cancelled => {
                                self.flash_status("Folder pick cancelled");
                            }
                            PortalOutcome::Unavailable(reason) => {
                                self.flash_status(format!("Picker failed: {reason}"));
                            }
                        }
                    }
                }
                BgResult::PickedFiles(outcome) => {
                    self.picking_files = false;
                    match outcome {
                        PortalOutcome::Selected(paths) => {
                            let count = paths.len();
                            let prompt_text = clipboard::format_paths_for_prompt(&paths);
                            if prompt_text.is_empty() {
                                self.flash_status("No files selected");
                            } else if self.composer_open {
                                self.composer.insert_text(&prompt_text);
                                self.focus = Focus::Agent;
                                self.flash_status(format!("Inserted {count} file(s) into draft"));
                            } else if self.inject_raw_text_to_pty(&prompt_text) {
                                self.flash_status(format!("Inserted {count} file(s)"));
                            } else {
                                self.flash_status("Open a conversation first");
                            }
                        }
                        PortalOutcome::Cancelled => {
                            self.flash_status("File pick cancelled");
                        }
                        PortalOutcome::Unavailable(reason) => {
                            self.flash_status(format!("File picker failed: {reason}"));
                        }
                    }
                }
                BgResult::LoadedClipboard(content) => {
                    self.loading_clipboard = false;
                    self.status_msg = None;
                    self.clip_preview =
                        Some(ClipPreviewState::from_content(content, &self.image_picker));
                }
                BgResult::Exported { status } => {
                    self.exporting = false;
                    self.flash_status(status);
                }
            }
        }

        if let Some((_, at)) = &self.status_msg {
            if at.elapsed() >= STATUS_TTL {
                self.status_msg = None;
                changed = true;
            }
        }

        if let Some(ref session) = self.pty_session {
            if session.take_dirty() {
                changed = true;
            }
            let passthrough = session.take_passthrough();
            if !passthrough.is_empty() {
                self.pending_passthrough.extend(passthrough);
            }
        }

        // Chạy state machine import Desktop [D]
        if self.importer.is_some() && self.pty_session.is_some() {
            let screen = self
                .pty_session
                .as_ref()
                .map(PtySession::screen_text)
                .unwrap_or_default();
            if let Some(ref mut importer) = self.importer {
                match importer.step(&screen, Instant::now()) {
                    ImportStepAction::None => {}
                    ImportStepAction::SendBytes(bytes) => {
                        if let Some(ref mut session) = self.pty_session {
                            let _ = session.write_bytes(&bytes);
                        }
                        changed = true;
                    }
                    ImportStepAction::Finished => {
                        self.importer = None;
                        changed = true;
                    }
                    ImportStepAction::Aborted(reason) => {
                        self.importer = None;
                        self.importing_desktop_id = None;
                        self.flash_status(reason);
                        changed = true;
                    }
                }
            }
        }

        // Kiểm tra xem bản clone CLI đã xuất hiện sau khi import hoặc khi tạo chat mới chưa
        if let Some(desk_id) = self.importing_desktop_id.clone() {
            let started_ms = self
                .pty_session
                .as_ref()
                .map(PtySession::started_ms)
                .unwrap_or(0);
            let detected = self.store.find_cli_clone_for_desktop(&desk_id).or_else(|| {
                if self.importer.is_none() {
                    find_newest_active_cli_conversation(&self.paths, started_ms)
                } else {
                    None
                }
            });
            if let Some(new_id) = detected {
                self.active_conv_id = Some(new_id);
                self.importing_desktop_id = None;
                self.importer = None;
                self.store.invalidate();
                self.refresh_data();
                self.flash_status("Imported to CLI");
                changed = true;
            }
        } else if self.tracking_new_session && self.active_conv_id.is_none() {
            if let Some(started_ms) = self.pty_session.as_ref().map(PtySession::started_ms) {
                if let Some(new_id) = find_newest_active_cli_conversation(&self.paths, started_ms) {
                    self.migrate_new_draft_to(&new_id);
                    self.active_conv_id = Some(new_id);
                    self.tracking_new_session = false;
                    self.store.invalidate();
                    self.refresh_data();
                    changed = true;
                }
            }
        }

        if self.pty_session.is_some()
            && self.importer.is_none()
            && self.importing_desktop_id.is_none()
        {
            let (live_snap, sl_updated) = self.read_live_statusline();
            if let Some(snap) = live_snap {
                let sl_cid = snap.conversation_id.trim();
                if is_valid_id(sl_cid) && self.active_conv_id.as_deref() != Some(sl_cid) {
                    self.migrate_new_draft_to(sl_cid);
                    self.active_conv_id = Some(sl_cid.to_string());
                    self.tracking_new_session = false;
                    self.store.invalidate();
                    self.refresh_data();
                    changed = true;
                } else if sl_updated {
                    self.refresh_context();
                    changed = true;
                }
            }
        }

        // Phát hiện tiến trình PTY con vừa kết thúc
        if self
            .pty_session
            .as_mut()
            .is_some_and(PtySession::has_exited)
        {
            self.close_pty_session();
            self.focus = Focus::Sidebar;
            self.store.invalidate();
            self.refresh_data();
            self.flash_status("Session closed");
            changed = true;
        }

        if self.last_poll.elapsed() >= POLL_INTERVAL {
            self.last_poll = Instant::now();
            self.refresh_data();
            changed = true;
        }

        let quota_due = self.last_quota_fetch.elapsed()
            >= Duration::from_millis(QUOTA_REFRESH_INTERVAL_MS as u64);
        let quota_expired_due = has_expired_quota_reset(self.effective_quota(), now_ms())
            && self.last_quota_fetch.elapsed() >= Duration::from_secs(45);
        if !self.quota_refreshing && (quota_due || quota_expired_due) {
            self.trigger_quota_refresh();
            changed = true;
        }

        changed
    }

    pub fn take_pending_osc52(&mut self) -> Option<String> {
        self.pending_osc52.take()
    }

    pub fn take_pending_passthrough(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.pending_passthrough)
    }

    pub fn shutdown(&mut self) {
        self.close_pty_session();
    }
}

struct TerminalGuard {
    active: bool,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        )?;
        Ok(Self { active: true })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = disable_raw_mode();
            let mut stdout = io::stdout();
            let _ = execute!(
                stdout,
                DisableBracketedPaste,
                DisableMouseCapture,
                LeaveAlternateScreen
            );
            let _ = execute!(stdout, crossterm::cursor::Show);
        }
    }
}

fn install_panic_hook() {
    let main_thread = thread::current().id();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if thread::current().id() == main_thread {
            let _ = disable_raw_mode();
            let mut stdout = io::stdout();
            let _ = execute!(
                stdout,
                DisableBracketedPaste,
                DisableMouseCapture,
                LeaveAlternateScreen,
                crossterm::cursor::Show
            );
            prev(info);
        }
    }));
}

pub fn run_tui(paths: AppPaths) -> Result<()> {
    install_panic_hook();
    let _guard = TerminalGuard::enter()?;
    let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut app = App::new(paths, true);
    app.set_image_picker(picker);
    let mut needs_redraw = true;

    while !app.should_quit {
        if app.tick() {
            needs_redraw = true;
        }
        if needs_redraw {
            terminal.draw(|frame| ui::draw(frame, &mut app))?;
            needs_redraw = false;
        }
        if let Some(osc) = app.take_pending_osc52() {
            let mut stdout = io::stdout();
            let _ = stdout.write_all(osc.as_bytes());
            let _ = stdout.flush();
        }
        let passthrough = app.take_pending_passthrough();
        if !passthrough.is_empty() {
            let in_tmux = env::var_os("TMUX").is_some();
            let mut stdout = io::stdout();
            for seq in passthrough {
                let framed = format_passthrough_for_terminal(&seq, in_tmux);
                let _ = stdout.write_all(&framed);
            }
            let _ = stdout.flush();
        }

        if event::poll(EVENT_TICK)? {
            loop {
                match event::read()? {
                    Event::Key(key_event) => {
                        app.handle_key_event(key_event);
                        needs_redraw = true;
                    }
                    Event::Mouse(mouse_event) => {
                        let term_w = terminal.size().map(|s| s.width).unwrap_or(120);
                        app.handle_mouse(mouse_event, term_w);
                        needs_redraw = true;
                    }
                    Event::Paste(text) => {
                        app.handle_paste(text);
                        needs_redraw = true;
                    }
                    Event::Resize(_, _) => {
                        needs_redraw = true;
                    }
                    Event::FocusGained | Event::FocusLost => {}
                }
                if app.should_quit || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
    }

    app.shutdown();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use rusqlite::{params, Connection};
    use tempfile::TempDir;

    fn buffer_to_string(buf: &ratatui::buffer::Buffer) -> String {
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_two_pane_layout_on_wide_and_compact_terminals() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        let mut app = App::new(paths, false);

        for (w, h) in [(120, 36), (80, 20)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
            let rendered = buffer_to_string(terminal.backend().buffer());

            assert!(
                rendered.contains("Antigravity"),
                "missing header in {w}x{h}"
            );
            assert!(rendered.contains("Context"), "missing Context in {w}x{h}");
            if w == 120 && h == 36 {
                assert!(rendered.contains("Model Quotas"));
                assert!(rendered.contains("e Exp"));
                assert!(rendered.contains("Alt+v"));
                assert!(rendered.contains("Alt+h/l"));
                assert!(rendered.contains("Alt+e"));
                assert!(rendered.contains("Alt+p"));
            }
        }
    }

    #[test]
    fn actions_switch_focus_scope_and_search_cleanly() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        let mut app = App::new(paths, false);

        assert_eq!(app.focus, Focus::Sidebar);
        app.handle_action(Action::FocusAgent);
        assert_eq!(app.focus, Focus::Agent);
        app.handle_action(Action::FocusSidebar);
        assert_eq!(app.focus, Focus::Sidebar);

        assert_eq!(app.scope, ListScope::Cli);
        app.handle_action(Action::ToggleScope);
        assert_eq!(app.scope, ListScope::All);

        app.handle_action(Action::StartSearch);
        assert!(app.search_mode);
        app.handle_action(Action::SearchInput(InputEdit::Char('v')));
        app.handle_action(Action::SearchInput(InputEdit::Char('n')));
        assert_eq!(app.search_input.as_str(), "vn");
        app.handle_action(Action::SearchCancel);
        assert!(!app.search_mode);
        assert_eq!(app.search_input.as_str(), "");
    }

    #[test]
    fn renders_all_modals_and_executes_safe_rename_crud() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        fs::create_dir_all(&paths.cli_dir).unwrap();
        let conn = Connection::open(&paths.summaries_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT,
                preview TEXT,
                step_count INTEGER,
                last_modified_time TEXT,
                workspace_uris TEXT,
                status TEXT,
                project_id TEXT,
                app_data_dir TEXT,
                parent_conversation_id TEXT,
                nesting_depth INTEGER DEFAULT 0
            );",
        )
        .unwrap();

        let cli_id = "11111111-1111-1111-1111-111111111111";
        let desk_id = "22222222-2222-2222-2222-222222222222";
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Original', '', 3, '2026-12-14T12:00:00Z', '', 'IDLE', '', 'antigravity-cli', NULL, 0)",
            params![cli_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Desktop Safe', '', 3, '2026-12-14T11:00:00Z', '', 'IDLE', '', 'antigravity', NULL, 0)",
            params![desk_id],
        )
        .unwrap();

        let mut app = App::new(paths.clone(), false);
        app.handle_action(Action::ToggleScope);
        // Chọn row CLI đầu tiên
        app.selected_idx = 1;
        app.handle_action(Action::RenameChat);
        assert!(matches!(app.modal, Some(ModalState::Rename { .. })));

        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        assert!(buffer_to_string(terminal.backend().buffer()).contains("Rename Chat"));

        // Sửa tên tiếng Việt qua phím tắt + Enter -> cập nhật .pbtxt + DB
        app.handle_key_event(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        for ch in "Tên Mới".chars() {
            app.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        let pbtxt = fs::read_to_string(paths.annotation_pbtxt(cli_id)).unwrap();
        assert!(pbtxt.contains("Tên Mới"));

        // Chọn Desktop [D] và thử Rename / Delete -> đều phải chặn an toàn
        app.selected_idx = 2;
        app.handle_action(Action::RenameChat);
        assert!(app.modal.is_none());
        app.handle_action(Action::DeleteChat);
        assert!(app.modal.is_none());

        // Mở modal NewChat và kiểm tra render
        app.handle_action(Action::NewChat);
        assert!(matches!(app.modal, Some(ModalState::NewChat { .. })));
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        let rendered = buffer_to_string(terminal.backend().buffer());
        assert!(rendered.contains("New Conversation"));
        assert!(rendered.contains("Pick folder"));
    }

    #[test]
    fn renders_copy_mode_overlay_with_yellow_selection() {
        use crate::pty::terminal::{CopyBuffer, CopyCell};
        use ratatui::style::Style;

        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        let mut app = App::new(paths, false);

        let lines = (0..10)
            .map(|i| {
                let txt = format!("Scrollback line {i}");
                (0..60)
                    .map(|c| CopyCell {
                        symbol: txt
                            .chars()
                            .nth(c)
                            .map(|ch| ch.to_string())
                            .unwrap_or_else(|| " ".into()),
                        style: Style::default(),
                        is_wide_continuation: false,
                    })
                    .collect()
            })
            .collect();
        let copy_buf = CopyBuffer {
            cols: 60,
            viewport_rows: 10,
            lines,
        };
        let mut cm = CopyModeState::enter(copy_buf, 2, 0, 0);
        cm.handle_key(KeyEvent::new(KeyCode::Char('V'), KeyModifiers::NONE));
        app.copy_mode = Some(cm);
        app.focus = Focus::Agent;

        let backend = TestBackend::new(110, 26);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        let rendered = buffer_to_string(terminal.backend().buffer());
        assert!(rendered.contains("COPY MODE"));
        assert!(rendered.contains("[0/"));
        assert!(rendered.contains("Scrollback line 2"));
    }

    #[test]
    fn closing_active_pty_for_deleted_id_frees_lock_and_keeps_unrelated_session() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        let mut app = App::new(paths, false);

        let target_id = "11111111-1111-1111-1111-111111111111";
        let other_id = "22222222-2222-2222-2222-222222222222";

        let session =
            PtySession::spawn_command(Path::new("/bin/sleep"), &["5"], Path::new("/tmp"), 10, 40)
                .unwrap();
        app.pty_session = Some(session);
        app.active_conv_id = Some(target_id.to_string());
        app.focus = Focus::Agent;

        // Xóa ID khác không được đóng PTY đang mở
        app.close_active_pty_for(other_id);
        assert!(app.pty_session.is_some());
        assert_eq!(app.active_conv_id.as_deref(), Some(target_id));
        assert_eq!(app.focus, Focus::Agent);

        // Xóa đúng ID đang mở phải đóng PTY ngay và trả focus về Sidebar
        app.close_active_pty_for(target_id);
        assert!(app.pty_session.is_none());
        assert!(app.active_conv_id.is_none());
        assert_eq!(app.focus, Focus::Sidebar);
    }

    #[test]
    fn handles_clip_preview_modal_routing_and_rendering() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        let mut app = App::new(paths, false);

        // Chưa mở session mà bấm Alt+e -> báo nhắc mở cuộc trò chuyện trước
        app.handle_action(Action::PickFiles);
        assert!(app
            .status_msg
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Open a conversation")));

        // Nạp kết quả clipboard rỗng qua kênh nền BgResult
        app.loading_clipboard = true;
        app.clip_preview = Some(ClipPreviewState::from_content(
            ClipboardContent::Empty {
                detected_mimes: vec!["text/plain".into()],
            },
            &app.image_picker,
        ));
        app.loading_clipboard = false;

        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        let rendered = buffer_to_string(terminal.backend().buffer());
        assert!(rendered.contains("Clipboard Preview"));
        assert!(rendered.contains("does not contain"));

        // Nhấn Esc phải đóng popup clip_preview trước mà không làm thoát app
        app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.clip_preview.is_none());
        assert!(!app.should_quit);
    }

    #[test]
    fn sanitize_and_inject_raw_text_avoids_bracketed_paste_wrapper() {
        assert_eq!(
            App::sanitize_raw_prompt_insert("/tmp/a.png\r\n/tmp/b.png "),
            "/tmp/a.png  /tmp/b.png "
        );

        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        let mut app = App::new(paths, false);

        let session =
            PtySession::spawn_command(Path::new("/bin/cat"), &[], Path::new("/tmp"), 6, 80)
                .unwrap();
        app.pty_session = Some(session);

        assert!(app.inject_raw_text_to_pty("/tmp/clip-1.png "));
        assert_eq!(app.focus, Focus::Agent);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_path = false;
        while Instant::now() < deadline {
            if let Some(ref sess) = app.pty_session {
                let text = sess.screen_text();
                if text.contains("/tmp/clip-1.png") {
                    assert!(!text.contains("200~"));
                    saw_path = true;
                    break;
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(saw_path);
    }

    #[test]
    fn renders_orchestrator_context_and_welcome_preview() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        fs::create_dir_all(&paths.cli_dir).unwrap();
        let cid = "33333333-3333-3333-3333-333333333333";

        let conn = Connection::open(&paths.summaries_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT,
                preview TEXT,
                step_count INTEGER,
                last_modified_time TEXT,
                workspace_uris TEXT,
                status TEXT,
                project_id TEXT,
                app_data_dir TEXT,
                parent_conversation_id TEXT,
                nesting_depth INTEGER DEFAULT 0
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Orch Preview', '', 5, '2026-12-16T12:00:00Z', '', 'IDLE', '', 'antigravity-cli', NULL, 0)",
            params![cid],
        )
        .unwrap();

        let logs = paths.transcript_logs_dir(&paths.cli_dir, cid);
        fs::create_dir_all(&logs).unwrap();
        let jsonl = concat!(
            "{\"type\":\"PLANNER_RESPONSE\",\"step_index\":1,\"model\":\"gemini-4-neon-high\",\"input_tokens\":2592,\"cache_read_tokens\":507235,\"output_tokens\":741}\n",
            "{\"type\":\"PLANNER_RESPONSE\",\"step_index\":2,\"model\":\"gemini-4-hydrogen-xhigh\",\"input_tokens\":451987,\"cache_read_tokens\":0,\"output_tokens\":270}\n",
            "{\"type\":\"PLANNER_RESPONSE\",\"step_index\":3,\"model\":\"gemini-4-hydrogen-xhigh\",\"input_tokens\":2974,\"cache_read_tokens\":450745,\"output_tokens\":1289}\n",
        );
        fs::write(logs.join("transcript_full.jsonl"), jsonl).unwrap();

        let mut app = App::new(paths, false);
        // Chọn row cuộc trò chuyện ở màn hình Welcome (chưa mở PTY): Cách A phải preview ngay!
        app.selected_idx = 1;
        app.refresh_context();
        assert!(app.active_conv_id.is_none());
        assert!(app.context.is_orchestrator);
        assert_eq!(app.context.used_tokens, 513_589);

        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        let rendered = buffer_to_string(terminal.backend().buffer());
        assert!(
            rendered.contains("Orchestrator (Neon)"),
            "rendered:\n{rendered}"
        );
        assert!(rendered.contains("513.6k / 512k"), "rendered:\n{rendered}");
        assert!(
            rendered.contains("Plan 513.6k (Neon)"),
            "rendered:\n{rendered}"
        );
        assert!(
            rendered.contains("Exec 455.0k (Hyd)"),
            "rendered:\n{rendered}"
        );
        assert!(
            rendered.contains("Cache 99% (451k)"),
            "rendered:\n{rendered}"
        );
        assert!(
            rendered.contains("Last +3.0k / 1.3k"),
            "rendered:\n{rendered}"
        );
    }

    #[test]
    fn alt_x_closes_session_back_to_welcome_and_enter_on_active_keeps_pty() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        fs::create_dir_all(&paths.cli_dir).unwrap();
        let cid = "44444444-4444-4444-4444-444444444444";

        let conn = Connection::open(&paths.summaries_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT,
                preview TEXT,
                step_count INTEGER,
                last_modified_time TEXT,
                workspace_uris TEXT,
                status TEXT,
                project_id TEXT,
                app_data_dir TEXT,
                parent_conversation_id TEXT,
                nesting_depth INTEGER DEFAULT 0
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Active Safe', '', 2, '2026-12-16T12:00:00Z', '', 'IDLE', '', 'antigravity-cli', NULL, 0)",
            params![cid],
        )
        .unwrap();

        let logs = paths.transcript_logs_dir(&paths.cli_dir, cid);
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            logs.join("transcript_full.jsonl"),
            "{\"type\":\"PLANNER_RESPONSE\",\"step_index\":1,\"model\":\"gemini-4-neon-high\",\"input_tokens\":5000,\"cache_read_tokens\":10000,\"output_tokens\":200}\n",
        )
        .unwrap();

        let mut app = App::new(paths, false);
        let session =
            PtySession::spawn_command(Path::new("/bin/sleep"), &["5"], Path::new("/tmp"), 10, 40)
                .unwrap();
        let initial_started_ms = session.started_ms();
        app.pty_session = Some(session);
        app.active_conv_id = Some(cid.to_string());
        app.selected_idx = 1;
        app.focus = Focus::Sidebar;
        app.refresh_context();

        // Enter vào đúng đoạn chat đang mở -> chỉ đổi focus sang Agent, không reload PTY
        app.handle_action(Action::ActivateSelected);
        assert_eq!(app.focus, Focus::Agent);
        assert_eq!(
            app.pty_session.as_ref().map(PtySession::started_ms),
            Some(initial_started_ms)
        );

        // Alt+x đóng phiên về Welcome + trả focus Sidebar + khôi phục preview Context
        app.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));
        assert!(app.pty_session.is_none());
        assert!(app.active_conv_id.is_none());
        assert_eq!(app.focus, Focus::Sidebar);
        assert!(app.context.available);
        assert_eq!(app.context.used_tokens, 15_200);
        assert!(app
            .status_msg
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Session closed")));

        // Bấm Alt+x lần nữa khi đã ở Welcome -> báo nhắc nhẹ
        app.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));
        assert!(app
            .status_msg
            .as_ref()
            .is_some_and(|(m, _)| m.contains("No active session")));
    }

    #[test]
    fn forwards_notification_sequences_from_pty_through_app_tick() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        let mut app = App::new(paths, false);

        let session = PtySession::spawn_command(
            Path::new("/bin/sh"),
            &["-c", "printf '\\033]9;Test Toast\\007\\007'"],
            Path::new("/tmp"),
            10,
            40,
        )
        .unwrap();
        app.pty_session = Some(session);

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut captured = Vec::new();
        while Instant::now() < deadline {
            app.tick();
            captured.extend(app.take_pending_passthrough());
            if captured.len() >= 2 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }

        assert_eq!(
            captured,
            vec![b"\x1b]9;Test Toast\x07".to_vec(), b"\x07".to_vec()]
        );
    }

    #[test]
    fn composer_toggle_draft_persistence_send_keep_and_send_clear() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        let mut app = App::new(paths, false);

        // Khi chưa mở PTY mà nhấn Alt+i -> nhắc mở conversation trước
        app.handle_action(Action::ToggleComposer);
        assert!(!app.composer_open);

        let session =
            PtySession::spawn_command(Path::new("/bin/cat"), &[], Path::new("/tmp"), 24, 80)
                .unwrap();
        app.pty_session = Some(session);
        app.focus = Focus::Agent;

        // Mở Composer bằng Alt+i
        app.handle_key_event(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::ALT));
        assert!(app.composer_open);

        // Gõ tiếng Việt nhiều dòng và giả lập chèn file qua Alt+e (PickedFiles)
        for ch in "Kiểm tra ảnh:".chars() {
            app.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let _ = app
            .bg_tx
            .send(BgResult::PickedFiles(PortalOutcome::Selected(vec![
                PathBuf::from("/tmp/shot.png"),
            ])));
        app.tick();
        assert_eq!(app.composer.text(), "Kiểm tra ảnh:\n/tmp/shot.png ");

        // Esc x1 -> Normal, Esc x2 -> ẩn nhưng giữ nháp
        app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.composer_open);
        app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.composer_open);
        assert!(!app.composer.is_empty());

        // Render khung Agent khi Composer đang ẩn phải thấy badge Draft
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        assert!(buffer_to_string(terminal.backend().buffer()).contains("Draft (2L)"));

        // Mở lại -> Ctrl+s gửi đi và GIỮ nguyên nháp
        app.handle_key_event(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::ALT));
        assert!(app.composer_open);
        app.handle_key_event(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(!app.composer_open);
        assert_eq!(app.composer.text(), "Kiểm tra ảnh:\n/tmp/shot.png ");

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_sent = false;
        while Instant::now() < deadline {
            if let Some(ref sess) = app.pty_session {
                let scr = sess.screen_text();
                if scr.contains("/tmp/shot.png") {
                    saw_sent = true;
                    break;
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(saw_sent);

        // Mở lại -> Alt+Enter gửi đi và XÓA sạch nháp (vẫn cứu lại được bằng u)
        app.handle_key_event(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::ALT));
        assert!(app.composer_open);
        app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
        assert!(!app.composer_open);
        assert!(app.composer.is_empty());

        app.handle_key_event(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::ALT));
        app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.handle_key_event(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
        assert_eq!(app.composer.text(), "Kiểm tra ảnh:\n/tmp/shot.png ");
    }
}
