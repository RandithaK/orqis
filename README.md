<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/orqis-wordmark-dark.svg">
    <img src="assets/brand/orqis-wordmark.svg" alt="Orqis" width="256" height="64">
  </picture>
</h1>

A local AI workspace for chat, agent tasks, voice assistance, and image generation.
**Orqis Studio** (`orqis-studio`) is a native cross-platform desktop application built in **Rust** with **GPUI**, an embedded **Axum** engine (`orqis-server` / `orqis-engine`), **ONNX Runtime** (`ort`) image generation (`orqis-image-worker`), and **sherpa-onnx** local speech.

**Supported targets:** Windows (`x86_64`, `aarch64`), Linux (`x86_64`, `aarch64`), and macOS Apple Silicon (`aarch64`).
**Zero Demo Mode:** `orqis-studio` embeds and manages a live engine directly (or connects to a standalone `orqis-engine` process when `ORQIS_NO_BACKEND=1` is set). See [the releasing guide](docs/releasing.md) for unsigned CI preview and stable release artifacts. Hardware support and model performance vary by device.

## What you can do

- Chat with local models (Ollama or `llama.cpp`), attach text and code, stream Markdown responses, and return to saved SQLite conversations.
- Give a task to a team of agents that plans a DAG of steps, uses tools, and produces artifacts inside project workspaces.
- Organize work into projects with connected folders, instructions, and remembered context.
- Talk to a local voice assistant with wake-word activation (`sherpa-onnx` KWS/VAD/ASR/TTS + `cpal`/`rodio`), browser pairing (Chrome/Edge Manifest V3 extension), and native OS desktop controls.
- Generate images locally with the bundled `orqis-image-worker` using ONNX Runtime (`DirectML` on Windows, `CoreML` on macOS, `CUDA`/`CPU` on Linux).
- Manage models, VRAM/RAM budgets, adaptive routing, tool permissions, and restorable file snapshots.

Automations and integrations are placeholders in the current UI.
The [Loom identity and logo assets](docs/brand/README.md) are included in this repository.
See the [feature guide](docs/features.md) and [assistant guide](docs/assistant.md) for details.

## Run from source

### Prerequisites

- **Rust toolchain** (stable `rustc` & `cargo`, plus `clippy` and `rustfmt`)
- **Ollama** ([ollama.com/download](https://ollama.com/download)) for default LLM/vision inference (or a `llama-server` binary if using `llama_cpp` in `configs/models.yaml`)
- **Node.js 22+** (only needed to run `tests/browser_extension.test.cjs` or load `apps/browser-extension/`)
- **Platform build dependencies:**
  - **Linux:** `clang`, `cmake`, `pkg-config`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libwayland-dev`, `libxcb1-dev`, `libvulkan-dev`, `mesa-vulkan-drivers`, `xvfb` (for headless CI), `libfontconfig1-dev`, `libasound2-dev`, `libssl-dev`
  - **Windows:** Visual Studio C++ Build Tools + Windows SDK, `clang`/`llvm`, `cmake`
  - **macOS:** Xcode Command Line Tools

Keep this checkout on disk when running from source: the engine reads default schemas from `configs/`. Model weights are downloaded separately through the app into `models/` (or `ORQIS_MODELS_DIR`).

### Build and run

From the repository root:

```bash
# Build all workspace binaries (orqis-studio, orqis-engine, orqis-image-worker)
cargo build --workspace

# Launch Orqis Studio (starts an embedded orqis-server on 127.0.0.1:8765 automatically)
cargo run -p orqis-app --bin orqis-studio
```

Open **Models** to download or import a model before starting a conversation, and check **Settings** for VRAM/RAM budgets and runtime options.

For standalone backend development, run `orqis-engine` separately and point Studio at it with `ORQIS_NO_BACKEND=1`:

```bash
# Terminal 1: standalone HTTP/WS engine
cargo run -p orqis-engine -- --host 127.0.0.1 --port 8765

# Terminal 2: Orqis Studio connecting to the running engine
ORQIS_NO_BACKEND=1 cargo run -p orqis-app --bin orqis-studio
```

Key environment variables:

| Variable | Purpose |
|---|---|
| `ORQIS_NO_BACKEND=1` | Skip embedded `orqis-server` startup in `orqis-studio` and connect to an external engine |
| `ORQIS_BACKEND_PORT` | Backend HTTP/WS port (default `8765`) |
| `ORQIS_BACKEND_URL` | Override full backend URL (default `http://127.0.0.1:<ORQIS_BACKEND_PORT>`) |
| `ORQIS_DATA_DIR` | SQLite database, settings JSON, logs, snapshots, and gallery index (default `.orqis/` in dev) |
| `ORQIS_MODELS_DIR` | GGUF, ONNX image, and `assistant-voice` model weights (default `models/` in dev) |
| `ORQIS_CONFIG_DIR` | Default YAML configuration directory (default `configs/`) |

## Tests

Orqis uses a 3-tier verification pipeline plus browser extension unit tests:

```bash
# Format & lint
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings

# Unit, integration, Tier 1 headless GPUI E2E, and Tier 2 real engine + SQLite + browser E2E
# (On headless Linux, prefix with `xvfb-run -a`)
cargo test --workspace

# Chrome/Edge Manifest V3 browser extension tests
node --test tests/browser_extension.test.cjs
```

- **Tier 1 (`crates/orqis-app/tests/tier1_ui.rs`):** `gpui::TestAppContext` wired to an in-process `orqis-server` (`test-fakes`), exercising all 14 `PageId` views, chat streaming/cancel, runs/checkpoints, models, tools/approvals, projects, images, assistant overlay, and settings.
- **Tier 2 (`crates/orqis-engine/tests/tier2_e2e.rs`):** Spawns a real `orqis-engine` subprocess with SQLite persistence/crash-recovery, `.orqis/` fixture roundtrips, parent PID watchdog exit, and a real Node WebSocket harness driving `apps/browser-extension/background.js`.
- **Tier 3 (`scripts/verify-package.{sh,ps1}`):** Unpacks the built installer/archive, checks `.sha256` & bundled runtimes (`orqis-image-worker`, `onnxruntime`, `sherpa-onnx`), boots `orqis-studio` headlessly (`xvfb-run` + Mesa `lavapipe` on Linux, WARP on Windows, Metal on macOS), verifies `/api/health`, and confirms clean process exit.

All workspace unit, Tier 1, and Tier 2 tests use deterministic fakes (`test-fakes`) and run offline without downloaded weights or a GPU.

## Packaging & Releases

Installers and portable archives are configured in `Packager.toml` (`cargo-packager` for `.exe` NSIS, `.msi` WiX, `.deb`, `.AppImage`, `.dmg`; `cargo-generate-rpm` for `.rpm`; plus `.zip` / `.tar.gz`, per-file `.sha256`, and `SHA256SUMS.txt`). See [the packaging guide](docs/packaging.md) and [the releasing guide](docs/releasing.md).

GitHub Actions (`.github/workflows/release.yml`) builds **unsigned** multi-OS artifacts across 5 targets (`x86_64` & `aarch64` Windows/Linux, `aarch64` macOS), publishing rolling `preview-<sha>` prereleases on `main` and stable releases on `v*` tags.

## Repository layout

| Path | Purpose |
|---|---|
| `crates/orqis-app/` | `orqis-studio` GPUI desktop app, 13 live-only stores, 14 views, overlay, audio & hotkeys |
| `crates/orqis-ui-kit/` | GPUI design system: theme tokens, fonts, Loom SVG, 107 Lucide SVGs, GFM Markdown, canvas charts |
| `crates/orqis-core/` | Core engine: orchestration, adaptive routing, inference providers, tools, assistant, image service |
| `crates/orqis-server/` | Axum HTTP (84 routes) & WebSocket (3 routes) server, security middleware & parent watchdog |
| `crates/orqis-engine/` | Standalone `orqis-engine` CLI binary and Tier 2 E2E suite |
| `crates/orqis-image-worker/` | Native `orqis-image-worker` binary (`ort` + `tokenizers` + Euler/Euler-a SD/SDXL) |
| `crates/orqis-platform/` | Frozen cross-OS traits (`ChildGuard`, `GpuBackend`, `DesktopBackend`) for Windows, macOS & Linux |
| `crates/orqis-protocol/` | Shared DTOs, 50+1 EventBus schemas, YAML config structs & validation errors |
| `apps/browser-extension/` | Chrome/Edge Manifest V3 extension for paired assistant browser control |
| `configs/` | Default model, catalog, hardware, agent, orchestration, tool, and image YAML configs |
| `assets/` | Brand SVG/PNG source art and cross-platform app icons |
| `scripts/` | Cross-platform Tier 3 package verification (`verify-package.sh`, `verify-package.ps1`) |
| `tests/fixtures/` | Golden `.orqis/` SQLite/JSON/JSONL, GGUF, and YAML test fixtures |
| `tests/browser_extension.test.cjs` | Node test suite for `apps/browser-extension/background.js` |
| `docs/` | Architecture, feature, assistant, packaging, releasing, and brand guides |
| `legacy/` | Archived original Python/FastAPI + Electron/React implementation (see [legacy/README.md](legacy/README.md)) |
| `models/`, `runtime/`, `.orqis/` | Ignored local weights, external runtimes, and user state |

Benchmark experiments and Research Lab live in a separate research workspace, excluded from the product, API, and installers. See [the separation notes](docs/research-separation.md).

## Contribute

Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup, conventions, and pull requests.
The [architecture guide](docs/architecture.md) maps the workspace crates and runtime boundaries; the [packaging guide](docs/packaging.md) covers multi-OS installers.

## Privacy and tool access

The engine listens on loopback (`127.0.0.1`). Keep it local; it is not a public server with user authentication. Conversations and settings stay in local storage. Model downloads, runtime asset fetches, and network-capable tools still make external requests.

Connect only folders the agents should access and review tool permissions before use. Python tool runs execute in an optional local `.orqis/sandbox-venv` with time and output limits, but **are not a security sandbox**: scripts run with your OS user account's permissions. See [SECURITY.md](SECURITY.md) for reporting security issues.

## License

Orqis source is licensed under [Apache-2.0](LICENSE). See [NOTICE](NOTICE).
Dependencies, model weights, and inference runtimes have separate licenses; review them before redistributing installers or models.
