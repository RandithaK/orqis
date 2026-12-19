pub mod audio;
pub mod hotkeys;
pub mod native_bridge;
pub mod shell;
pub mod stores;
pub mod views;

pub use audio::{AssistantAudioBridge, Resampler16k};
pub use hotkeys::{HotkeyCommand, HotkeyManager};
pub use native_bridge::{reveal_in_folder, NativeHostBridge, ShellCommand};
pub use shell::{
    assistant_overlay_bounds, close_assistant_overlay, open_assistant_overlay, ApprovalDialog,
    SharedOverlayHandle, Sidebar, StudioApp, TitleBar,
};
pub use stores::{
    AppStore, AppStores, ConnectionStatus, ConnectionStore, EngineClient, HostBridge,
    NoopHostBridge, PageId, ThemePref, WorkspaceMode,
};
pub use views::{
    ActiveViewEntity, AgentsView, AssistantOverlayView, AssistantView, ComingSoonView, HistoryView,
    HomeView, ImagesView, ModelsView, OrchestrationView, ProjectsView, ResourcesView, SettingsView,
    ToolsView, ViewRegistry, WorkspaceView,
};
