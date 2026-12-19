use futures_util::future::BoxFuture;

/// Platform/shell hooks injected by `orqis-studio` (`p3-app-shell`) at runtime.
///
/// Headless and Tier 1 GPUI tests use [`NoopHostBridge`].
pub trait HostBridge: Send + Sync {
    /// Open a native folder picker dialog.
    fn pick_folder(&self) -> BoxFuture<'static, Option<String>>;

    /// Open a native file picker filtered to `.gguf` files.
    fn pick_gguf_file(&self) -> BoxFuture<'static, Option<String>>;

    /// Open a file or directory using the OS default application.
    fn open_path(&self, path: &str) -> Result<(), String>;

    /// Reveal a file or directory in the OS file manager.
    fn show_in_folder(&self, path: &str) -> Result<(), String>;

    /// Show or hide the floating assistant overlay window.
    fn show_assistant_overlay(&self, show: bool);

    /// Prepare microphone / audio capture & playback devices.
    fn audio_prepare(&self) -> Result<(), String>;

    /// Connect bidirectional audio streaming to `/ws/assistant/audio`.
    fn audio_connect(&self, backend_ws_base: &str, token: &str) -> Result<(), String>;

    /// Play a base64-encoded WAV audio clip (e.g. voice preview).
    fn audio_play_wav(&self, _wav_base64: &str) -> Result<(), String> {
        Ok(())
    }

    /// Close the assistant audio stream and stop capture/playback.
    fn audio_close(&self);

    /// Mute or unmute microphone capture.
    fn audio_mute(&self, muted: bool);

    /// Immediately stop TTS audio playback.
    fn audio_stop_playback(&self);

    /// Optional hook to quit the desktop application.
    fn quit_app(&self) {}

    /// Optional hook to minimize the main window.
    fn minimize_window(&self) {}

    /// Optional hook to maximize/restore the main window.
    fn toggle_maximize_window(&self) {}
}

/// Default no-op [`HostBridge`] for unit tests and headless environments.
#[derive(Debug, Default)]
pub struct NoopHostBridge;

impl HostBridge for NoopHostBridge {
    fn pick_folder(&self) -> BoxFuture<'static, Option<String>> {
        Box::pin(async { None })
    }

    fn pick_gguf_file(&self) -> BoxFuture<'static, Option<String>> {
        Box::pin(async { None })
    }

    fn open_path(&self, _path: &str) -> Result<(), String> {
        Ok(())
    }

    fn show_in_folder(&self, _path: &str) -> Result<(), String> {
        Ok(())
    }

    fn show_assistant_overlay(&self, _show: bool) {}

    fn audio_prepare(&self) -> Result<(), String> {
        Ok(())
    }

    fn audio_connect(&self, _backend_ws_base: &str, _token: &str) -> Result<(), String> {
        Ok(())
    }

    fn audio_close(&self) {}

    fn audio_mute(&self, _muted: bool) {}

    fn audio_stop_playback(&self) {}
}
