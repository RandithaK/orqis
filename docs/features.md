# Product features

## Chat and projects

The Workspace supports chat with local models, text/code attachments, streamed GFM Markdown replies, and cancellation. Auto routing selects a model by role (`small`, `coding`, `reasoning`, `assistant`), or you can pick a specific model directly. Supported reasoning models can display reasoning traces separately from the final answer.

Conversations persist in local SQLite (`.orqis/orqis.db`). A project attaches a folder, custom instructions, and remembered facts to related conversations and tasks. Deleting a project preserves its conversations in History and keeps its folder connected under Tools.

## Agent tasks

Autonomous mode asks a planner for a multi-step plan, validates the dependency DAG, and executes each step through specialized agents (`Planner`, `Executor`, `Reviewer`, or custom agents). Each step receives relevant upstream outputs and the project's instructions.

Greedy routing (`CostRouter` / `GreedyRouter`) uses measured generation/prefill speeds and model-switching costs (`routing_stats.json`) to pick the quickest capable model for each step; static routing keeps every step on its agent's own model, and additional routers or residency policies can be registered via `orqis-core::routing`. The Orchestration page configures routing strategy, residency policy (`lru`, `static`), preloading, and file-edit checkpoints. Stopped or failed runs can be retried or reopened from History.

## Tools and folders

Built-in tools include file reading/editing, CSV/table inspection, web fetch/search, Python script execution, and allowlisted shell commands. Connect folders on the Tools page as read-only or read/write. File tools resolve paths against connected roots; edits and deletes create restorable snapshots under `.orqis/snapshots/`.

Permission groups can `allow`, `ask`, or `deny` tool calls. The approval dialog previews requested edits or commands before execution, and unanswered approvals time out safely. Review defaults in `configs/tools.yaml`.

The optional Python tool environment installs into `.orqis/sandbox-venv` on demand (using `uv` if available on `PATH`, otherwise `python3 -m venv` / `py -3 -m venv`). It enforces timeouts and output limits, but **is not a security sandbox**: Python and shell commands run with your OS user account's permissions. Use **Ask** permission when you want to review generated code first.

## Voice and desktop assistant

The Assistant page provides local English voice conversations (`sherpa-onnx` KWS/VAD/ASR/TTS + `cpal`/`rodio` 16 kHz audio), wake-phrase activation, spoken interruptions, action approvals, and a `410×390` always-on-top floating overlay. It can control native OS windows across Windows, macOS, and Linux via `orqis-platform` (`DesktopBackend`), as well as tabs in a paired Chrome/Edge Manifest V3 extension (`apps/browser-extension/`). See [the assistant guide](assistant.md) for setup, pairing, and checks.

## Images

Use **Image** mode in the Workspace, the **Images** page, or ask a tool-enabled chat/agent to call `generate_image`. Orqis bundles `orqis-image-worker` (Rust + ONNX Runtime `ort` + CLIP BPE `tokenizers`) with hardware execution providers (**DirectML** on Windows, **CoreML** on macOS, **CUDA/CPU** on Linux) — no Python image venv or PyTorch setup is needed.

Default models in `configs/images.yaml` point to pre-converted portable FP16 ONNX repositories (`sd-turbo`, `realistic-vision-hyper`, `dreamshaper-hyper`, `dreamshaper-xl`) downloaded on demand under `models/images/`. Image jobs coordinate GPU VRAM with language models, unloading LLMs before generation and restoring them afterward when needed by a chat or agent turn. Generated PNGs embed generation parameters in `tEXt` metadata and never overwrite existing files. Model weights carry their own licenses outside this repository's Apache-2.0 source license.

## Models, memory and settings

Download Hugging Face GGUF models from the catalog or import local `.gguf` files on the Models page. Defaults in `configs/models.yaml` assign `assistant`, `small`, `coding`, and `reasoning` roles. Ollama is the default runtime; `llama.cpp` (`llama-server`) is also supported when configured.

Orqis runs an isolated Ollama server on port `11500` backed by `.orqis/ollama/`, separate from a system Ollama instance on port `11434`. It profiles models, enforces VRAM/RAM budgets, and terminates child runtimes cleanly when `orqis-studio` or `orqis-engine` exits. Settings persist in `.orqis/settings.json` on top of `configs/*.yaml`.
