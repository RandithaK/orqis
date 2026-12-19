# Contributing to Orqis

Orqis is a cross-platform local AI desktop workspace built with Rust, GPUI, Axum, ONNX Runtime (`ort`), and `sherpa-onnx`. Useful contributions include reproducible bug reports, cross-OS fixes, UI/accessibility improvements, and focused tests.

## Set up

Follow [Run from source](README.md#run-from-source) on Windows, Linux, or macOS (Apple Silicon):

1. Install a stable **Rust** toolchain (`rustup`, `cargo`, `clippy`, `rustfmt`).
2. Install **Node.js 22+** if you touch `apps/browser-extension/` or `tests/browser_extension.test.cjs`.
3. On **Linux**, install the GPUI system libraries (`clang`, `cmake`, `pkg-config`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libwayland-dev`, `libxcb1-dev`, `libvulkan-dev`, `mesa-vulkan-drivers`, `xvfb`, `libfontconfig1-dev`, `libasound2-dev`, `libssl-dev`).

All automated workspace tests use deterministic `test-fakes` and run without downloaded models or a GPU. Download real weights only for manual hardware verification.

## Find the right place

- **Desktop UI & stores (`orqis-studio`):** `crates/orqis-app/src/` (`views/`, `stores/`, `shell/`, `audio.rs`, `hotkeys.rs`).
- **UI design system:** `crates/orqis-ui-kit/src/` (theme tokens, fonts, SVG icons, Markdown, canvas charts, primitives).
- **HTTP/WS routes & security:** `crates/orqis-server/src/` (keep domain logic in `crates/orqis-core/`).
- **Core engine:** `crates/orqis-core/src/` (chat, orchestration, adaptive routing, models, tools, assistant, image service).
- **OS integrations:** `crates/orqis-platform/src/` (`ChildGuard`, `GpuBackend`, `DesktopBackend` for Windows, macOS, Linux).
- **Image worker:** `crates/orqis-image-worker/src/` (`ort` + `tokenizers` + Euler/Euler-a SD/SDXL).
- **Protocol & configs:** `crates/orqis-protocol/src/` and `configs/` (local overrides belong in `.orqis/` and must stay untracked).
- **Browser extension:** `apps/browser-extension/` (Manifest V3 JavaScript).
- **Legacy reference:** `legacy/` preserves the original Python/FastAPI and Electron/React code for reference only; do not add new features there.

## Make a change

1. Open an issue before a large feature or architectural change so scope can be discussed.
2. Create a focused branch and make one reviewable change.
3. Follow Rust style (`rustfmt`), keep `clippy --all-targets -- -D warnings` clean, and avoid adding Demo Mode or fake fallback paths to production UI/server code.
4. Add or update unit, Tier 1, or Tier 2 tests for changed behavior and update relevant documentation under `docs/`.
5. Run the checks below and report their results in your pull request:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p orqis-engine -p orqis-server -p orqis-core --all-targets --features test-fakes -- -D warnings
cargo test --workspace
node --test tests/browser_extension.test.cjs
```

On headless Linux (without an active display server), run GPUI Tier 1 tests under `xvfb-run`:

```bash
xvfb-run -a cargo test --workspace
```

CI runs formatting, clippy, unit tests, Tier 1 headless GPUI E2E, Tier 2 real-engine/SQLite/extension E2E, and Node extension tests across Linux, Windows, and macOS (plus Tier 3 packaged smoke tests on `dev` / release workflows). Automated tests do not verify a real LLM, microphone, live browser tab, or GPU driver. For hardware changes, record the OS, GPU/CPU, runtime, model, and manual verification result. Use [the assistant guide](docs/assistant.md) for assistant changes and [the packaging guide](docs/packaging.md) for installer/packaging changes.

## Pull requests and reports

Explain the problem, resulting behavior, validation, and material limitations. Include screenshots for UI changes. Do not commit model weights, runtime downloads, installer artifacts, conversation databases, private documents, access tokens, or machine-specific paths.

Discuss code and behavior respectfully. Give actionable feedback and credit others' work. Report security issues through [SECURITY.md](SECURITY.md) without public exploit details.

Contributions are made under this repository's [Apache-2.0 license](LICENSE). Only submit work you have the right to contribute, and preserve third-party license notices.
