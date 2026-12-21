#!/usr/bin/env bash
set -euo pipefail

PACKAGE=""
TARGET=""
EXPECTED_VERSION=""
STATIC_ONLY=0

usage() {
  cat <<'EOF'
Usage: verify-package.sh --package <path> [--target <triple>] [--version <semver>] [--static-only]
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --package)
      PACKAGE="${2:?--package requires a value}"
      shift 2
      ;;
    --target)
      TARGET="${2:?--target requires a value}"
      shift 2
      ;;
    --version)
      EXPECTED_VERSION="${2:?--version requires a value}"
      shift 2
      ;;
    --static-only)
      STATIC_ONLY=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      if [[ -z "$PACKAGE" ]]; then
        PACKAGE="$1"
        shift
      else
        echo "Unknown argument: $1" >&2
        usage >&2
        exit 2
      fi
      ;;
  esac
done

if [[ -z "$PACKAGE" ]]; then
  echo "Error: --package is required" >&2
  usage >&2
  exit 2
fi

if [[ ! -f "$PACKAGE" ]]; then
  echo "Error: package not found: $PACKAGE" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

CARGO_VERSION="$(python3 - "$REPO_ROOT/Cargo.toml" <<'PY'
import sys, tomllib
with open(sys.argv[1], "rb") as f:
    data = tomllib.load(f)
print(data["workspace"]["package"]["version"])
PY
)"

if [[ -z "$EXPECTED_VERSION" ]]; then
  EXPECTED_VERSION="$CARGO_VERSION"
elif [[ "$EXPECTED_VERSION" != "$CARGO_VERSION" ]]; then
  echo "Error: expected version '$EXPECTED_VERSION' does not match Cargo.toml version '$CARGO_VERSION'" >&2
  exit 1
fi

PKG_ABS="$(cd "$(dirname "$PACKAGE")" && pwd)/$(basename "$PACKAGE")"
PKG_DIR="$(dirname "$PKG_ABS")"
PKG_NAME="$(basename "$PKG_ABS")"

OS_NAME="$(uname -s)"
if [[ -z "$TARGET" ]]; then
  ARCH_NAME="$(uname -m)"
  case "$OS_NAME:$ARCH_NAME" in
    Linux:x86_64) TARGET="x86_64-unknown-linux-gnu" ;;
    Linux:aarch64|Linux:arm64) TARGET="aarch64-unknown-linux-gnu" ;;
    Darwin:arm64|Darwin:aarch64) TARGET="aarch64-apple-darwin" ;;
    Darwin:x86_64) TARGET="x86_64-apple-darwin" ;;
    *) TARGET="${ARCH_NAME}-${OS_NAME}" ;;
  esac
fi

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print tolower($1)}'
  else
    shasum -a 256 "$1" | awk '{print tolower($1)}'
  fi
}

echo "[verify] Package: $PKG_ABS"
echo "[verify] Target:  $TARGET"
echo "[verify] Version: $EXPECTED_VERSION"

ACTUAL_SHA="$(sha256_file "$PKG_ABS")"
SHA_FILE="${PKG_ABS}.sha256"
if [[ ! -f "$SHA_FILE" ]]; then
  echo "Error: missing checksum file $SHA_FILE" >&2
  exit 1
fi
RECORDED_SHA="$(awk '{print tolower($1)}' "$SHA_FILE" | head -n1)"
if [[ "$ACTUAL_SHA" != "$RECORDED_SHA" ]]; then
  echo "Error: .sha256 mismatch for $PKG_NAME (expected $RECORDED_SHA, got $ACTUAL_SHA)" >&2
  exit 1
fi
echo "[verify] Verified $SHA_FILE ($ACTUAL_SHA)"

SUMS_FILE="$PKG_DIR/SHA256SUMS.txt"
if [[ -f "$SUMS_FILE" ]]; then
  SUMS_LINE="$(grep -E "[[:space:]](\./)?${PKG_NAME}$" "$SUMS_FILE" || true)"
  if [[ -z "$SUMS_LINE" ]]; then
    echo "Error: $PKG_NAME not listed in $SUMS_FILE" >&2
    exit 1
  fi
  SUMS_SHA="$(awk '{print tolower($1)}' <<<"$SUMS_LINE" | head -n1)"
  if [[ "$ACTUAL_SHA" != "$SUMS_SHA" ]]; then
    echo "Error: SHA256SUMS.txt mismatch for $PKG_NAME (expected $SUMS_SHA, got $ACTUAL_SHA)" >&2
    exit 1
  fi
  echo "[verify] Verified $SUMS_FILE entry for $PKG_NAME"
fi

WORK_DIR="$(mktemp -d)"
UNPACK_DIR="$WORK_DIR/unpacked"
DMG_MNT=""
APP_PID=""
mkdir -p "$UNPACK_DIR"

cleanup() {
  local rc=$?
  if [[ "$OS_NAME" == "Linux" ]]; then
    if [[ -n "$APP_PID" ]]; then
      kill -TERM -- "-$APP_PID" 2>/dev/null || true
      kill -TERM "$APP_PID" 2>/dev/null || true
      pkill -TERM -P "$APP_PID" 2>/dev/null || true
    fi
    pkill -TERM -f "$WORK_DIR" 2>/dev/null || true
    if [[ -n "$APP_PID" ]] && { kill -0 "$APP_PID" 2>/dev/null || kill -0 -- "-$APP_PID" 2>/dev/null || [[ -n "$(pgrep -f "$WORK_DIR" || true)" ]]; }; then
      for _ in $(seq 1 20); do
        if ! kill -0 "$APP_PID" 2>/dev/null && ! kill -0 -- "-$APP_PID" 2>/dev/null && [[ -z "$(pgrep -f "$WORK_DIR" || true)" ]]; then
          break
        fi
        sleep 0.5
      done
      if kill -0 "$APP_PID" 2>/dev/null || kill -0 -- "-$APP_PID" 2>/dev/null || [[ -n "$(pgrep -f "$WORK_DIR" || true)" ]]; then
        kill -KILL -- "-$APP_PID" 2>/dev/null || true
        kill -KILL "$APP_PID" 2>/dev/null || true
        pkill -KILL -P "$APP_PID" 2>/dev/null || true
        pkill -KILL -f "$WORK_DIR" 2>/dev/null || true
        sleep 0.5
      fi
      wait "$APP_PID" 2>/dev/null || true
    elif [[ -n "$(pgrep -f "$WORK_DIR" || true)" ]]; then
      sleep 0.5
      pkill -KILL -f "$WORK_DIR" 2>/dev/null || true
      sleep 0.5
    fi
  else
    if [[ -n "$APP_PID" ]]; then
      kill -TERM "$APP_PID" 2>/dev/null || true
      pkill -TERM -P "$APP_PID" 2>/dev/null || true
    fi
    pkill -TERM -f "$WORK_DIR" 2>/dev/null || true
    if [[ -n "$APP_PID" ]] && { kill -0 "$APP_PID" 2>/dev/null || [[ -n "$(pgrep -f "$WORK_DIR" || true)" ]]; }; then
      for _ in $(seq 1 20); do
        if ! kill -0 "$APP_PID" 2>/dev/null && [[ -z "$(pgrep -f "$WORK_DIR" || true)" ]]; then
          break
        fi
        sleep 0.5
      done
      if kill -0 "$APP_PID" 2>/dev/null || [[ -n "$(pgrep -f "$WORK_DIR" || true)" ]]; then
        kill -KILL "$APP_PID" 2>/dev/null || true
        pkill -KILL -P "$APP_PID" 2>/dev/null || true
        pkill -KILL -f "$WORK_DIR" 2>/dev/null || true
        sleep 0.5
      fi
      wait "$APP_PID" 2>/dev/null || true
    elif [[ -n "$(pgrep -f "$WORK_DIR" || true)" ]]; then
      for _ in $(seq 1 20); do
        if [[ -z "$(pgrep -f "$WORK_DIR" || true)" ]]; then
          break
        fi
        sleep 0.5
      done
      if [[ -n "$(pgrep -f "$WORK_DIR" || true)" ]]; then
        pkill -KILL -f "$WORK_DIR" 2>/dev/null || true
        sleep 0.5
      fi
    fi
  fi
  if [[ -n "$DMG_MNT" ]] && [[ "$OS_NAME" == "Darwin" ]]; then
    hdiutil detach "$DMG_MNT" -force >/dev/null 2>&1 || true
  fi
  rm -rf "$WORK_DIR"
  exit "$rc"
}
trap cleanup EXIT

PKG_KIND=""
case "$PKG_NAME" in
  *.deb)
    PKG_KIND="deb"
    dpkg-deb -x "$PKG_ABS" "$UNPACK_DIR"
    ;;
  *.rpm)
    PKG_KIND="rpm"
    (cd "$UNPACK_DIR" && rpm2cpio "$PKG_ABS" | cpio -idm --quiet)
    ;;
  *.AppImage)
    PKG_KIND="appimage"
    chmod +x "$PKG_ABS"
    (
      cd "$WORK_DIR"
      APPIMAGE_EXTRACT_AND_RUN=1 "$PKG_ABS" --appimage-extract >/dev/null
    )
    if [[ -d "$WORK_DIR/squashfs-root" ]]; then
      mv "$WORK_DIR/squashfs-root" "$UNPACK_DIR/squashfs-root"
    fi
    ;;
  *.tar.gz)
    PKG_KIND="targz"
    tar -xzf "$PKG_ABS" -C "$UNPACK_DIR"
    ;;
  *.dmg)
    PKG_KIND="dmg"
    DMG_MNT="$WORK_DIR/dmg-mount"
    mkdir -p "$DMG_MNT"
    (yes || true) | PAGER=cat hdiutil attach -nobrowse -readonly -mountpoint "$DMG_MNT" "$PKG_ABS" >/dev/null
    APP_BUNDLE="$(find "$DMG_MNT" -maxdepth 2 -name '*.app' -print -quit)"
    if [[ -z "$APP_BUNDLE" ]]; then
      echo "Error: no .app bundle found inside $PKG_NAME" >&2
      exit 1
    fi
    cp -R "$APP_BUNDLE" "$UNPACK_DIR/"
    hdiutil detach "$DMG_MNT" >/dev/null
    DMG_MNT=""
    ;;
  *)
    echo "Error: unsupported package extension: $PKG_NAME" >&2
    exit 1
    ;;
esac

echo "[verify] Extracted ($PKG_KIND) into $UNPACK_DIR"

find_one() {
  local pattern="$1"
  find "$UNPACK_DIR" -name "$pattern" \( -type f -o -type l \) -print -quit
}

STUDIO_BIN="$(find_one 'orqis-studio')"
WORKER_BIN="$(find_one 'orqis-image-worker')"
MODELS_CFG="$(find "$UNPACK_DIR" -path '*/configs/models.yaml' -type f -print -quit)"
EXT_MANIFEST="$(find "$UNPACK_DIR" -path '*/browser-extension/manifest.json' -type f -print -quit)"
LICENSE_FILE="$(find_one 'LICENSE')"
NOTICE_FILE="$(find_one 'NOTICE')"

if [[ "$OS_NAME" == "Darwin" ]]; then
  ORT_LIB="$(find_one 'libonnxruntime*.dylib')"
  SHERPA_LIB="$(find_one '*sherpa-onnx*.dylib')"
else
  ORT_LIB="$(find_one 'libonnxruntime*.so*')"
  SHERPA_LIB="$(find_one '*sherpa-onnx*.so*')"
fi

for req_label in \
  "orqis-studio:$STUDIO_BIN" \
  "orqis-image-worker:$WORKER_BIN" \
  "onnxruntime:$ORT_LIB" \
  "sherpa-onnx:$SHERPA_LIB" \
  "configs/models.yaml:$MODELS_CFG" \
  "browser-extension/manifest.json:$EXT_MANIFEST" \
  "LICENSE:$LICENSE_FILE" \
  "NOTICE:$NOTICE_FILE"; do
  name="${req_label%%:*}"
  val="${req_label#*:}"
  if [[ -z "$val" ]]; then
    echo "Error: missing bundled artifact '$name' inside $PKG_NAME" >&2
    find "$UNPACK_DIR" -maxdepth 5 >&2 || true
    exit 1
  fi
  echo "[verify] Found $name -> $val"
done

if [[ ! -x "$STUDIO_BIN" ]]; then
  chmod +x "$STUDIO_BIN"
fi
if [[ ! -x "$WORKER_BIN" ]]; then
  chmod +x "$WORKER_BIN"
fi

if [[ "$STATIC_ONLY" -eq 1 ]]; then
  echo "[verify] Static-only mode requested; skipping headless boot."
  exit 0
fi

PORT="$(python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
)"

DATA_DIR="$WORK_DIR/data"
MODELS_DIR="$WORK_DIR/models"
PREFS_PATH="$WORK_DIR/ui-prefs.json"
HOME_DIR="$WORK_DIR/home"
CWD_DIR="$WORK_DIR/cwd"
mkdir -p "$DATA_DIR" "$MODELS_DIR" "$HOME_DIR" "$CWD_DIR"

export ORQIS_DATA_DIR="$DATA_DIR"
export ORQIS_MODELS_DIR="$MODELS_DIR"
export ORQIS_UI_PREFS_PATH="$PREFS_PATH"
export ORQIS_ALLOW_MULTI_INSTANCE=1
export ORQIS_BACKEND_PORT="$PORT"
export HOME="$HOME_DIR"
unset ORQIS_CONFIG_DIR || true
unset ORQIS_NO_BACKEND || true

LOG_FILE="$WORK_DIR/boot.log"

if [[ "$OS_NAME" == "Linux" ]]; then
  export LIBGL_ALWAYS_SOFTWARE=1
  export MESA_LOADER_DRIVER_OVERRIDE=llvmpipe
  export XDG_RUNTIME_DIR="$WORK_DIR/xdg"
  mkdir -p "$XDG_RUNTIME_DIR"
  chmod 700 "$XDG_RUNTIME_DIR"

  LVP_ICD="$(ls /usr/share/vulkan/icd.d/lvp_icd.*.json 2>/dev/null | head -n1 || true)"
  if [[ -n "$LVP_ICD" ]]; then
    export VK_ICD_FILENAMES="$LVP_ICD"
    export VK_DRIVER_FILES="$LVP_ICD"
    echo "[verify] Using Mesa lavapipe ICD: $LVP_ICD"
  fi

  if [[ "$PKG_KIND" == "appimage" ]]; then
    export APPIMAGE_EXTRACT_AND_RUN=1
    LAUNCH_CMD=("$PKG_ABS")
  else
    # Add unpacked lib dirs so extracted .deb/.rpm resolves bundled libs cleanly from temp dir
    LIB_DIRS=()
    while IFS= read -r d; do
      LIB_DIRS+=("$d")
    done < <(find "$UNPACK_DIR" \( -name 'libonnxruntime*.so*' -o -name '*sherpa-onnx*.so*' \) -exec dirname {} \; | sort -u)
    if [[ ${#LIB_DIRS[@]} -gt 0 ]]; then
      JOINED_LIBS="$(IFS=:; echo "${LIB_DIRS[*]}")"
      export LD_LIBRARY_PATH="${JOINED_LIBS}${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    fi
    LAUNCH_CMD=("$STUDIO_BIN")
  fi

  if command -v setsid >/dev/null 2>&1; then
    if command -v xvfb-run >/dev/null 2>&1; then
      setsid bash -c 'cd "$1" && shift && exec xvfb-run -a -s "-screen 0 1280x800x24" "$@"' _ "$CWD_DIR" "${LAUNCH_CMD[@]}" >"$LOG_FILE" 2>&1 &
    else
      setsid bash -c 'cd "$1" && shift && exec "$@"' _ "$CWD_DIR" "${LAUNCH_CMD[@]}" >"$LOG_FILE" 2>&1 &
    fi
  else
    if command -v xvfb-run >/dev/null 2>&1; then
      (cd "$CWD_DIR" && exec xvfb-run -a -s "-screen 0 1280x800x24" "${LAUNCH_CMD[@]}") >"$LOG_FILE" 2>&1 &
    else
      (cd "$CWD_DIR" && exec "${LAUNCH_CMD[@]}") >"$LOG_FILE" 2>&1 &
    fi
  fi
  APP_PID=$!
else
  # macOS (Metal)
  (cd "$CWD_DIR" && exec "$STUDIO_BIN") >"$LOG_FILE" 2>&1 &
  APP_PID=$!
fi

echo "[verify] Waiting for http://127.0.0.1:$PORT/api/health (pid=$APP_PID)..."
HEALTH_JSON=""
for _ in $(seq 1 60); do
  if ! kill -0 "$APP_PID" 2>/dev/null; then
    echo "Error: orqis-studio exited prematurely" >&2
    cat "$LOG_FILE" >&2 || true
    exit 1
  fi
  if HEALTH_JSON="$(curl -fsS --max-time 2 "http://127.0.0.1:${PORT}/api/health" 2>/dev/null)"; then
    break
  fi
  sleep 0.5
done

if [[ -z "$HEALTH_JSON" ]]; then
  echo "Error: timed out waiting for /api/health on port $PORT" >&2
  cat "$LOG_FILE" >&2 || true
  exit 1
fi

python3 - "$HEALTH_JSON" "$EXPECTED_VERSION" <<'PY'
import json, sys
payload = json.loads(sys.argv[1])
expected = sys.argv[2]
assert payload.get("status") == "ok", f"unexpected status: {payload}"
assert payload.get("version") == expected, f"version mismatch: {payload.get('version')} != {expected}"
print("[verify] Health OK:", payload)
PY

sleep 1
if ! kill -0 "$APP_PID" 2>/dev/null; then
  echo "Error: orqis-studio died shortly after startup" >&2
  cat "$LOG_FILE" >&2 || true
  exit 1
fi

# Clean termination: signal process and wait
if [[ "$OS_NAME" == "Linux" ]]; then
  kill -TERM -- "-$APP_PID" 2>/dev/null || true
  kill -TERM "$APP_PID" 2>/dev/null || true
  pkill -TERM -P "$APP_PID" 2>/dev/null || true
  pkill -TERM -f "$WORK_DIR" 2>/dev/null || true
else
  kill -TERM "$APP_PID" 2>/dev/null || true
  pkill -TERM -P "$APP_PID" 2>/dev/null || true
  pkill -TERM -f "$WORK_DIR" 2>/dev/null || true
fi

for _ in $(seq 1 20); do
  if [[ "$OS_NAME" == "Linux" ]]; then
    if ! kill -0 "$APP_PID" 2>/dev/null && ! kill -0 -- "-$APP_PID" 2>/dev/null && [[ -z "$(pgrep -f "$WORK_DIR" || true)" ]]; then
      break
    fi
  else
    if ! kill -0 "$APP_PID" 2>/dev/null && [[ -z "$(pgrep -f "$WORK_DIR" || true)" ]]; then
      break
    fi
  fi
  sleep 0.5
done

if [[ "$OS_NAME" == "Linux" ]]; then
  if kill -0 "$APP_PID" 2>/dev/null || kill -0 -- "-$APP_PID" 2>/dev/null || [[ -n "$(pgrep -f "$WORK_DIR" || true)" ]]; then
    echo "[verify] Process did not exit on SIGTERM; sending SIGKILL"
    kill -KILL -- "-$APP_PID" 2>/dev/null || true
    kill -KILL "$APP_PID" 2>/dev/null || true
    pkill -KILL -P "$APP_PID" 2>/dev/null || true
    pkill -KILL -f "$WORK_DIR" 2>/dev/null || true
    sleep 0.5
  fi
else
  if kill -0 "$APP_PID" 2>/dev/null || [[ -n "$(pgrep -f "$WORK_DIR" || true)" ]]; then
    echo "[verify] Process did not exit on SIGTERM; sending SIGKILL"
    kill -KILL "$APP_PID" 2>/dev/null || true
    pkill -KILL -P "$APP_PID" 2>/dev/null || true
    pkill -KILL -f "$WORK_DIR" 2>/dev/null || true
    sleep 0.5
  fi
fi
wait "$APP_PID" 2>/dev/null || true
APP_PID=""

# Assert no lingering child processes anchored to WORK_DIR
LINGERING="$(pgrep -af "$WORK_DIR" || true)"
if [[ -n "$LINGERING" ]]; then
  echo "Error: lingering child processes detected:" >&2
  echo "$LINGERING" >&2
  exit 1
fi

echo "[verify] Tier 3 verification passed for $PKG_NAME"
