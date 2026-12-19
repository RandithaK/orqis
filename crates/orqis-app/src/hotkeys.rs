use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyCommand {
    ToggleVoice,
    InterruptAssistant,
}

/// Manages OS-level global hotkeys (`Cmd/Ctrl+Shift+Space` and `Cmd/Ctrl+Alt+Backspace`).
///
/// Fails gracefully on headless / Wayland / restricted display servers so the desktop app
/// continues running normally without global shortcuts.
pub struct HotkeyManager {
    manager: GlobalHotKeyManager,
    toggle_voice: HotKey,
    interrupt_assistant: HotKey,
}

impl HotkeyManager {
    pub fn register_default() -> Result<Self, String> {
        let manager = GlobalHotKeyManager::new()
            .map_err(|e| format!("Global hotkeys unavailable on this display server: {e}"))?;

        let primary_mod = if cfg!(target_os = "macos") {
            Modifiers::META
        } else {
            Modifiers::CONTROL
        };

        let toggle_voice = HotKey::new(Some(primary_mod | Modifiers::SHIFT), Code::Space);
        let interrupt_assistant = HotKey::new(Some(primary_mod | Modifiers::ALT), Code::Backspace);

        if let Err(e) = manager.register(toggle_voice) {
            return Err(format!("Failed to register toggle-voice hotkey: {e}"));
        }
        if let Err(e) = manager.register(interrupt_assistant) {
            let _ = manager.unregister(toggle_voice);
            return Err(format!("Failed to register interrupt hotkey: {e}"));
        }

        Ok(Self {
            manager,
            toggle_voice,
            interrupt_assistant,
        })
    }

    pub fn map_event(&self, event: GlobalHotKeyEvent) -> Option<HotkeyCommand> {
        if event.state != HotKeyState::Pressed {
            return None;
        }
        if event.id == self.toggle_voice.id() {
            Some(HotkeyCommand::ToggleVoice)
        } else if event.id == self.interrupt_assistant.id() {
            Some(HotkeyCommand::InterruptAssistant)
        } else {
            None
        }
    }

    pub fn poll_events(&self) -> Vec<HotkeyCommand> {
        let mut out = Vec::new();
        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if let Some(cmd) = self.map_event(ev) {
                out.push(cmd);
            }
        }
        out
    }

    pub fn toggle_voice_id(&self) -> u32 {
        self.toggle_voice.id()
    }

    pub fn interrupt_assistant_id(&self) -> u32 {
        self.interrupt_assistant.id()
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        let _ = self.manager.unregister(self.toggle_voice);
        let _ = self.manager.unregister(self.interrupt_assistant);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_default_fails_gracefully_without_panicking() {
        match HotkeyManager::register_default() {
            Ok(mgr) => {
                assert_ne!(mgr.toggle_voice_id(), mgr.interrupt_assistant_id());
                let _ = mgr.poll_events();
            }
            Err(msg) => {
                assert!(!msg.is_empty());
            }
        }
    }
}
