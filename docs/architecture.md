# Orqis architecture

Orqis is built as a Cargo workspace producing a native desktop application (**Orqis Studio**, `orqis-studio`), a standalone HTTP/WS backend binary (`orqis-engine`), and a bundled ONNX Runtime image worker (`orqis-image-worker`).

By default, **Orqis Studio** (`crates/orqis-app`) embeds `orqis-server` on an internal Tokio runtime bound to `127.0.0.1:8765`, managing engine startup, child-process guards, and shutdown inside one desktop process. For backend development or headless operation, you can run `orqis-engine` separately (`--parent-pid` / `ORQIS_PARENT_PID` watchdog supported) and start Studio with `ORQIS_NO_BACKEND=1`.

```
Orqis Studio (crates/orqis-app, GPUI)
┌─────────────────────────────────────────────────────────────────────────┐
│ shell/ (TitleBar, Sidebar, ApprovalDialog, AssistantOverlay 410×390)   │
│ views/ (11 active PageId routes via ViewRegistry)                       │
│ stores/ (13 GPUI Entity stores, live-only — no Demo Mode)               │
│   ├─ connection.rs  ◀── WS /ws (hello + 50 live EventBus events)        │
│   ├─ client.rs      ──▶ HTTP /api/* (X-Orqis-Client security header)    │
│   └─ audio.rs / hotkeys.rs (cpal + rodio 16kHz PCM16, global-hotkey)    │
└───────────────────────────────┬─────────────────────────────────────────┘
                                │ Embedded Tokio runtime (or ORQIS_NO_BACKEND=1)
                                ▼
Orqis Server (crates/orqis-server, Axum)  ──▶  Orqis Core (crates/orqis-core)
┌───────────────────────────────────────┐      ├─ Engine, SettingsStore, ConfigStore
│ 85 HTTP /api/* routes                 │      ├─ ChatService & ContextManager
│ 3 WebSockets:                         │      ├─ Orchestrator, Workflow DAG, Routers
│   /ws, /ws/assistant/audio,           │      ├─ ModelManager, Registry, GGUF, Downloads
│   /ws/assistant/browser               │      ├─ Inference (Ollama / llama-server)
│ Security: RequireClientHeader, CORS   │      ├─ ToolRunner, Snapshots, Sandbox venv
│ Parent PID watchdog (orqis-engine)    │      ├─ HistoryStore (SQLite WAL, 5 tables)
└───────────────────────────────────────┘      ├─ Assistant (sherpa-onnx + DesktopBackend)
                                               └─ ImageService ──▶ orqis-image-worker
                                                                   (ort + tokenizers)
```

## Workspace crates (`crates/`)

| Crate | Binary / Role |
|---|---|
| `orqis-protocol` | Pure DTOs, 50+1 EventBus event types, 7 YAML configuration schemas (`configs/*.yaml`), and validation errors. |
| `orqis-platform` | Frozen OS traits (`ChildGuard`, `GpuBackend`, `DesktopBackend`) with implementations for Windows (Win32 Job Objects, NVML, UI Automation), macOS (process groups, Metal, `AXUIElement`), and Linux (`PR_SET_PDEATHSIG`, NVML, AT-SPI2 / X11 / Wayland). |
| `orqis-core` | Core engine: `ConfigStore`, `EventBus`, `SettingsStore`, `HistoryStore` (SQLite), `ModelRegistry` & `DownloadManager`, `ResourceMonitor` & `ModelManager`, `InferenceProvider` (`Ollama` / `llama.cpp`), `ChatService`, `Orchestrator` & `CostRouter`/`GreedyRouter` registry, `ComputerController` (shared desktop control & approval policy), `ToolRunner` (`filesystem`, `tables`, `shell`, `python_executor`, `web`), `AssistantService` (`sherpa-onnx`), and `ImageService`. |
| `orqis-image-worker` | Standalone `orqis-image-worker` binary communicating over stdin/stdout JSON lines: `ort` (dynamic ONNX Runtime loading for DirectML, CoreML, CUDA/CPU), `tokenizers` CLIP BPE, and deterministic Euler / Euler-a SD & SDXL pipelines. |
| `orqis-server` | Axum router exposing all 85 HTTP endpoints and 3 WebSockets, `RequireClientHeader` & CORS middleware, constant-time WebSocket origin/token/pairing guards, and parent PID watchdog. |
| `orqis-engine` | Standalone `orqis-engine` CLI binary (`--host`, `--port`, `--parent-pid`) and Tier 2 real-engine E2E suite. |
| `orqis-ui-kit` | GPUI design system: light/dark theme tokens, embedded Inter & JetBrains Mono fonts, Loom SVG mark, 107 bundled Lucide SVGs, `pulldown-cmark` GFM Markdown with streaming caret, `canvas` charts (`LineChart`, `BarChart`, `ScatterChart`, `StackedBar`, `AssistantFace`), and UI primitives. |
| `orqis-app` | `orqis-studio` GPUI desktop application: 13 live-only entity stores, 11 `PageId` views (with collapsible `Studio` nav), floating `410×390` `AssistantOverlay`, global hotkeys, `cpal`/`rodio` audio bridge, native pickers (`rfd`), embedded `orqis-server`, and Tier 1 headless GPUI E2E suite. |

## Live-only UI architecture (`orqis-app`)

**Demo Mode has been removed** from the Rust/GPUI architecture (`orqis-studio`, `orqis-server`, and `orqis-core` have no mock dataset, no `ConnectionStatus::Demo`, and no fallback demo views). `ConnectionStore` connects to `/ws` with exponential backoff (`1s` → `10s`) and an `8s` handshake watchdog, transitioning between `Connecting`, `Live`, and `Disconnected` while dispatching `hello` snapshots and live events to 11 domain stores (`AppStore`, `ChatStore`, `RunStore`, `live_runs`, `ModelsStore`, `ProjectsStore`, `ResourcesStore`, `SettingsStore`, `ToolsStore`, `ImagesStore`, `AssistantStore`, `AgentsStore`).

All 11 active `PageId` routes (`workspace` ("Chat"), `assistant`, `images`, `projects`, `history`, plus collapsible Studio routes `models`, `agents`, `tools`, `orchestration`, `resources`, and `settings`) are rendered through `ViewRegistry`.

## Projects

A project is a row in the SQLite `projects` table (`name`, optional `folder`, `description`, `instructions`, and `memory` JSON list). Conversations carry a `project` column.

- **Creating a project with a folder** automatically registers that folder on the Tools page (read-only or read/write) if it is not already connected.
- **While a chat or task in a project runs**, `ToolRunner` scopes relative paths and Python execution to the project folder.
- **Every system prompt** in the project includes the project's instructions and remembered facts: chat, planner, and each agent step.
- **Deleting a project** retains its conversations in History and leaves its connected folder in Tools.
- **The Artifacts / Generated tab** lists files produced by agent steps (`files_abs`).

## Image generation and GPU handover

Image jobs share the GPU with language models. Only one GPU job runs at a time (chat reply, agent run, assistant turn, or image generation):

- **Starting a job:** `ImageService` unloads resident language models first.
- **When chat or an agent invokes `generate_image`**, the worker releases the image model afterward and reloads the unloaded language models so the turn continues.
- **Jobs from the Images page or Image mode** keep the image model warm for `idle_release_s` (`90s` default in `configs/images.yaml`).
- **Before loading any language model**, `ModelManager` releases the resident image model and accounts for image VRAM while loaded.
- **Native worker process:** `orqis-image-worker` runs as a child process under `ChildGuard` (Job Object on Windows, `PR_SET_PDEATHSIG`/process-group cleanup on Unix). Cancelling a job kills the worker cleanly; the next job spawns a fresh worker.

## State on disk

| What | Development checkout | Installed app (`dirs::data_local_dir()/Orqis`) | Variable |
|---|---|---|---|
| SQLite DB (`orqis.db`), settings, snapshots, sandbox venv, Ollama store, logs | `.orqis/` | `<local_data>/Orqis/data` | `ORQIS_DATA_DIR` |
| GGUF model files, `assistant.ollama.json` | `models/` | `<local_data>/Orqis/models` | `ORQIS_MODELS_DIR` |
| Image models (ONNX) | `models/images/<id>/` | `<local_data>/Orqis/models/images/<id>/` | `ORQIS_MODELS_DIR` |
| Voice models (KWS/VAD/ASR/TTS) | `models/assistant-voice/` | `<local_data>/Orqis/models/assistant-voice/` | `ORQIS_MODELS_DIR` |
| Image gallery index (`gallery.jsonl`), `assistant-runtime/` markers | under `data` | under `data` | `ORQIS_DATA_DIR` |
| Default YAML schemas (`7` files) | `configs/` | Packaged `configs/` (or exe-adjacent `configs/`) | `ORQIS_CONFIG_DIR` |

SQLite (`.orqis/orqis.db`) runs in `WAL` mode with `foreign_keys=ON` across 5 tables (`conversations`, `messages`, `runs`, `projects`, `assistant_memories`), including automatic pre-M4 schema migration (`tool_calls` column) and startup crash recovery for interrupted `streaming` messages or `planning`/`running`/`awaiting` runs.

## HTTP & WebSocket API

All 85 HTTP endpoints are under `/api` alongside 3 WebSockets (`/ws`, `/ws/assistant/audio`, `/ws/assistant/browser`). State-changing HTTP methods (`POST`, `PUT`, `PATCH`, `DELETE`) require a non-empty `X-Orqis-Client` header (`403` otherwise) and enforce strict loopback CORS and WebSocket `Origin` checks.

| Area | Routes |
|---|---|
| System (`3`) | `GET /api/health`, `/api/system`, `/api/resources` |
| Settings (`2`) | `GET/PUT /api/settings` |
| Models (`12`) | `GET /api/runtime`, `/api/models`, `/api/catalog`, `/api/storage`; `POST /api/models/{id}/{load,unload,profile,download}`, `/api/catalog/{id}/download`, `/api/models/import`; `PUT /api/models/{id}/config`; `DELETE /api/downloads/{key}` |
| Chat & History (`8`) | `POST /api/chat`, `/api/chat/cancel`; `GET /api/chat/route`; `GET/DELETE /api/conversations`; `GET/PATCH/DELETE /api/conversations/{id}` |
| Projects (`7`) | `GET/POST /api/projects`; `GET/PUT/DELETE /api/projects/{id}`; `GET /api/projects/{id}/{files,artifacts}` |
| Runs, Agents & Routing (`14`) | `POST /api/runs`, `/api/runs/{id}/{stop,retry}`, `/api/runs/{id}/steps/{step}/checkpoint`; `GET /api/runs/active`, `/api/runs/{id}`; `GET/POST /api/agents`; `PUT/DELETE /api/agents/{id}`; `GET/PUT /api/orchestration`; `GET/DELETE /api/routing/stats` |
| Tools & Approvals (`12`) | `GET /api/tools`, `/api/tools/activity`, `/api/tools/file`, `/api/approvals`; `PUT /api/tools/groups/{id}`, `/api/tools/settings`; `POST/DELETE /api/tools/roots`; `POST /api/tools/{run,sandbox/setup,snapshots/restore}`, `/api/approvals/{id}` |
| Images (`10`) | `GET /api/images`, `/api/images/gallery`; `DELETE /api/images/gallery/{id}`; `POST /api/images/{setup,generate,chat,cancel}`; `POST/DELETE /api/images/models/{id}/download`; `DELETE /api/images/models/{id}` |
| Assistant (`17`) | `GET /api/assistant/status`; `GET/PUT /api/assistant/settings`; `POST /api/assistant/{setup,setup/cancel,start,stop,interrupt,listen,turn,voice/preview,browser/pair}`; `DELETE /api/assistant/browser`; `GET/DELETE /api/assistant/memories`; `PUT/DELETE /api/assistant/memories/{key}` |

`POST /api/chat` and `POST /api/runs` accept an optional `project_id` when starting a new conversation; existing conversations keep their project.

## Events (`/ws`)

The initial message is `hello` (`{version, system, history}`). Live EventBus events follow `{type, ts, data}` across 50 distinct event types (`38` core + `12` assistant):

| Prefix | Events |
|---|---|
| `resources.` | `sample` (every `sample_interval_s`) |
| `model.` / `models.` | `state`, `download`, `profile`, `profiling`, `import`, `evicted`; `models.changed` |
| `chat.` | `started`, `status`, `delta`, `tool`, `done` |
| `run.` / `step.` / `route.` | `run.created`, `run.planned`, `run.status`, `run.log`, `run.done`; `step.status`, `step.delta`, `step.tool`; `route.decided` |
| `tool.` / `tools.` / `approval.` | `tool.activity`; `tools.changed`, `tools.sandbox`; `approval.requested`, `approval.resolved` |
| `image.` / `images.` | `image.started`, `image.progress`, `image.created`, `image.done`; `images.setup`, `images.download`, `images.optimize`, `images.changed` |
| `assistant.` | `state`, `microphone`, `setup`, `browser`, `memories`, `transcript`, `error`, `started`, `delta`, `tool`, `done`, `settings` |
| other | `agents.changed`, `projects.changed`, `settings.changed` |
