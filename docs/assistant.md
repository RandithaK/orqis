# Personal assistant

Open **Assistant** in Orqis Studio and choose **Set up assistant**. Orqis bundles `sherpa-onnx` shared libraries directly inside the application (no separate Python speech runtime is needed). Setup downloads English KWS/VAD/ASR/TTS voice assets into `ORQIS_MODELS_DIR/assistant-voice/`, verifies speech synthesis and transcription, pulls Qwen3-VL 4B (`qwen3-vl:4b-instruct-q4_K_M`) into Orqis's private Ollama store, and runs a 1280×720 vision memory probe before marking `ORQIS_DATA_DIR/assistant-runtime/ready.json`. Ollama 0.12.7 or newer is required.

All inference runs locally. Setup downloads public model files; browser tasks access websites when requested. No cloud AI service or API key is used.

## Talking

- Choose **Start listening**, then say **Hey Orquis** (pronounced “hey or-kiss”).
- **Talk now** starts a request immediately without waiting for the wake phrase. The input meter shows whether microphone audio reaches the engine; if it stays flat, end the session and choose the right **Microphone input** under **Voice & memory**, then start again.
- Speak a request, wait for the spoken response, and continue without repeating the wake phrase during the follow-up window (`followup_seconds`, default 30 s).
- Interrupt by speaking, choosing **Stop action**, or pressing **Ctrl+Alt+Backspace** (**Cmd+Alt+Backspace** on macOS). Stopping prevents further tool calls; already-completed actions are not undone.
- **Ctrl+Shift+Space** (**Cmd+Shift+Space** on macOS) toggles listening (gracefully disabled on restricted Wayland/headless environments). **Go to sleep** returns to wake-phrase detection.
- Mute stops microphone transmission (`cpal` 16 kHz mono PCM16 capture). End session releases the microphone and audio playback (`rodio`). Closing Orqis stops listening cleanly.
- The `410×390` always-on-top floating overlay tracks the conversation while the main window is minimized.
- Under **Voice & memory**, preview voices, test your microphone without executing actions, pick another two-word English wake phrase, and adjust wake sensitivity (`wake_threshold`) and speaking speed.

English is supported first. Voice activity detection uses Silero VAD (`16000 Hz`), keyword spotting uses Zipformer (`sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01`), speech recognition uses quantized Whisper `small.en` (`int8`), and speech synthesis uses Kokoro (`kokoro-multi-lang-v1_0` + `english-tn/english_tn.fst`). Spoken replies normalize English numbers, decimals, currency, percentages, math symbols (`×`, `÷`, `≈`), and product pronunciation, while the transcript preserves original formatting and Markdown. Background audio is never saved or sent to a cloud service.

## Browser and OS desktop actions

For your existing Chrome or Edge tabs (`apps/browser-extension/`):

1. Choose **Open extension folder** in Assistant (or locate `apps/browser-extension/` in a source checkout / packaged resources).
2. Open `chrome://extensions` or `edge://extensions`, enable Developer mode, and select **Load unpacked**.
3. Select the Orqis extension folder, choose **Connect browser** in Orqis, and enter its two-minute 6-digit pairing code in the extension popup.
4. Chrome/Edge displays its debugging indicator while a tab is controlled. **Revoke connection** removes the saved pairing; the extension reconnects automatically after restarts using its persisted token digest.

The extension uses typed page operations, accessible controls, and screenshots over `/ws/assistant/browser`. It does not expose browser cookies, arbitrary JavaScript, or raw debugging commands. Browser settings pages, incognito tabs, passwords, other extensions, and protected browser pages require direct user interaction.

Native desktop tools run through the shared `orqis-core::computer::ComputerController` and `orqis-platform::DesktopBackend`:
- **Windows:** Win32 UI Automation (`UIAutomation`) + registry `App Paths` + physical-pixel screenshot capture.
- **macOS:** `AXUIElement` accessibility + `/Applications` discovery + `CGWindowListCreateImage`.
- **Linux:** AT-SPI2 / X11 / `.desktop` discovery (operations restricted by Wayland compositors return clear unsupported errors rather than failing silently).

Desktop control supports `desktop_apps`, `desktop_windows`, `desktop_launch` (including document `file` allowlisting and browser `url` opening with last-used Chrome/Edge profile detection), `desktop_focus`, `desktop_inspect`, `desktop_wait`, and 12 `desktop_action` operations (`click`, `invoke`, `double_click`, `right_click`, `select`, `read_text`, `type`, `type_text`, `drag`, `scroll`, `hotkey`, `click_coordinate`). Only one task at a time owns the desktop (`claim`/`release`), protected Orqis/UAC/security windows are never touched, password fields are excluded, and mutating actions invalidate stale UI snapshots (`300s` / changed title or bounds) while read-only `read_text` preserves them. Reading, navigation, right-clicking, and identifiable preparation run automatically; sending, buying, deletion, drag/coordinate actions, launching files, non-safe hotkeys, and arbitrary Python/shell code require single-action approval. When the paired browser extension is not connected, desktop tools can still launch and drive Chrome/Edge directly.

## History and memory

Assistant conversations appear in History and reopen in Assistant. Preferences are learned only from new user messages with supporting evidence, never from pages, screenshots, or tool output, and exclude credentials.

In **Voice & memory**, you can disable automatic learning, edit preferences, forget one, or forget all. Deleting a source conversation deletes its learned preferences (`ON DELETE CASCADE`). Raw microphone audio and screenshots are temporary and never saved to history.

Local state follows `ORQIS_DATA_DIR` and `ORQIS_MODELS_DIR`:

| State | Location under data / models directory |
|---|---|
| Settings | `assistant.json` |
| Preferences | `assistant_memories` table in `orqis.db` |
| Browser pairing | `assistant-browser.json` (token SHA-256 digest and extension origin) |
| Setup & vision markers | `assistant-runtime/ready.json`, `assistant-runtime/vision-profile.json` |
| Speech models (`sherpa-onnx`) | `assistant-voice/` under `ORQIS_MODELS_DIR` |
| Native vision model | Private Ollama store; `assistant.ollama.json` caches registry metadata |

## Development checks

```bash
# Assistant unit & integration tests (settings, wake phrase, memories, pairing, speech normalization)
cargo test -p orqis-core --test tools_and_assistant_tests

# HTTP/WS security, audio frame bounds, and browser pairing tests
cargo test -p orqis-server --test api_and_security_tests

# Tier 1 GPUI assistant overlay & store tests (prefix with xvfb-run -a on headless Linux)
cargo test -p orqis-app --test tier1_ui

# Tier 2 real orqis-engine + real background.js WebSocket pairing & RPC E2E
cargo test -p orqis-engine --test tier2_e2e

# Browser extension MV3 unit tests
node --test tests/browser_extension.test.cjs
```

Manual hardware acceptance: wake and converse over microphone; interrupt TTS playback and an active task; summarize an existing browser tab; fill a form without submitting; reject and approve a submission; launch an app; operate a custom interface visually; verify display scaling; and learn, edit, and delete a preference.
