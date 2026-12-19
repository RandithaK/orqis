use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use url::Url;

use crate::audio::AssistantAudioBridge;
use crate::stores::HostBridge;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellCommand {
    ShowAssistantOverlay(bool),
    QuitApp,
    MinimizeWindow,
    ToggleMaximizeWindow,
}

/// Native OS implementation of [`HostBridge`] for `orqis-studio`.
pub struct NativeHostBridge {
    audio: Arc<AssistantAudioBridge>,
    cmd_tx: UnboundedSender<ShellCommand>,
}

impl NativeHostBridge {
    pub fn new(audio: Arc<AssistantAudioBridge>) -> (Self, UnboundedReceiver<ShellCommand>) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        (Self { audio, cmd_tx }, cmd_rx)
    }

    pub fn with_sender(
        audio: Arc<AssistantAudioBridge>,
        cmd_tx: UnboundedSender<ShellCommand>,
    ) -> Self {
        Self { audio, cmd_tx }
    }

    pub fn audio(&self) -> &Arc<AssistantAudioBridge> {
        &self.audio
    }
}

impl HostBridge for NativeHostBridge {
    fn pick_folder(&self) -> BoxFuture<'static, Option<String>> {
        Box::pin(async {
            rfd::AsyncFileDialog::new()
                .pick_folder()
                .await
                .map(|handle| handle.path().to_string_lossy().into_owned())
        })
    }

    fn pick_gguf_file(&self) -> BoxFuture<'static, Option<String>> {
        Box::pin(async {
            rfd::AsyncFileDialog::new()
                .add_filter("GGUF", &["gguf"])
                .pick_file()
                .await
                .map(|handle| handle.path().to_string_lossy().into_owned())
        })
    }

    fn open_path(&self, path: &str) -> Result<(), String> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err("Path cannot be empty".to_string());
        }
        open::that_detached(trimmed)
            .or_else(|_| open::that(trimmed))
            .map_err(|e| format!("Failed to open '{trimmed}': {e}"))
    }

    fn show_in_folder(&self, path: &str) -> Result<(), String> {
        reveal_in_folder(path)
    }

    fn show_assistant_overlay(&self, show: bool) {
        let _ = self.cmd_tx.send(ShellCommand::ShowAssistantOverlay(show));
    }

    fn audio_prepare(&self) -> Result<(), String> {
        self.audio.prepare()
    }

    fn audio_connect(&self, backend_ws_base: &str, token: &str) -> Result<(), String> {
        self.audio.connect(backend_ws_base, token)
    }

    fn audio_play_wav(&self, wav_base64: &str) -> Result<(), String> {
        self.audio.play_wav(wav_base64)
    }

    fn audio_close(&self) {
        self.audio.close();
    }

    fn audio_mute(&self, muted: bool) {
        self.audio.mute(muted);
    }

    fn audio_stop_playback(&self) {
        self.audio.stop_playback();
    }

    fn quit_app(&self) {
        let _ = self.cmd_tx.send(ShellCommand::QuitApp);
    }

    fn minimize_window(&self) {
        let _ = self.cmd_tx.send(ShellCommand::MinimizeWindow);
    }

    fn toggle_maximize_window(&self) {
        let _ = self.cmd_tx.send(ShellCommand::ToggleMaximizeWindow);
    }
}

pub fn reveal_in_folder(raw_path: &str) -> Result<(), String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("Path cannot be empty".to_string());
    }
    let path = Path::new(trimmed);

    #[cfg(target_os = "windows")]
    {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let arg = format!("/select,{}", canonical.display());
        Command::new("explorer")
            .arg(arg)
            .spawn()
            .map_err(|e| format!("Failed to launch explorer: {e}"))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Failed to reveal in Finder: {e}"))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(uri) = file_uri_for_path(path) {
            let status = Command::new("dbus-send")
                .args([
                    "--session",
                    "--dest=org.freedesktop.FileManager1",
                    "--type=method_call",
                    "/org/freedesktop/FileManager1",
                    "org.freedesktop.FileManager1.ShowItems",
                    &format!("array:string:{uri}"),
                    "string:",
                ])
                .status();
            if status.is_ok_and(|s| s.success()) {
                return Ok(());
            }
        }
        let target = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        open::that_detached(target)
            .or_else(|_| open::that(target))
            .map_err(|e| format!("Failed to open parent folder '{}': {e}", target.display()))
    }
}

#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn file_uri_for_path(path: &Path) -> Option<String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    let canonical = std::fs::canonicalize(&abs).unwrap_or(abs);
    Url::from_file_path(&canonical).ok().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_bridge_dispatches_shell_commands_and_rejects_empty_paths() {
        let audio = Arc::new(AssistantAudioBridge::new());
        let (bridge, mut rx) = NativeHostBridge::new(audio);

        assert!(bridge.open_path("").is_err());
        assert!(bridge.show_in_folder("   ").is_err());

        bridge.show_assistant_overlay(true);
        bridge.minimize_window();
        bridge.toggle_maximize_window();
        bridge.quit_app();

        assert_eq!(
            rx.try_recv().ok(),
            Some(ShellCommand::ShowAssistantOverlay(true))
        );
        assert_eq!(rx.try_recv().ok(), Some(ShellCommand::MinimizeWindow));
        assert_eq!(rx.try_recv().ok(), Some(ShellCommand::ToggleMaximizeWindow));
        assert_eq!(rx.try_recv().ok(), Some(ShellCommand::QuitApp));
    }

    #[test]
    fn file_uri_encodes_spaces_cleanly() {
        let sample = std::env::temp_dir().join("orqis test file.txt");
        let uri = file_uri_for_path(&sample);
        assert!(
            uri.as_deref().is_some_and(|u| {
                u.starts_with("file:///")
                    && u.ends_with("/orqis%20test%20file.txt")
                    && !u.contains(' ')
            }),
            "unexpected file URI: {uri:?}"
        );
    }
}
