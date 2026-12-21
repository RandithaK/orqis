use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};
use gpui::{
    div, prelude::FluentBuilder as _, px, AnyElement, AppContext as _, Context, CursorStyle,
    ElementId, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, Window,
};
use gpui_component::input::{Textarea, TextareaState};
use orqis_protocol::{
    ArtifactEntry, FileNode, FolderMode, ProjectCreateBody, ProjectFilesResponse,
    ProjectUpdateBody, ProjectView,
};
use orqis_ui_kit::{
    icon, Badge, BadgeTone, Button, ButtonSize, ButtonVariant, Card, Empty, Field, IconButton,
    Input, InputEvent, InputState, Modal, OrqisIcon, OrqisTheme, PageContainer, PageHeader,
    Segmented, SegmentedOption, TabItem, Tabs, ToastTone,
};

use crate::stores::client::on_tokio;
use crate::stores::{live_runs, AppStores, PageId, ProjectsStore, WorkspaceMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ProjectTab {
    #[default]
    Overview,
    Files,
    Artifacts,
    Memory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OverviewSnapshot {
    id: String,
    name: String,
    description: String,
    instructions: String,
    folder: String,
    mode: FolderMode,
}

impl OverviewSnapshot {
    fn from_project(p: &ProjectView) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            description: p.description.clone(),
            instructions: p.instructions.clone(),
            folder: p.folder.clone().unwrap_or_default(),
            mode: p.folder_mode.unwrap_or(FolderMode::Readwrite),
        }
    }
}

#[derive(Debug, Clone)]
enum FilesLoadState {
    Idle,
    Loading,
    Loaded(ProjectFilesResponse),
    Error(String),
}

#[derive(Debug, Clone)]
enum ArtifactsLoadState {
    Idle,
    Loading,
    Loaded(Vec<ArtifactEntry>),
    Error(String),
}

struct FlatFile<'a> {
    rel: String,
    size: Option<u64>,
    path: &'a str,
    generated: bool,
}

pub struct ProjectsView {
    stores: AppStores,
    tab: ProjectTab,

    // Modals
    create_modal_open: bool,
    delete_modal_project: Option<(String, String)>,

    // Create modal inputs
    create_name_input: Option<Entity<InputState>>,
    create_desc_input: Option<Entity<InputState>>,
    create_inst_input: Option<Entity<TextareaState>>,
    create_folder_input: Option<Entity<InputState>>,
    create_mode: FolderMode,

    // Overview inputs
    edit_name_input: Option<Entity<InputState>>,
    edit_desc_input: Option<Entity<InputState>>,
    edit_inst_input: Option<Entity<TextareaState>>,
    edit_folder_input: Option<Entity<InputState>>,
    edit_mode: FolderMode,
    synced_snapshot: Option<OverviewSnapshot>,

    // Files tab state
    files_search_input: Option<Entity<InputState>>,
    files_project_id: Option<String>,
    files_folder_key: Option<String>,
    files_state: FilesLoadState,
    files_request_seq: u64,
    expanded_dirs: HashSet<String>,

    // Artifacts tab state
    artifacts_project_id: Option<String>,
    artifacts_state: ArtifactsLoadState,
    artifacts_request_seq: u64,

    // Memory tab state
    new_memory_input: Option<Entity<InputState>>,
    edit_memory_input: Option<Entity<InputState>>,
    editing_memory_idx: Option<usize>,

    // Track tools roots changes to keep folder_mode badge in sync
    last_tools_roots: Vec<(String, FolderMode)>,

    // Pending success toasts (resolved when store confirms update/removal)
    pending_save_toast_id: Option<String>,
    pending_delete_toast: Option<(String, String)>,

    _subscriptions: Vec<Subscription>,
}

impl ProjectsView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&stores.projects, |this, _, cx| {
            this.on_projects_changed(cx);
        }));
        subscriptions.push(cx.observe(&stores.tools, |this, _, cx| {
            this.on_tools_changed(cx);
        }));
        subscriptions.push(cx.observe(&stores.app, |this, _, cx| {
            if this
                .stores
                .app
                .read(cx)
                .toasts
                .iter()
                .any(|t| t.tone == ToastTone::Error)
            {
                this.pending_save_toast_id = None;
                this.pending_delete_toast = None;
            }
        }));

        Self {
            stores,
            tab: ProjectTab::Overview,
            create_modal_open: false,
            delete_modal_project: None,
            create_name_input: None,
            create_desc_input: None,
            create_inst_input: None,
            create_folder_input: None,
            create_mode: FolderMode::Readwrite,
            edit_name_input: None,
            edit_desc_input: None,
            edit_inst_input: None,
            edit_folder_input: None,
            edit_mode: FolderMode::Readwrite,
            synced_snapshot: None,
            files_search_input: None,
            files_project_id: None,
            files_folder_key: None,
            files_state: FilesLoadState::Idle,
            files_request_seq: 0,
            expanded_dirs: HashSet::new(),
            artifacts_project_id: None,
            artifacts_state: ArtifactsLoadState::Idle,
            artifacts_request_seq: 0,
            new_memory_input: None,
            edit_memory_input: None,
            editing_memory_idx: None,
            last_tools_roots: Vec::new(),
            pending_save_toast_id: None,
            pending_delete_toast: None,
            _subscriptions: subscriptions,
        }
    }

    fn on_projects_changed(&mut self, cx: &mut Context<Self>) {
        let (has_saved, deleted_name, folder_changed_proj) = {
            let projects_store = self.stores.projects.read(cx);
            let has_saved = self
                .pending_save_toast_id
                .as_ref()
                .is_some_and(|id| projects_store.projects.iter().any(|p| &p.id == id));
            let deleted_name = self.pending_delete_toast.as_ref().and_then(|(id, name)| {
                if projects_store.projects.iter().any(|p| &p.id == id) {
                    None
                } else {
                    Some(name.clone())
                }
            });
            let current = resolve_current_project(projects_store).cloned();
            (has_saved, deleted_name, current)
        };

        if has_saved {
            self.pending_save_toast_id = None;
            self.stores.app.update(cx, |app, cx| {
                app.toast_ok("Project saved", cx);
            });
        }
        if let Some(name) = deleted_name {
            self.pending_delete_toast = None;
            self.stores.app.update(cx, |app, cx| {
                app.toast_ok(format!("Project “{name}” deleted"), cx);
            });
        }

        if let Some(proj) = folder_changed_proj {
            if self.files_project_id.as_deref() == Some(proj.id.as_str())
                && self.files_folder_key != proj.folder
            {
                self.files_state = FilesLoadState::Idle;
                self.files_folder_key = proj.folder.clone();
            }
        } else {
            self.synced_snapshot = None;
            self.files_project_id = None;
            self.files_folder_key = None;
            self.files_state = FilesLoadState::Idle;
            self.artifacts_project_id = None;
            self.artifacts_state = ArtifactsLoadState::Idle;
            self.editing_memory_idx = None;
        }
        cx.notify();
    }

    fn on_tools_changed(&mut self, cx: &mut Context<Self>) {
        let roots = self
            .stores
            .tools
            .read(cx)
            .info
            .as_ref()
            .map(|info| {
                info.roots
                    .iter()
                    .map(|r| (r.path.clone(), r.mode))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        if roots != self.last_tools_roots {
            self.last_tools_roots = roots;
            if self.stores.connection.read(cx).is_live() {
                let stores = self.stores.clone();
                self.stores.projects.update(cx, |p, cx| {
                    p.refresh(&stores, cx);
                });
            }
        }
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.create_name_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("e.g. Customer churn study"));
            self._subscriptions
                .push(cx.subscribe(&input, |_, _, ev, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            self.create_name_input = Some(input);
        }

        if self.create_desc_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("What is this project about?"));
            self._subscriptions
                .push(cx.subscribe(&input, |_, _, ev, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            self.create_desc_input = Some(input);
        }

        if self.create_inst_input.is_none() {
            let input = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(4)
                    .placeholder("e.g. Amounts are in EUR. Save charts to the charts/ folder.")
            });
            self._subscriptions
                .push(cx.subscribe(&input, |_, _, ev, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            self.create_inst_input = Some(input);
        }

        if self.create_folder_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("/path/to/project/folder"));
            self._subscriptions
                .push(cx.subscribe(&input, |_, _, ev, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            self.create_folder_input = Some(input);
        }

        if self.edit_name_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Project name"));
            self._subscriptions
                .push(cx.subscribe(&input, |_, _, ev, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            self.edit_name_input = Some(input);
        }

        if self.edit_desc_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("What is this project about?"));
            self._subscriptions
                .push(cx.subscribe(&input, |_, _, ev, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            self.edit_desc_input = Some(input);
        }

        if self.edit_inst_input.is_none() {
            let input = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(7)
                    .placeholder(
                        "e.g. Amounts are in EUR. Save charts to the charts/ folder. Write reports in British English.",
                    )
            });
            self._subscriptions
                .push(cx.subscribe(&input, |_, _, ev, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            self.edit_inst_input = Some(input);
        }

        if self.edit_folder_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("No folder connected"));
            self._subscriptions
                .push(cx.subscribe(&input, |_, _, ev, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            self.edit_folder_input = Some(input);
        }

        if self.files_search_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("Search project files…"));
            self._subscriptions
                .push(cx.subscribe(&input, |_, _, ev, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            self.files_search_input = Some(input);
        }

        if self.new_memory_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("Add something to remember…"));
            self._subscriptions
                .push(
                    cx.subscribe_in(&input, window, |this, _, ev, window, cx| match ev {
                        InputEvent::Change => cx.notify(),
                        InputEvent::PressEnter { .. } => {
                            this.add_memory_from_input(window, cx);
                        }
                        _ => {}
                    }),
                );
            self.new_memory_input = Some(input);
        }

        if self.edit_memory_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Edit memory entry…"));
            self._subscriptions
                .push(
                    cx.subscribe_in(&input, window, |this, _, ev, window, cx| match ev {
                        InputEvent::Change => cx.notify(),
                        InputEvent::PressEnter { .. } => {
                            this.save_edited_memory(window, cx);
                        }
                        _ => {}
                    }),
                );
            self.edit_memory_input = Some(input);
        }
    }

    fn sync_selected_project_inputs(
        &mut self,
        project: Option<&ProjectView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = project else {
            return;
        };

        let incoming = OverviewSnapshot::from_project(project);
        let switched_project = self
            .synced_snapshot
            .as_ref()
            .is_none_or(|prev| prev.id != incoming.id);

        let should_apply = if switched_project {
            self.editing_memory_idx = None;
            self.files_project_id = None;
            self.files_folder_key = None;
            self.files_state = FilesLoadState::Idle;
            self.expanded_dirs.clear();
            self.artifacts_project_id = None;
            self.artifacts_state = ArtifactsLoadState::Idle;
            true
        } else if let Some(prev) = &self.synced_snapshot {
            *prev != incoming && !self.is_overview_dirty_against(prev, cx)
        } else {
            true
        };

        if should_apply {
            if let Some(ref inp) = self.edit_name_input {
                let val = incoming.name.clone();
                inp.update(cx, |s, cx| s.set_value(val, window, cx));
            }
            if let Some(ref inp) = self.edit_desc_input {
                let val = incoming.description.clone();
                inp.update(cx, |s, cx| s.set_value(val, window, cx));
            }
            if let Some(ref inp) = self.edit_inst_input {
                let val = incoming.instructions.clone();
                inp.update(cx, |s, cx| s.set_value(val, window, cx));
            }
            if let Some(ref inp) = self.edit_folder_input {
                let val = incoming.folder.clone();
                inp.update(cx, |s, cx| s.set_value(val, window, cx));
            }
            self.edit_mode = incoming.mode;
            self.synced_snapshot = Some(incoming);
        }

        if self.tab == ProjectTab::Files
            && project.folder.is_some()
            && project.folder_exists
            && (self.files_project_id.as_deref() != Some(project.id.as_str())
                || self.files_folder_key != project.folder
                || matches!(self.files_state, FilesLoadState::Idle))
        {
            self.fetch_files(project.id.clone(), project.folder.clone(), cx);
        }

        if self.tab == ProjectTab::Artifacts
            && (self.artifacts_project_id.as_deref() != Some(project.id.as_str())
                || matches!(self.artifacts_state, ArtifactsLoadState::Idle))
        {
            self.fetch_artifacts(project.id.clone(), cx);
        }
    }

    fn current_overview_values(&self, cx: &Context<Self>) -> (String, String, String, String) {
        let name = self
            .edit_name_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let desc = self
            .edit_desc_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let inst = self
            .edit_inst_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let folder = self
            .edit_folder_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        (name, desc, inst, folder)
    }

    fn is_overview_dirty_against(&self, snapshot: &OverviewSnapshot, cx: &Context<Self>) -> bool {
        let (name, desc, inst, folder) = self.current_overview_values(cx);
        name.trim() != snapshot.name
            || desc != snapshot.description
            || inst != snapshot.instructions
            || folder.trim() != snapshot.folder
            || (!folder.trim().is_empty() && self.edit_mode != snapshot.mode)
    }

    fn is_overview_dirty(&self, project: &ProjectView, cx: &Context<Self>) -> bool {
        let (name, desc, inst, folder) = self.current_overview_values(cx);
        let orig_folder = project.folder.as_deref().unwrap_or("");
        let orig_mode = project.folder_mode;
        name.trim() != project.name
            || desc != project.description
            || inst != project.instructions
            || folder.trim() != orig_folder
            || (!folder.trim().is_empty() && orig_mode != Some(self.edit_mode))
    }

    fn open_create_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ref inp) = self.create_name_input {
            inp.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
        }
        if let Some(ref inp) = self.create_desc_input {
            inp.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if let Some(ref inp) = self.create_inst_input {
            inp.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if let Some(ref inp) = self.create_folder_input {
            inp.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.create_mode = FolderMode::Readwrite;
        self.create_modal_open = true;
        cx.notify();
    }

    fn submit_create_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .create_name_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() {
            return;
        }
        let description = self
            .create_desc_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default()
            .trim()
            .to_string();
        let instructions = self
            .create_inst_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default()
            .trim()
            .to_string();
        let folder = self
            .create_folder_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default()
            .trim()
            .to_string();

        let body = ProjectCreateBody {
            name: name.chars().take(80).collect(),
            folder: if folder.is_empty() {
                None
            } else {
                Some(folder)
            },
            mode: self.create_mode,
            description: description.chars().take(500).collect(),
            instructions: instructions.chars().take(8000).collect(),
        };

        let stores = self.stores.clone();
        self.stores.projects.update(cx, |p, cx| {
            p.create(body, &stores, cx);
        });
        self.create_modal_open = false;
        if let Some(ref inp) = self.create_name_input {
            inp.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if let Some(ref inp) = self.create_desc_input {
            inp.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if let Some(ref inp) = self.create_inst_input {
            inp.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if let Some(ref inp) = self.create_folder_input {
            inp.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    fn pick_folder_for(
        &mut self,
        target: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bridge = self.stores.bridge.clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = on_tokio(bridge.pick_folder()).await;
            if let Some(path) = picked {
                let _ = cx.update(|window, cx| {
                    target.update(cx, |s, cx| s.set_value(path, window, cx));
                    let _ = this.update(cx, |_, cx| cx.notify());
                });
            }
        })
        .detach();
    }

    fn open_path(&self, path: &str, cx: &mut Context<Self>) {
        if let Err(err) = self.stores.bridge.open_path(path) {
            self.stores.app.update(cx, |app, cx| {
                app.toast_error(err, cx);
            });
        }
    }

    fn reveal_path(&self, path: &str, cx: &mut Context<Self>) {
        if let Err(err) = self.stores.bridge.show_in_folder(path) {
            self.stores.app.update(cx, |app, cx| {
                app.toast_error(err, cx);
            });
        }
    }

    fn save_overview(&mut self, project: &ProjectView, cx: &mut Context<Self>) {
        let (name_raw, desc, inst, folder_raw) = self.current_overview_values(cx);
        let name = name_raw.trim().to_string();
        if name.is_empty() {
            self.stores.app.update(cx, |app, cx| {
                app.toast_error("Project name cannot be empty.", cx);
            });
            return;
        }
        let folder_trimmed = folder_raw.trim().to_string();
        let orig_folder = project.folder.as_deref().unwrap_or("");
        let folder_changed = folder_trimmed != orig_folder;
        let folder_patch = if folder_changed {
            Some(folder_trimmed.clone())
        } else {
            None
        };

        let mode = self.edit_mode;
        let patch = ProjectUpdateBody {
            name: Some(name.chars().take(80).collect()),
            folder: folder_patch,
            mode,
            description: Some(desc.chars().take(500).collect()),
            instructions: Some(inst.chars().take(8000).collect()),
            memory: None,
        };

        let project_id = project.id.clone();
        let mode_changed = !folder_trimmed.is_empty() && project.folder_mode != Some(mode);
        let existing_root_needs_mode_update = !folder_trimmed.is_empty()
            && self
                .stores
                .tools
                .read(cx)
                .info
                .as_ref()
                .is_some_and(|info| {
                    info.roots
                        .iter()
                        .any(|r| r.path == folder_trimmed && r.mode != mode)
                });
        let stores = self.stores.clone();

        self.pending_save_toast_id = Some(project_id.clone());
        self.stores.projects.update(cx, |p, cx| {
            p.update(project_id, patch, &stores, cx);
        });

        if (mode_changed && !folder_changed) || existing_root_needs_mode_update {
            self.stores.tools.update(cx, |t, cx| {
                t.add_root(folder_trimmed, mode, &stores, cx);
            });
        }

        // Update local snapshot so subsequent renders keep consistent state until store updates.
        self.synced_snapshot = Some(OverviewSnapshot {
            id: project.id.clone(),
            name: name.chars().take(80).collect(),
            description: desc.chars().take(500).collect(),
            instructions: inst.chars().take(8000).collect(),
            folder: folder_raw.trim().to_string(),
            mode,
        });
        cx.notify();
    }

    fn toggle_active(&mut self, project_id: String, cx: &mut Context<Self>) {
        let is_active = self.stores.projects.read(cx).active_id.as_deref() == Some(&project_id);
        self.stores.projects.update(cx, |p, cx| {
            p.set_active(if is_active { None } else { Some(project_id) }, cx);
        });
    }

    fn select_project(&mut self, project_id: String, cx: &mut Context<Self>) {
        self.stores.projects.update(cx, |p, cx| {
            p.select(Some(project_id), cx);
        });
    }

    fn open_in_workspace(
        &mut self,
        project_id: String,
        mode: WorkspaceMode,
        cx: &mut Context<Self>,
    ) {
        self.stores.projects.update(cx, |p, cx| {
            p.set_active(Some(project_id), cx);
        });
        let stores = self.stores.clone();
        self.stores.chat.update(cx, |chat, cx| {
            chat.new_chat(&stores, cx);
        });
        self.stores.run.update(cx, |run, cx| {
            run.set_mode(mode, cx);
        });
        self.stores.app.update(cx, |app, cx| {
            app.set_page(PageId::Workspace, cx);
        });
    }

    fn open_task_in_workspace(&mut self, conversation_id: String, cx: &mut Context<Self>) {
        let stores = self.stores.clone();
        cx.spawn(async move |_, cx| {
            cx.update(|cx| {
                live_runs::open_task(conversation_id, &stores, cx);
                stores.app.update(cx, |app, cx| {
                    app.set_page(PageId::Workspace, cx);
                });
            });
        })
        .detach();
    }

    fn fetch_files(
        &mut self,
        project_id: String,
        folder_key: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let is_new_target = self.files_project_id.as_deref() != Some(project_id.as_str())
            || self.files_folder_key != folder_key;
        self.files_project_id = Some(project_id.clone());
        self.files_folder_key = folder_key;
        self.files_state = FilesLoadState::Loading;
        self.files_request_seq = self.files_request_seq.wrapping_add(1);
        let seq = self.files_request_seq;
        let stores = self.stores.clone();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = ProjectsStore::fetch_files(&stores, &project_id).await;
            let _ = this.update(cx, |view, cx| {
                if view.files_request_seq != seq {
                    return;
                }
                match res {
                    Ok(resp) => {
                        if is_new_target {
                            view.expanded_dirs.clear();
                            for node in &resp.tree {
                                if let FileNode::Dir { name, children } = node {
                                    if children.len() <= 12 {
                                        view.expanded_dirs.insert(name.clone());
                                    }
                                }
                            }
                        }
                        view.files_state = FilesLoadState::Loaded(resp);
                    }
                    Err(e) => {
                        view.files_state = FilesLoadState::Error(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fetch_artifacts(&mut self, project_id: String, cx: &mut Context<Self>) {
        self.artifacts_project_id = Some(project_id.clone());
        self.artifacts_state = ArtifactsLoadState::Loading;
        self.artifacts_request_seq = self.artifacts_request_seq.wrapping_add(1);
        let seq = self.artifacts_request_seq;
        let stores = self.stores.clone();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = ProjectsStore::fetch_artifacts(&stores, &project_id).await;
            let _ = this.update(cx, |view, cx| {
                if view.artifacts_request_seq != seq {
                    return;
                }
                match res {
                    Ok(items) => {
                        view.artifacts_state = ArtifactsLoadState::Loaded(items);
                    }
                    Err(e) => {
                        view.artifacts_state = ArtifactsLoadState::Error(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn add_memory_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = resolve_current_project(self.stores.projects.read(cx)).cloned() else {
            return;
        };
        let raw = self
            .new_memory_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if project.memory.len() >= 200 {
            self.stores.app.update(cx, |app, cx| {
                app.toast_error("Maximum of 200 memory entries reached.", cx);
            });
            return;
        }
        let mut next = project.memory.clone();
        next.push(trimmed.chars().take(500).collect());
        if let Some(ref inp) = self.new_memory_input {
            inp.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.update_memory(&project, next, cx);
    }

    fn begin_edit_memory(
        &mut self,
        idx: usize,
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing_memory_idx = Some(idx);
        if let Some(ref inp) = self.edit_memory_input {
            inp.update(cx, |s, cx| {
                s.set_value(current, window, cx);
                s.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn save_edited_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.editing_memory_idx else {
            return;
        };
        let Some(project) = resolve_current_project(self.stores.projects.read(cx)).cloned() else {
            self.editing_memory_idx = None;
            return;
        };
        let raw = self
            .edit_memory_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut next = project.memory.clone();
        if idx < next.len() {
            next[idx] = trimmed.chars().take(500).collect();
            self.update_memory(&project, next, cx);
        }
        self.editing_memory_idx = None;
        if let Some(ref inp) = self.edit_memory_input {
            inp.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    fn remove_memory(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(project) = resolve_current_project(self.stores.projects.read(cx)).cloned() else {
            return;
        };
        let mut next = project.memory.clone();
        if idx >= next.len() {
            return;
        }
        next.remove(idx);
        if self.editing_memory_idx == Some(idx) {
            self.editing_memory_idx = None;
        } else if let Some(editing) = self.editing_memory_idx {
            if editing > idx {
                self.editing_memory_idx = Some(editing - 1);
            }
        }
        self.update_memory(&project, next, cx);
    }

    fn update_memory(
        &mut self,
        project: &ProjectView,
        memory: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let patch = ProjectUpdateBody {
            name: None,
            folder: None,
            mode: project.folder_mode.unwrap_or(FolderMode::Readwrite),
            description: None,
            instructions: None,
            memory: Some(memory),
        };
        let stores = self.stores.clone();
        let id = project.id.clone();
        self.stores.projects.update(cx, |p, cx| {
            p.update(id, patch, &stores, cx);
        });
    }

    fn render_project_list(
        &self,
        projects: &[ProjectView],
        selected_id: Option<&str>,
        active_id: Option<&str>,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut list = div().w(px(310.0)).flex_shrink_0().flex().flex_col().gap_2();

        for p in projects {
            let pid = p.id.clone();
            let pid_for_select = pid.clone();
            let pid_for_toggle = pid.clone();
            let is_selected = selected_id == Some(p.id.as_str());
            let is_active = active_id == Some(p.id.as_str());
            let conv_count = p.conversation_count.unwrap_or(0);
            let conv_label = if conv_count == 1 {
                "1 conversation".to_string()
            } else {
                format!("{conv_count} conversations")
            };

            let card_bg = if is_selected {
                theme.brand_soft.opacity(0.6)
            } else {
                theme.surface
            };
            let card_border = if is_selected {
                theme.brand.opacity(0.45)
            } else {
                theme.border
            };

            let folder_badge = match &p.folder {
                Some(_) if !p.folder_exists => Badge::new("Folder missing")
                    .tone(BadgeTone::Red)
                    .icon(OrqisIcon::AlertTriangle),
                Some(_) => match p.folder_mode {
                    Some(FolderMode::Readwrite) => {
                        Badge::new("Read & write").tone(BadgeTone::Green)
                    }
                    Some(FolderMode::Read) => Badge::new("Read only").tone(BadgeTone::Blue),
                    None => Badge::new("Not connected").tone(BadgeTone::Amber),
                },
                None => Badge::new("No folder").tone(BadgeTone::Gray),
            };

            let card = div()
                .id(ElementId::Name(format!("project-card-{pid}").into()))
                .w_full()
                .rounded(px(16.0))
                .border_1()
                .border_color(card_border)
                .bg(card_bg)
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .id(ElementId::Name(format!("project-card-body-{pid}").into()))
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_project(pid_for_select.clone(), cx);
                        }))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(icon(
                                    OrqisIcon::FolderOpen,
                                    px(18.0),
                                    if is_selected {
                                        theme.brand_ink
                                    } else {
                                        theme.muted
                                    },
                                ))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .text_size(px(14.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.text)
                                        .child(p.name.clone()),
                                )
                                .when(is_active, |el| {
                                    el.child(Badge::new("Active").tone(BadgeTone::Green))
                                }),
                        )
                        .when(!p.description.is_empty(), |el| {
                            el.child(
                                div()
                                    .mt_1()
                                    .max_h(px(36.0))
                                    .overflow_hidden()
                                    .text_size(px(12.5))
                                    .text_color(theme.muted)
                                    .child(p.description.clone()),
                            )
                        })
                        .child(
                            div()
                                .mt_2()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(folder_badge)
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(theme.faint)
                                        .child(conv_label),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme.border.opacity(0.6))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.faint)
                                .child(format!("Updated {}", fmt_ago(p.updated_at))),
                        )
                        .child(
                            Button::new(ElementId::Name(
                                format!("project-active-btn-{pid}").into(),
                            ))
                            .size(ButtonSize::Sm)
                            .variant(if is_active {
                                ButtonVariant::Soft
                            } else {
                                ButtonVariant::Ghost
                            })
                            .label(if is_active {
                                "Clear Active"
                            } else {
                                "Set Active"
                            })
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.toggle_active(pid_for_toggle.clone(), cx);
                                },
                            )),
                        ),
                );

            list = list.child(card);
        }

        list
    }

    fn render_detail_panel(
        &mut self,
        project: &ProjectView,
        active_id: Option<&str>,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_active = active_id == Some(project.id.as_str());
        let pid_toggle = project.id.clone();
        let pid_task = project.id.clone();
        let pid_chat = project.id.clone();
        let folder_for_open = project.folder.clone();

        Card::new()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap_4()
                    .px_6()
                    .pt_5()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(19.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(project.name.clone()),
                                    )
                                    .when(is_active, |el| {
                                        el.child(Badge::new("Active").tone(BadgeTone::Green))
                                    }),
                            )
                            .child(
                                div()
                                    .mt(px(6.0))
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .text_size(px(12.5))
                                    .text_color(theme.muted)
                                    .child(icon(OrqisIcon::Link2, px(14.0), theme.muted))
                                    .when_some(folder_for_open.clone(), |el, folder| {
                                        el.child(
                                            div()
                                                .max_w(px(420.0))
                                                .truncate()
                                                .font_family(theme.font_mono.clone())
                                                .text_size(px(12.0))
                                                .text_color(theme.text)
                                                .child(folder.clone()),
                                        )
                                        .child(if !project.folder_exists {
                                            Badge::new("Folder missing")
                                                .tone(BadgeTone::Red)
                                                .icon(OrqisIcon::AlertTriangle)
                                        } else {
                                            match project.folder_mode {
                                                Some(FolderMode::Readwrite) => {
                                                    Badge::new("Read & write")
                                                        .tone(BadgeTone::Green)
                                                }
                                                Some(FolderMode::Read) => {
                                                    Badge::new("Read only").tone(BadgeTone::Blue)
                                                }
                                                None => Badge::new("Not connected to tools")
                                                    .tone(BadgeTone::Amber),
                                            }
                                        })
                                        .when(
                                            project.folder_exists,
                                            |el| {
                                                let open_folder = folder.clone();
                                                el.child(
                                                    Button::new("detail-open-folder-btn")
                                                        .size(ButtonSize::Sm)
                                                        .variant(ButtonVariant::Ghost)
                                                        .icon(OrqisIcon::ExternalLink)
                                                        .label("Open folder")
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.open_path(&open_folder, cx);
                                                            },
                                                        )),
                                                )
                                            },
                                        )
                                    })
                                    .when(folder_for_open.is_none(), |el| {
                                        el.child(div().text_color(theme.faint).child(
                                            "No folder: agents work in Orqis's scratch folder",
                                        ))
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("detail-active-toggle-btn")
                                    .variant(if is_active {
                                        ButtonVariant::Soft
                                    } else {
                                        ButtonVariant::Secondary
                                    })
                                    .label(if is_active {
                                        "Clear Active"
                                    } else {
                                        "Set Active"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_active(pid_toggle.clone(), cx);
                                    })),
                            )
                            .child(
                                Button::new("detail-new-task-btn")
                                    .icon(OrqisIcon::Layers)
                                    .label("New task")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_in_workspace(
                                            pid_task.clone(),
                                            WorkspaceMode::Autonomous,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("detail-new-chat-btn")
                                    .primary()
                                    .icon(OrqisIcon::MessageSquarePlus)
                                    .label("New chat")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_in_workspace(
                                            pid_chat.clone(),
                                            WorkspaceMode::Chat,
                                            cx,
                                        );
                                    })),
                            ),
                    ),
            )
            .when(is_active, |el| {
                el.child(
                    div()
                        .mx_6()
                        .mt_2()
                        .text_size(px(12.0))
                        .text_color(theme.brand_ink)
                        .child("New chats and tasks in the Workspace go into this project."),
                )
            })
            .child({
                let view = cx.entity().downgrade();
                Tabs::new(
                    "project-detail-tabs",
                    vec![
                        TabItem::new(ProjectTab::Overview, "Overview"),
                        TabItem::new(ProjectTab::Files, "Files"),
                        TabItem::new(ProjectTab::Artifacts, "Artifacts"),
                        TabItem::new(
                            ProjectTab::Memory,
                            format!("Memory ({})", project.memory.len()),
                        ),
                    ],
                    self.tab,
                )
                .mx_6()
                .mt_4()
                .on_change(move |next_tab, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.tab = next_tab;
                        cx.notify();
                    });
                })
            })
            .child(
                div().p_6().child(match self.tab {
                    ProjectTab::Overview => self
                        .render_overview_tab(project, theme, cx)
                        .into_any_element(),
                    ProjectTab::Files => {
                        self.render_files_tab(project, theme, cx).into_any_element()
                    }
                    ProjectTab::Artifacts => self
                        .render_artifacts_tab(project, theme, cx)
                        .into_any_element(),
                    ProjectTab::Memory => self
                        .render_memory_tab(project, theme, cx)
                        .into_any_element(),
                }),
            )
    }

    fn render_overview_tab(
        &self,
        project: &ProjectView,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dirty = self.is_overview_dirty(project, cx);
        let name_empty = self
            .edit_name_input
            .as_ref()
            .is_none_or(|e| e.read(cx).value().trim().is_empty());
        let folder_val = self
            .edit_folder_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();

        let project_for_save = project.clone();
        let pid_delete = project.id.clone();
        let pname_delete = project.name.clone();
        let folder_state = self.edit_folder_input.clone();
        let folder_for_open = folder_val.clone();

        div()
            .flex()
            .flex_col()
            .gap_5()
            .when_some(self.edit_name_input.clone(), |el, inp| {
                el.child(Field::new("Name").child(Input::new(&inp).w_full()))
            })
            .when_some(self.edit_desc_input.clone(), |el, inp| {
                el.child(Field::new("Description").child(Input::new(&inp).w_full()))
            })
            .when_some(self.edit_inst_input.clone(), |el, inp| {
                el.child(
                    Field::new("Project instructions")
                        .hint("Added to the system prompt of every chat, the planner and every agent in this project.")
                        .child(Textarea::new(&inp).w_full().h(px(160.0))),
                )
            })
            .child(
                Field::new("Folder")
                    .hint("Agents work here by default in this project. Leave empty to disconnect the folder.")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when_some(folder_state.clone(), |el, inp| {
                                el.child(div().min_w_0().flex_1().child(Input::new(&inp).w_full()))
                            })
                            .child(
                                Button::new("overview-browse-folder-btn")
                                    .icon(OrqisIcon::FolderPlus)
                                    .label("Browse")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(target) = this.edit_folder_input.clone() {
                                            this.pick_folder_for(target, window, cx);
                                        }
                                    })),
                            )
                            .when(!folder_for_open.is_empty(), |el| {
                                let open_target = folder_for_open.clone();
                                el.child(
                                    Button::new("overview-open-folder-btn")
                                        .icon(OrqisIcon::ExternalLink)
                                        .label("Open")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_path(&open_target, cx);
                                        })),
                                )
                                .child(
                                    Button::new("overview-clear-folder-btn")
                                        .variant(ButtonVariant::Ghost)
                                        .label("Clear")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let Some(ref inp) = this.edit_folder_input {
                                                inp.update(cx, |s, cx| s.set_value("", window, cx));
                                            }
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            )
            .when(!folder_val.is_empty(), |el| {
                el.child(
                    Field::new("Agent access")
                        .hint("Writes still follow the permissions on the Tools page (by default Orqis asks first).")
                        .child(
                            div().flex().child({
                                let view = cx.entity().downgrade();
                                Segmented::new(
                                    "overview-folder-mode",
                                    vec![
                                        SegmentedOption::new(
                                            FolderMode::Readwrite,
                                            "Read & write",
                                        ),
                                        SegmentedOption::new(FolderMode::Read, "Read only"),
                                    ],
                                    self.edit_mode,
                                )
                                .on_change(move |mode, _, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        this.edit_mode = mode;
                                        cx.notify();
                                    });
                                })
                            }),
                        ),
                )
            })
            .child(
                div()
                    .mt_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt_5()
                    .child(
                        Button::new("overview-delete-btn")
                            .danger()
                            .size(ButtonSize::Sm)
                            .icon(OrqisIcon::Trash2)
                            .label("Delete project")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.delete_modal_project =
                                    Some((pid_delete.clone(), pname_delete.clone()));
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("overview-save-btn")
                            .primary()
                            .disabled(!dirty || name_empty)
                            .label("Save")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.save_overview(&project_for_save, cx);
                            })),
                    ),
            )
    }

    fn render_files_tab(
        &self,
        project: &ProjectView,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(ref folder) = project.folder else {
            return Empty::new(OrqisIcon::Folder, "No folder connected")
                .hint("Connect a folder to browse it here and let agents work in it.")
                .into_any_element();
        };
        if !project.folder_exists {
            return Empty::new(OrqisIcon::AlertTriangle, "The folder no longer exists")
                .hint(folder.clone())
                .into_any_element();
        }

        let pid_refresh = project.id.clone();
        let folder_refresh = project.folder.clone();
        let folder_open = folder.clone();
        let folder_reveal = folder.clone();
        let query = self
            .files_search_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();

        let toolbar = div()
            .mb_4()
            .flex()
            .items_center()
            .gap_2()
            .when_some(self.files_search_input.clone(), |el, inp| {
                el.child(
                    div().min_w_0().flex_1().child(
                        Input::new(&inp)
                            .prefix(icon(OrqisIcon::Search, px(15.0), theme.faint))
                            .cleanable(true)
                            .w_full(),
                    ),
                )
            })
            .child(
                Button::new("files-refresh-btn")
                    .icon(OrqisIcon::RefreshCw)
                    .icon_only(true)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.fetch_files(pid_refresh.clone(), folder_refresh.clone(), cx);
                    })),
            )
            .child(
                Button::new("files-open-folder-btn")
                    .icon(OrqisIcon::ExternalLink)
                    .label("Open folder")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_path(&folder_open, cx);
                    })),
            )
            .child(
                Button::new("files-reveal-folder-btn")
                    .icon(OrqisIcon::FolderSearch)
                    .label("Reveal")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.reveal_path(&folder_reveal, cx);
                    })),
            );

        let body = match &self.files_state {
            FilesLoadState::Idle | FilesLoadState::Loading => div()
                .py_8()
                .text_center()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child("Loading files…")
                .into_any_element(),
            FilesLoadState::Error(err) => div()
                .py_4()
                .text_size(px(12.5))
                .text_color(theme.danger)
                .child(err.clone())
                .into_any_element(),
            FilesLoadState::Loaded(data) => {
                if !query.is_empty() {
                    let q_lower = query.to_lowercase();
                    let mut matches = Vec::new();
                    flatten_files(&data.tree, "", &mut matches);
                    matches.retain(|f| f.rel.to_lowercase().contains(&q_lower));
                    if matches.is_empty() {
                        div()
                            .py_8()
                            .text_center()
                            .text_size(px(12.5))
                            .text_color(theme.muted)
                            .child(format!("No files match “{query}”."))
                            .into_any_element()
                    } else {
                        let mut list = div().flex().flex_col().gap(px(2.0));
                        for (ix, item) in matches.into_iter().enumerate() {
                            list = list.child(self.render_file_row(
                                &format!("search-file-{ix}"),
                                &item.rel,
                                true,
                                item.size,
                                item.path,
                                item.generated,
                                0,
                                theme,
                                cx,
                            ));
                        }
                        list.into_any_element()
                    }
                } else if data.tree.is_empty() {
                    Empty::new(OrqisIcon::Folder, "This folder is empty").into_any_element()
                } else {
                    let mut rows = Vec::new();
                    self.render_tree_nodes(&data.tree, "", 0, &mut rows, theme, cx);
                    div()
                        .flex()
                        .flex_col()
                        .child(div().flex().flex_col().gap(px(2.0)).children(rows))
                        .when(data.truncated, |el| {
                            el.child(
                                div()
                                    .mt_3()
                                    .text_size(px(12.0))
                                    .text_color(theme.faint)
                                    .child("Showing the first 600 items."),
                            )
                        })
                        .into_any_element()
                }
            }
        };

        div()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(body)
            .into_any_element()
    }

    fn render_tree_nodes(
        &self,
        nodes: &[FileNode],
        prefix: &str,
        depth: usize,
        out: &mut Vec<AnyElement>,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) {
        for (ix, node) in nodes.iter().enumerate() {
            match node {
                FileNode::Dir { name, children } => {
                    let rel = if prefix.is_empty() {
                        name.clone()
                    } else {
                        format!("{prefix}/{name}")
                    };
                    let is_open = self.expanded_dirs.contains(&rel);
                    let toggle_rel = rel.clone();
                    let indent = px(8.0 + (depth as f32) * 18.0);

                    let row = div()
                        .id(ElementId::Name(format!("dir-{rel}-{ix}").into()))
                        .flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .rounded(px(8.0))
                        .py(px(6.0))
                        .pr_2()
                        .pl(indent)
                        .cursor(CursorStyle::PointingHand)
                        .hover(|s| s.bg(theme.surface_2))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.expanded_dirs.contains(&toggle_rel) {
                                this.expanded_dirs.remove(&toggle_rel);
                            } else {
                                this.expanded_dirs.insert(toggle_rel.clone());
                            }
                            cx.notify();
                        }))
                        .child(icon(
                            if is_open {
                                OrqisIcon::ChevronDown
                            } else {
                                OrqisIcon::ChevronRight
                            },
                            px(14.0),
                            theme.faint,
                        ))
                        .child(icon(OrqisIcon::Folder, px(16.0), theme.brand))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(13.0))
                                .text_color(theme.text)
                                .child(name.clone()),
                        );

                    out.push(row.into_any_element());
                    if is_open {
                        self.render_tree_nodes(children, &rel, depth + 1, out, theme, cx);
                    }
                }
                FileNode::File {
                    name,
                    size,
                    path,
                    generated,
                } => {
                    let row_id = if prefix.is_empty() {
                        format!("file-{name}-{ix}")
                    } else {
                        format!("file-{prefix}/{name}-{ix}")
                    };
                    out.push(
                        self.render_file_row(
                            &row_id, name, false, *size, path, *generated, depth, theme, cx,
                        )
                        .into_any_element(),
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_file_row(
        &self,
        row_id: &str,
        label: &str,
        mono: bool,
        size: Option<u64>,
        path: &str,
        generated: bool,
        depth: usize,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let indent = px(8.0 + (depth as f32) * 18.0);
        let open_path = path.to_string();
        let reveal_path = path.to_string();

        div()
            .id(ElementId::Name(row_id.to_string().into()))
            .flex()
            .w_full()
            .items_center()
            .gap_2()
            .rounded(px(8.0))
            .py(px(5.0))
            .pr_2()
            .pl(indent)
            .hover(|s| s.bg(theme.surface_2))
            .child(div().w(px(14.0)))
            .child(icon(OrqisIcon::File, px(15.0), theme.muted))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .when(mono, |el| el.font_family(theme.font_mono.clone()))
                    .text_size(px(if mono { 12.5 } else { 13.0 }))
                    .text_color(theme.text)
                    .child(label.to_string()),
            )
            .when(generated, |el| {
                el.child(Badge::new("by agents").tone(BadgeTone::Green))
            })
            .child(
                div()
                    .w(px(68.0))
                    .text_right()
                    .text_size(px(12.0))
                    .text_color(theme.faint)
                    .child(fmt_size(size)),
            )
            .child(
                Button::new(ElementId::Name(format!("{row_id}-open").into()))
                    .size(ButtonSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .icon(OrqisIcon::ExternalLink)
                    .label("Open")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_path(&open_path, cx);
                    })),
            )
            .child(
                Button::new(ElementId::Name(format!("{row_id}-reveal").into()))
                    .size(ButtonSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .icon(OrqisIcon::FolderSearch)
                    .label("Reveal")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.reveal_path(&reveal_path, cx);
                    })),
            )
    }

    fn render_artifacts_tab(
        &self,
        project: &ProjectView,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pid_refresh = project.id.clone();

        let header = div()
            .mb_4()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child("Deliverables created or modified by agents in this project."),
            )
            .child(
                Button::new("artifacts-refresh-btn")
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::RefreshCw)
                    .label("Refresh")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.fetch_artifacts(pid_refresh.clone(), cx);
                    })),
            );

        let body = match &self.artifacts_state {
            ArtifactsLoadState::Idle | ArtifactsLoadState::Loading => div()
                .py_8()
                .text_center()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child("Loading artifacts…")
                .into_any_element(),
            ArtifactsLoadState::Error(err) => div()
                .py_4()
                .text_size(px(12.5))
                .text_color(theme.danger)
                .child(err.clone())
                .into_any_element(),
            ArtifactsLoadState::Loaded(items) if items.is_empty() => {
                Empty::new(OrqisIcon::Sparkles, "No generated files yet")
                    .hint(
                        "Files that agents create or change in this project's tasks show up here.",
                    )
                    .into_any_element()
            }
            ArtifactsLoadState::Loaded(items) => {
                let mut list = div().flex().flex_col().gap_3();
                for (ix, item) in items.iter().enumerate() {
                    let open_path = item.path.clone();
                    let reveal_path = item.path.clone();
                    let conv_id = item.conversation_id.clone();
                    let task_label = if item.exists {
                        if item.task.is_empty() {
                            "Task".to_string()
                        } else {
                            item.task.clone()
                        }
                    } else {
                        "Deleted since".to_string()
                    };

                    let row = div()
                        .id(ElementId::Name(format!("artifact-{ix}").into()))
                        .flex()
                        .items_center()
                        .gap_3()
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface)
                        .px(px(14.0))
                        .py(px(10.0))
                        .when(!item.exists, |el| el.opacity(0.65))
                        .child(icon(OrqisIcon::FileText, px(18.0), theme.brand))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.text)
                                        .child(item.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id(ElementId::Name(
                                                    format!("artifact-task-{ix}").into(),
                                                ))
                                                .cursor(CursorStyle::PointingHand)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.open_task_in_workspace(
                                                        conv_id.clone(),
                                                        cx,
                                                    );
                                                }))
                                                .child(Badge::new(task_label).tone(
                                                    if item.exists {
                                                        BadgeTone::Gray
                                                    } else {
                                                        BadgeTone::Red
                                                    },
                                                )),
                                        )
                                        .when_some(item.agent.clone(), |el, agent| {
                                            el.child(Badge::new(agent).tone(BadgeTone::Blue))
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .child(fmt_size(item.size)),
                        )
                        .child(
                            Button::new(ElementId::Name(format!("artifact-open-{ix}").into()))
                                .size(ButtonSize::Sm)
                                .icon(OrqisIcon::ExternalLink)
                                .label("Open")
                                .disabled(!item.exists)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_path(&open_path, cx);
                                })),
                        )
                        .child(
                            Button::new(ElementId::Name(format!("artifact-reveal-{ix}").into()))
                                .size(ButtonSize::Sm)
                                .icon(OrqisIcon::FolderSearch)
                                .label("Reveal")
                                .disabled(!item.exists)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reveal_path(&reveal_path, cx);
                                })),
                        );

                    list = list.child(row);
                }
                list.into_any_element()
            }
        };

        div()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .into_any_element()
    }

    fn render_memory_tab(
        &self,
        project: &ProjectView,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let new_mem_empty = self
            .new_memory_input
            .as_ref()
            .is_none_or(|e| e.read(cx).value().trim().is_empty());
        let edit_mem_empty = self
            .edit_memory_input
            .as_ref()
            .is_none_or(|e| e.read(cx).value().trim().is_empty());

        let mut list = div().flex().flex_col().gap(px(8.0));

        if project.memory.is_empty() {
            list = list.child(
                div()
                    .py_4()
                    .text_size(px(12.5))
                    .text_color(theme.faint)
                    .child("Nothing remembered yet."),
            );
        } else {
            for (idx, memo) in project.memory.iter().enumerate() {
                if self.editing_memory_idx == Some(idx) {
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(px(12.0))
                            .border_1()
                            .border_color(theme.brand.opacity(0.45))
                            .bg(theme.surface_2)
                            .px_3()
                            .py_2()
                            .when_some(self.edit_memory_input.clone(), |el, inp| {
                                el.child(div().min_w_0().flex_1().child(Input::new(&inp).w_full()))
                            })
                            .child(
                                Button::new(ElementId::Name(format!("memo-save-{idx}").into()))
                                    .primary()
                                    .size(ButtonSize::Sm)
                                    .icon(OrqisIcon::Check)
                                    .label("Save")
                                    .disabled(edit_mem_empty)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_edited_memory(window, cx);
                                    })),
                            )
                            .child(
                                Button::new(ElementId::Name(format!("memo-cancel-{idx}").into()))
                                    .ghost()
                                    .size(ButtonSize::Sm)
                                    .icon(OrqisIcon::X)
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.editing_memory_idx = None;
                                        cx.notify();
                                    })),
                            ),
                    );
                } else {
                    let memo_for_edit = memo.clone();
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(px(12.0))
                            .bg(theme.surface_2)
                            .px_3()
                            .py_2()
                            .child(icon(OrqisIcon::Sparkles, px(15.0), theme.brand))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_size(px(13.0))
                                    .text_color(theme.text)
                                    .child(memo.clone()),
                            )
                            .child(
                                IconButton::new(
                                    ElementId::Name(format!("memo-edit-{idx}").into()),
                                    OrqisIcon::Pencil,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.begin_edit_memory(
                                            idx,
                                            memo_for_edit.clone(),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                IconButton::new(
                                    ElementId::Name(format!("memo-del-{idx}").into()),
                                    OrqisIcon::Trash2,
                                )
                                .color(theme.danger)
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.remove_memory(idx, cx);
                                    },
                                )),
                            ),
                    );
                }
            }
        }

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(icon(OrqisIcon::Brain, px(16.0), theme.muted))
                    .child("Persistent memory"),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child("Facts every chat and agent in this project is told. Keep them short."),
            )
            .child(list)
            .child(
                div()
                    .mt_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when_some(self.new_memory_input.clone(), |el, inp| {
                        el.child(div().min_w_0().flex_1().child(Input::new(&inp).w_full()))
                    })
                    .child(
                        Button::new("memory-add-btn")
                            .icon(OrqisIcon::Plus)
                            .label("Add")
                            .disabled(new_mem_empty)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_memory_from_input(window, cx);
                            })),
                    ),
            )
    }

    fn render_create_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name_empty = self
            .create_name_input
            .as_ref()
            .is_none_or(|e| e.read(cx).value().trim().is_empty());
        let folder_non_empty = self
            .create_folder_input
            .as_ref()
            .is_some_and(|e| !e.read(cx).value().trim().is_empty());

        let view_close = cx.entity().downgrade();
        let view_mode = cx.entity().downgrade();

        Modal::new("create-project-modal", self.create_modal_open, "New project")
            .width(px(560.0))
            .on_close(move |_, cx| {
                let _ = view_close.update(cx, |this, cx| {
                    this.create_modal_open = false;
                    cx.notify();
                });
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_5()
                    .when_some(self.create_name_input.clone(), |el, inp| {
                        el.child(Field::new("Name").child(Input::new(&inp).w_full()))
                    })
                    .when_some(self.create_desc_input.clone(), |el, inp| {
                        el.child(
                            Field::new("Description (optional)").child(Input::new(&inp).w_full()),
                        )
                    })
                    .when_some(self.create_inst_input.clone(), |el, inp| {
                        el.child(
                            Field::new("Instructions (optional)")
                                .hint("Added to the system prompt of every chat, planner, and agent in this project.")
                                .child(Textarea::new(&inp).w_full().h(px(108.0))),
                        )
                    })
                    .child(
                        Field::new("Folder (optional)")
                            .hint("Agents work here by default in this project. It's added to the folders on the Tools page.")
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when_some(self.create_folder_input.clone(), |el, inp| {
                                        el.child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .child(Input::new(&inp).w_full()),
                                        )
                                    })
                                    .child(
                                        Button::new("create-browse-folder-btn")
                                            .icon(OrqisIcon::FolderPlus)
                                            .label("Browse")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                if let Some(target) =
                                                    this.create_folder_input.clone()
                                                {
                                                    this.pick_folder_for(target, window, cx);
                                                }
                                            })),
                                    ),
                            ),
                    )
                    .when(folder_non_empty, |el| {
                        el.child(
                            Field::new("Agent access")
                                .hint("Writes still follow the permissions on the Tools page (by default Orqis asks first).")
                                .child(
                                    div().flex().child({
                                        let view_mode = view_mode.clone();
                                        Segmented::new(
                                            "create-folder-mode",
                                            vec![
                                                SegmentedOption::new(
                                                    FolderMode::Readwrite,
                                                    "Read & write",
                                                ),
                                                SegmentedOption::new(
                                                    FolderMode::Read,
                                                    "Read only",
                                                ),
                                            ],
                                            self.create_mode,
                                        )
                                        .on_change(move |mode, _, cx| {
                                            let _ = view_mode.update(cx, |this, cx| {
                                                this.create_mode = mode;
                                                cx.notify();
                                            });
                                        })
                                    }),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .pt_1()
                            .child(
                                Button::new("create-cancel-btn")
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.create_modal_open = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("create-submit-btn")
                                    .primary()
                                    .disabled(name_empty)
                                    .label("Create project")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_create_project(window, cx);
                                    })),
                            ),
                    ),
            )
    }

    fn render_delete_modal(&self, theme: &OrqisTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.delete_modal_project.is_some();
        let (pid, pname) = self
            .delete_modal_project
            .clone()
            .unwrap_or_else(|| (String::new(), String::new()));
        let title: SharedString = format!("Delete “{pname}”?").into();
        let pid_confirm = pid.clone();
        let pname_confirm = pname.clone();

        let view_close = cx.entity().downgrade();

        Modal::new("delete-project-modal", open, title)
            .width(px(460.0))
            .on_close(move |_, cx| {
                let _ = view_close.update(cx, |this, cx| {
                    this.delete_modal_project = None;
                    cx.notify();
                });
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_5()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .text_color(theme.text)
                            .child("The project's instructions and memory are deleted. Its conversations stay in History, and its folder and files are not touched."),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("delete-cancel-btn")
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.delete_modal_project = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("delete-confirm-btn")
                                    .danger()
                                    .label("Delete project")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let stores = this.stores.clone();
                                        let id = pid_confirm.clone();
                                        let name = pname_confirm.clone();
                                        this.pending_delete_toast = Some((id.clone(), name));
                                        this.stores.projects.update(cx, |p, cx| {
                                            p.remove(id, &stores, cx);
                                        });
                                        this.delete_modal_project = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
    }
}

impl Render for ProjectsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);

        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let (projects, loaded, active_id, current_project) = {
            let store = self.stores.projects.read(cx);
            (
                store.projects.clone(),
                store.loaded,
                store.active_id.clone(),
                resolve_current_project(store).cloned(),
            )
        };

        self.sync_selected_project_inputs(current_project.as_ref(), window, cx);

        let selected_id = current_project.as_ref().map(|p| p.id.clone());

        let content = if projects.is_empty() && loaded {
            Card::new()
                .child(
                    Empty::new(OrqisIcon::FolderOpen, "No projects yet")
                        .hint("Create one to keep a folder, instructions and remembered facts together for related chats and tasks.")
                        .action(
                            Button::new("empty-new-project-btn")
                                .primary()
                                .icon(OrqisIcon::Plus)
                                .label("New project")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_create_modal(window, cx);
                                })),
                        ),
                )
                .into_any_element()
        } else if projects.is_empty() {
            Card::new()
                .p_8()
                .child(
                    div()
                        .text_center()
                        .text_size(px(13.0))
                        .text_color(theme.muted)
                        .child("Loading projects…"),
                )
                .into_any_element()
        } else {
            let left = self.render_project_list(
                &projects,
                selected_id.as_deref(),
                active_id.as_deref(),
                &theme,
                cx,
            );
            let right = if let Some(ref project) = current_project {
                self.render_detail_panel(project, active_id.as_deref(), &theme, cx)
                    .into_any_element()
            } else {
                Card::new()
                    .flex_1()
                    .p_8()
                    .child(
                        div()
                            .text_center()
                            .text_color(theme.muted)
                            .child("Select a project"),
                    )
                    .into_any_element()
            };

            div()
                .flex()
                .items_start()
                .gap_5()
                .child(left)
                .child(right)
                .into_any_element()
        };

        div()
            .relative()
            .size_full()
            .child(
                PageContainer::new()
                    .child(
                        PageHeader::new("Projects")
                            .subtitle("A project connects a folder and gives every chat and agent in it the same instructions and memory.")
                            .action(
                                Button::new("header-new-project-btn")
                                    .primary()
                                    .icon(OrqisIcon::Plus)
                                    .label("New project")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_create_modal(window, cx);
                                    })),
                            ),
                    )
                    .child(content),
            )
            .child(self.render_create_modal(cx))
            .child(self.render_delete_modal(&theme, cx))
    }
}

fn resolve_current_project(store: &ProjectsStore) -> Option<&ProjectView> {
    store
        .selected_project()
        .or_else(|| store.active_project())
        .or_else(|| store.projects.first())
}

fn flatten_files<'a>(nodes: &'a [FileNode], prefix: &str, out: &mut Vec<FlatFile<'a>>) {
    for node in nodes {
        match node {
            FileNode::Dir { name, children } => {
                let rel = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}/{name}")
                };
                flatten_files(children, &rel, out);
            }
            FileNode::File {
                name,
                size,
                path,
                generated,
            } => {
                let rel = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}/{name}")
                };
                out.push(FlatFile {
                    rel,
                    size: *size,
                    path,
                    generated: *generated,
                });
            }
        }
    }
}

fn fmt_size(size: Option<u64>) -> String {
    match size {
        None => String::new(),
        Some(n) if n < 1024 => format!("{n} B"),
        Some(n) if n < 1024 * 1024 => format!("{:.1} KB", (n as f64) / 1024.0),
        Some(n) => format!("{:.1} MB", (n as f64) / (1024.0 * 1024.0)),
    }
}

fn fmt_ago(ts: f64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let diff = (now - ts).max(0.0);
    if diff < 60.0 {
        return "just now".to_string();
    }
    if diff < 3600.0 {
        return format!("{} min ago", (diff / 60.0).floor() as u64);
    }
    if diff < 86400.0 {
        return format!("{} h ago", (diff / 3600.0).floor() as u64);
    }
    let secs = ts.floor() as i64;
    let nanos = ((ts - (secs as f64)).clamp(0.0, 0.999999) * 1_000_000_000.0) as u32;
    match Local.timestamp_opt(secs, nanos).single() {
        Some(dt) => dt.format("%Y-%m-%d").to_string(),
        None => "recently".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::NoopHostBridge;
    use gpui::TestAppContext;
    use std::sync::Arc;

    fn sample_project(id: &str, name: &str) -> ProjectView {
        ProjectView {
            id: id.to_string(),
            name: name.to_string(),
            folder: Some("/tmp/project-a".to_string()),
            description: "Sample project".to_string(),
            instructions: "Use EUR.".to_string(),
            memory: vec!["Fact 1".to_string(), "Fact 2".to_string()],
            created_at: 1_700_000_000.0,
            updated_at: 1_700_000_100.0,
            conversation_count: Some(3),
            folder_exists: true,
            folder_mode: Some(FolderMode::Readwrite),
        }
    }

    #[test]
    fn fmt_size_and_flatten_files_work() {
        assert_eq!(fmt_size(None), "");
        assert_eq!(fmt_size(Some(512)), "512 B");
        assert_eq!(fmt_size(Some(2048)), "2.0 KB");
        assert_eq!(fmt_size(Some(3 * 1024 * 1024)), "3.0 MB");

        let tree = vec![
            FileNode::Dir {
                name: "charts".to_string(),
                children: vec![FileNode::File {
                    name: "rev.png".to_string(),
                    size: Some(1200),
                    path: "/tmp/p/charts/rev.png".to_string(),
                    generated: true,
                }],
            },
            FileNode::File {
                name: "README.md".to_string(),
                size: Some(42),
                path: "/tmp/p/README.md".to_string(),
                generated: false,
            },
        ];
        let mut flat = Vec::new();
        flatten_files(&tree, "", &mut flat);
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[0].rel, "charts/rev.png");
        assert!(flat[0].generated);
        assert_eq!(flat[1].rel, "README.md");
        assert!(!flat[1].generated);
    }

    #[gpui::test]
    fn projects_view_renders_and_toggles_state(cx: &mut TestAppContext) {
        cx.background_executor.allow_parking();
        let tmp = std::env::temp_dir().join(format!(
            "orqis-projects-view-test-{}.json",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::env::set_var("ORQIS_UI_PREFS_PATH", &tmp);

        let stores = cx.update(|cx| {
            AppStores::new(
                Some("http://127.0.0.1:18765".to_string()),
                Some(Arc::new(NoopHostBridge)),
                cx,
            )
        });

        cx.update(|cx| {
            stores.projects.update(cx, |p, cx| {
                p.projects = vec![
                    sample_project("proj-1", "Alpha"),
                    sample_project("proj-2", "Beta"),
                ];
                p.loaded = true;
                cx.notify();
            });
        });

        let (view, vcx) = cx.add_window_view(|_window, cx| ProjectsView::new(stores.clone(), cx));
        vcx.run_until_parked();

        vcx.update(|_window, cx| {
            view.update(cx, |v, cx| {
                assert_eq!(v.tab, ProjectTab::Overview);
                assert!(v.edit_name_input.is_some());
                assert_eq!(
                    v.edit_name_input
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .value()
                        .as_ref(),
                    "Alpha"
                );

                v.select_project("proj-2".to_string(), cx);
                v.toggle_active("proj-2".to_string(), cx);
            });
        });
        vcx.run_until_parked();

        vcx.update(|_window, cx| {
            view.update(cx, |v, cx| {
                assert_eq!(
                    stores.projects.read(cx).active_id.as_deref(),
                    Some("proj-2")
                );
                assert_eq!(
                    v.edit_name_input
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .value()
                        .as_ref(),
                    "Beta"
                );
                v.tab = ProjectTab::Memory;
                cx.notify();
            });
        });
        vcx.run_until_parked();

        let _ = std::fs::remove_file(&tmp);
    }
}
