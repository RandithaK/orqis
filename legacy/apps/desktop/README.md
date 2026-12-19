# Orqis Studio

The Electron + React desktop app for Orqis. Start with the [repository README](../../README.md)
for Python, Ollama and model setup.

From this directory:

```powershell
npm.cmd ci
npm.cmd run dev
npm.cmd run typecheck
npm.cmd test
npm.cmd run build
npm.cmd run test:smoke  # hidden window, isolated state, no engine
```

Electron starts the engine from the repository's `.venv`, connects over REST and WebSocket,
and stops it when the app exits. Live pages use the engine; disconnected pages show sample data
with a **Demo data** badge.

| Directory | Purpose |
|---|---|
| `src/main/` | Window management, engine startup, IPC and assistant overlay |
| `src/preload/` | Controlled `window.orqis` bridge |
| `src/renderer/src/pages/` | Product screens and their live counterparts |
| `src/renderer/src/workspace/` | Conversations, composer, tool calls and artifacts |
| `src/renderer/src/store/` | Zustand state, engine events and demo simulation |
| `src/renderer/src/components/` | Shared controls, navigation and charts |
| `src/renderer/src/data/` | Shared types and disconnected demo data |

`ORQIS_NO_BACKEND=1` uses an engine you started yourself, or demo mode.
`ORQIS_BACKEND_PORT` overrides port 8765; also update the renderer's `connect-src` policy
if you change it.

Colors use CSS variables in `src/renderer/src/index.css`. Rollup uses its WASM build to
support Windows environments that block the native module.

See [architecture](../../docs/architecture.md) and [Windows packaging](../../docs/packaging.md).

Use Node.js 22.12 or newer. The first Electron launch downloads its binary if needed.
