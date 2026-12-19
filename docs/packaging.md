# Packaging Orqis Studio

Orqis packages **Orqis Studio** (`orqis-studio`) as native cross-platform installers and portable archives configured via `Packager.toml` at the repository root.

Every package bundles:
- `orqis-studio` (desktop app with embedded `orqis-server` engine)
- `orqis-image-worker` (native ONNX Runtime image worker)
- Target-matched **ONNX Runtime** libraries (`onnxruntime.dll` + `onnxruntime_providers_shared.dll` + `DirectML.dll` on Windows; `libonnxruntime.dylib` with CoreML on macOS; CPU `libonnxruntime.so` on Linux)
- **sherpa-onnx** shared libraries for local speech
- `configs/*.yaml`, `apps/browser-extension/`, `LICENSE`, and `NOTICE`

Ollama (and optional `llama-server`) remain external runtimes; LLM/voice/image model weights are downloaded on demand into the user's models directory.

## Supported targets & formats

| Target | Formats | Verification mode |
|---|---|---|
| `x86_64-pc-windows-msvc` | `.exe` (NSIS), `.msi` (WiX), `.zip` | Tier 3 `scripts/verify-package.ps1` (WARP) |
| `aarch64-pc-windows-msvc` | `.exe` (NSIS), `.msi` (WiX), `.zip` | Tier 3 `scripts/verify-package.ps1` (WARP or `-StaticOnly` when cross-compiled on x64) |
| `x86_64-unknown-linux-gnu` | `.deb`, `.rpm`, `.AppImage`, `.tar.gz` | Tier 3 `scripts/verify-package.sh` (`xvfb-run` + Mesa `lavapipe`) |
| `aarch64-unknown-linux-gnu` | `.deb`, `.rpm`, `.AppImage`, `.tar.gz` | Tier 3 `scripts/verify-package.sh` (`xvfb-run` + Mesa `lavapipe`) |
| `aarch64-apple-darwin` | `.dmg`, `.tar.gz` | Tier 3 `scripts/verify-package.sh` (Metal) |

All artifacts are accompanied by per-file `.sha256` digests and a combined `SHA256SUMS.txt`.

## Tooling & build commands

- **Installers & bundles:** `cargo-packager` reads `Packager.toml` (`product_name = "Orqis Studio"`, `identifier = "app.orqis.studio"`, version matching `Cargo.toml`) to produce `.exe`, `.msi`, `.deb`, `.AppImage`, and `.dmg`.
- **RPM packages:** `cargo-generate-rpm` produces `.rpm` packages on Linux targets.
- **Portable archives:** CI staging produces `.zip` (Windows) and `.tar.gz` (Linux/macOS) archives containing the exact packaged layout.

```bash
# 1. Build release binaries
cargo build --release -p orqis-app --bin orqis-studio
cargo build --release -p orqis-image-worker --bin orqis-image-worker

# 2. Package via cargo-packager (and cargo-generate-rpm on Linux)
cargo packager --release

# 3. Run Tier 3 verification against the packaged output
# Linux / macOS:
./scripts/verify-package.sh <path-to-package-or-archive>
# Windows (PowerShell):
pwsh -File scripts/verify-package.ps1 -PackagePath <path-to-package-or-archive>
```

## Runtime path resolution when installed

- **Library rpaths (`crates/orqis-app/build.rs`):** Linux embeds `$ORIGIN` and `$ORIGIN/../lib/orqis-studio`; macOS embeds `@executable_path` and `@executable_path/../Frameworks` so `orqis-studio` locates bundled `sherpa-onnx` shared libraries cleanly.
- **ONNX Runtime isolation (`crates/orqis-image-worker/src/pipeline.rs`):** `find_ort_dylib()` checks `ORT_DYLIB_PATH`, `runtime/onnxruntime/`, and `../Frameworks/` before executable-adjacent libraries so DirectML `onnxruntime.dll` does not collide with `sherpa-onnx` CPU `onnxruntime.dll` on Windows.
- **Config & data directories (`crates/orqis-app/src/main.rs`):** Packaged builds probe `ORQIS_CONFIG_DIR`, `/usr/share/orqis-studio/configs`, `/usr/lib/orqis-studio/configs`, `<exe_dir>/../Resources/configs`, and `<exe_dir>/configs`. User state and weights default to `<local_data>/Orqis/{data,models}` (`ORQIS_DATA_DIR`, `ORQIS_MODELS_DIR`), preserving conversations and models across upgrades.
- **Icons:** Cross-platform icons live at `assets/brand/icon.ico` (Windows), `assets/brand/icon.icns` (macOS), and `assets/brand/icon.png` (Linux).

## Tier 3 verification (`verify-package`)

`scripts/verify-package.sh` and `scripts/verify-package.ps1` verify every packaged build in a disposable directory:
1. Verify `.sha256` checksum and `Cargo.toml` version parity.
2. Confirm bundled artifacts (`orqis-image-worker`, `onnxruntime`, `sherpa-onnx` libs, `configs/*.yaml`, `browser-extension/`).
3. Launch `orqis-studio` headlessly under graphics emulation (`xvfb-run` + Mesa `lavapipe` with `APPIMAGE_EXTRACT_AND_RUN=1` on Linux, WARP on Windows, Metal on macOS) with isolated `ORQIS_DATA_DIR` / `ORQIS_MODELS_DIR` / `ORQIS_BACKEND_PORT`.
4. Poll `GET /api/health` for `200 OK` and matching version, then terminate cleanly and verify no orphaned child processes remain.
