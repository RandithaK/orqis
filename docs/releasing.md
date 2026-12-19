# Preparing a release

## Release checklist

1. Verify `Cargo.toml` workspace version (`[workspace.package].version`) and `Packager.toml` version match, and summarize changes since the previous release.
2. Run all workspace checks from a clean checkout:
   ```bash
   cargo fmt --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo clippy -p orqis-engine -p orqis-server -p orqis-core --all-targets --features test-fakes -- -D warnings
   cargo test --workspace   # use xvfb-run -a on headless Linux
   node --test tests/browser_extension.test.cjs
   ```
3. Exercise chat, an autonomous agent run, assistant voice/desktop/browser pairing, and local image generation on supported hardware (Windows, Linux, macOS Apple Silicon). Record model/runtime versions and device details.
4. Build and Tier 3 verify packages per [the packaging guide](packaging.md). Confirm packaged outputs include `LICENSE` and `NOTICE` and exclude research modules, experiment datasets, or personal state.
5. Install and launch on a clean user account, checking first-run data paths (`<local_data>/Orqis/`), upgrades, and clean child-process shutdown on quit.
6. Review third-party notices in `NOTICE` and dependency/runtime redistribution terms. Model weights are downloaded separately and carry their own licenses.

## Automated GitHub Actions releases (`.github/workflows/release.yml`)

The release workflow replaces the legacy Windows-only Electron workflow (now archived at [legacy/.github/workflows/windows-release.yml](../legacy/.github/workflows/windows-release.yml)) and builds across all **5 targets**:

- `x86_64-pc-windows-msvc` (`.exe`, `.msi`, `.zip`)
- `aarch64-pc-windows-msvc` (`.exe`, `.msi`, `.zip`)
- `x86_64-unknown-linux-gnu` (`.deb`, `.rpm`, `.AppImage`, `.tar.gz`)
- `aarch64-unknown-linux-gnu` (`.deb`, `.rpm`, `.AppImage`, `.tar.gz`)
- `aarch64-apple-darwin` (`.dmg`, `.tar.gz`)

Every build runs Tier 3 `scripts/verify-package.{sh,ps1}` and generates per-artifact `.sha256` files plus `SHA256SUMS.txt`.

### Channels

- **Preview releases from `main`:** Every push to `main` builds all 5 targets and publishes an **unsigned** rolling GitHub prerelease tagged `preview-<commit-sha>`.
- **Stable releases:** Pushing a `v*` tag (or running `workflow_dispatch`) builds all 5 targets and publishes an **unsigned** GitHub release for that tag.

### Unsigned binaries & future signing

Current CI releases are **unsigned**. Depending on your OS:
- **Windows:** SmartScreen / Smart App Control may warn on unsigned executables; verify `SHA256SUMS.txt` before running.
- **macOS:** Gatekeeper may require right-click **Open** or clearing quarantine after verifying `SHA256SUMS.txt`.
- **Linux:** `.AppImage`, `.deb`, `.rpm`, and `.tar.gz` artifacts can be verified directly against `SHA256SUMS.txt`.

When adding code signing later (Azure Artifact Signing / SignPath on Windows, Developer ID + notarization on macOS), wire signing steps before checksum generation so `SHA256SUMS.txt` covers the final signed artifacts.
