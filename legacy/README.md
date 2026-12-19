# Legacy Python / Electron Architecture

This directory preserves the original Python (FastAPI) + Electron (React/TypeScript) implementation of Orqis for historical reference.

**The active codebase lives at the repository root in [`crates/`](../crates/):**

- `crates/orqis-app/` — Native Rust + GPUI desktop application (`orqis-studio`)
- `crates/orqis-ui-kit/` — GPUI theme, typography, SVG icons, Markdown, and canvas charts
- `crates/orqis-core/` — Core engine, orchestration, routing, tools, assistant, and image service
- `crates/orqis-server/` — Axum HTTP/WebSocket server and security guards
- `crates/orqis-engine/` — Standalone CLI engine binary (`orqis-engine`)
- `crates/orqis-image-worker/` — Native ONNX Runtime (`ort`) Stable Diffusion / SDXL worker (`orqis-image-worker`)
- `crates/orqis-platform/` — Windows, macOS, and Linux OS backends
- `crates/orqis-protocol/` — Shared DTOs, events, and YAML configuration schemas

## Archived contents

| Path | Original role |
|---|---|
| `legacy/packages/orqis_core/` | Original Python core engine |
| `legacy/apps/api/` | Original FastAPI HTTP/WebSocket server |
| `legacy/apps/desktop/` | Original Electron + React/TypeScript UI |
| `legacy/pyproject.toml` | Original Python package & pytest/ruff configuration |
| `legacy/scripts/` | Original Python/Electron build, icon, and verification scripts |
| `legacy/tests/` | Original Python unit/contract tests and Electron store/smoke tests |
| `legacy/.github/workflows/windows-release.yml` | Original Windows-only Electron release workflow |

Active shared assets (`configs/`, `apps/browser-extension/`, `tests/fixtures/`, `tests/browser_extension.test.cjs`) remain at the repository root.
