"""Shared black-box server harness and fixtures for ``tests/contract/``.

Supports running identically against:
1. Python backend (``tests/contract/_python_fakes_launcher.py``) when ``ORQIS_ENGINE_BIN`` is unset.
2. Rust ``orqis-engine`` binary when ``ORQIS_ENGINE_BIN=/path/to/orqis-engine`` is set
   (launched with ``ORQIS_TEST_FAKES=1`` and ``ORQIS_BACKEND_PORT``).
"""

from __future__ import annotations

import os
import shutil
import socket
import struct
import subprocess
import sys
import time
from collections.abc import Callable, Generator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import httpx
import pytest
import yaml

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURES_DIR = REPO_ROOT / "tests" / "fixtures"
CLIENT_HEADERS = {"X-Orqis-Client": "contract-test"}


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _gguf_str(s: str) -> bytes:
    b = s.encode("utf-8")
    return struct.pack("<Q", len(b)) + b


def _gguf_kv(key: str, value: Any) -> bytes:
    out = _gguf_str(key)
    if isinstance(value, str):
        return out + struct.pack("<I", 8) + _gguf_str(value)
    if isinstance(value, list):
        return out + struct.pack("<I", 9) + struct.pack("<IQ", 8, len(value)) + b"".join(_gguf_str(v) for v in value)
    return out + struct.pack("<I", 4) + struct.pack("<I", int(value))


def write_synthetic_gguf(path: Path, size_label: str = "1.7B", block_count: int = 28, padding: int = 1024) -> Path:
    meta: dict[str, Any] = {
        "general.architecture": "qwen3",
        "general.name": f"Qwen3 {size_label} Test",
        "general.size_label": size_label,
        "general.file_type": 15,
        "qwen3.context_length": 40960,
        "qwen3.block_count": block_count,
        "qwen3.attention.head_count": 32,
        "qwen3.attention.head_count_kv": 8,
        "qwen3.embedding_length": 4096,
        "tokenizer.ggml.tokens": [f"tok{i}" for i in range(64)],
    }
    body = b"".join(_gguf_kv(k, v) for k, v in meta.items())
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"GGUF" + struct.pack("<IQQ", 3, 0, len(meta)) + body + b"\x00" * padding)
    return path


def seed_configs_dir(target: Path) -> Path:
    """Populate ORQIS_CONFIG_DIR from tests/fixtures/configs (if complete) or REPO_ROOT/configs."""
    target.mkdir(parents=True, exist_ok=True)
    fixture_cfg = FIXTURES_DIR / "configs"
    src = fixture_cfg if (fixture_cfg / "models.yaml").is_file() else (REPO_ROOT / "configs")
    for item in src.glob("*.yaml"):
        shutil.copy2(item, target / item.name)
    # Use a fast resource monitor interval for responsive /ws event tests.
    hw = target / "hardware.yaml"
    hw.write_text(
        "gpu_index: 0\nvram_budget_gb: 8.0\nram_budget_gb: 32.0\nsample_interval_s: 0.15\nhistory_len: 90\n",
        encoding="utf-8",
    )
    return target


def _model_files_from_config(config_dir: Path) -> dict[str, str]:
    models_yaml = config_dir / "models.yaml"
    if not models_yaml.is_file():
        return {}
    data = yaml.safe_load(models_yaml.read_text(encoding="utf-8")) or {}
    return {m["id"]: m["file"] for m in data.get("models", []) if isinstance(m, dict) and "id" in m and "file" in m}


def seed_models_dir(target: Path, config_dir: Path | None = None) -> Path:
    """Populate ORQIS_MODELS_DIR with synthetic GGUFs for small & coding (leaving reasoning & assistant uninstalled)."""
    target.mkdir(parents=True, exist_ok=True)
    files = _model_files_from_config(config_dir) if config_dir else {}
    small_file = files.get("small", "small.gguf")
    coding_file = files.get("coding", "coding.gguf")
    write_synthetic_gguf(target / small_file, size_label="1.7B", block_count=28, padding=1024)
    write_synthetic_gguf(target / coding_file, size_label="4B", block_count=36, padding=2048)
    return target


@dataclass
class OrqisServer:
    base_url: str
    ws_base_url: str
    port: int
    data_dir: Path
    models_dir: Path
    config_dir: Path
    proc: subprocess.Popen[str]

    def ws_url(self, path: str) -> str:
        return f"{self.ws_base_url}{path}"

    def client(self, *, with_header: bool = True, timeout: float = 15.0) -> httpx.Client:
        headers = dict(CLIENT_HEADERS) if with_header else {}
        return httpx.Client(base_url=self.base_url, headers=headers, timeout=timeout)

    def stop(self) -> None:
        if self.proc.poll() is not None:
            return
        self.proc.terminate()
        try:
            self.proc.wait(timeout=8)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=5)


def launch_server(
    tmp_path: Path,
    *,
    data_dir: Path | None = None,
    models_dir: Path | None = None,
    config_dir: Path | None = None,
    extra_env: dict[str, str] | None = None,
) -> OrqisServer:
    if config_dir is None:
        cfg = seed_configs_dir(tmp_path / "configs")
    else:
        cfg = config_dir
        if not (cfg / "models.yaml").is_file():
            seed_configs_dir(cfg)
    models = models_dir or seed_models_dir(tmp_path / "models", cfg)
    data = data_dir or (tmp_path / "data")
    data.mkdir(parents=True, exist_ok=True)

    port = free_port()
    env = os.environ.copy()
    existing_pp = env.get("PYTHONPATH", "")
    pp_parts = [str(REPO_ROOT), str(REPO_ROOT / "packages")]
    if existing_pp:
        pp_parts.append(existing_pp)
    env["PYTHONPATH"] = os.pathsep.join(pp_parts)
    env["ORQIS_DATA_DIR"] = str(data)
    env["ORQIS_MODELS_DIR"] = str(models)
    env["ORQIS_CONFIG_DIR"] = str(cfg)
    env["ORQIS_BACKEND_PORT"] = str(port)
    env["ORQIS_VERSION"] = env.get("ORQIS_VERSION", "0.1.0")
    if extra_env:
        env.update(extra_env)

    engine_bin = os.environ.get("ORQIS_ENGINE_BIN", "").strip()
    if engine_bin:
        env["ORQIS_TEST_FAKES"] = "1"
        cmd = [engine_bin]
    else:
        cmd = [
            sys.executable,
            "-m",
            "tests.contract._python_fakes_launcher",
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
        ]

    log_file = (tmp_path / f"server-{port}.log").open("w", encoding="utf-8")
    proc = subprocess.Popen(
        cmd,
        cwd=str(REPO_ROOT),
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=log_file,
        stderr=subprocess.STDOUT,
        text=True,
    )
    log_file.close()

    base_url = f"http://127.0.0.1:{port}"
    ws_base_url = f"ws://127.0.0.1:{port}"
    deadline = time.monotonic() + 20.0
    last_err: str = ""
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            log_text = (tmp_path / f"server-{port}.log").read_text(encoding="utf-8", errors="replace")
            raise RuntimeError(f"Server exited early with code {proc.returncode}:\n{log_text}")
        try:
            r = httpx.get(f"{base_url}/api/health", timeout=1.0)
            if r.status_code == 200 and r.json().get("status") == "ok":
                return OrqisServer(
                    base_url=base_url,
                    ws_base_url=ws_base_url,
                    port=port,
                    data_dir=data,
                    models_dir=models,
                    config_dir=cfg,
                    proc=proc,
                )
        except Exception as exc:  # noqa: BLE001
            last_err = str(exc)
        time.sleep(0.1)

    proc.kill()
    proc.wait(timeout=5)
    log_text = (tmp_path / f"server-{port}.log").read_text(encoding="utf-8", errors="replace")
    raise RuntimeError(f"Timed out waiting for /api/health ({last_err}):\n{log_text}")


@pytest.fixture
def server_factory(tmp_path: Path) -> Generator[Callable[..., OrqisServer], None, None]:
    started: list[OrqisServer] = []
    counter = 0

    def _start(**kwargs: Any) -> OrqisServer:
        nonlocal counter
        counter += 1
        workdir = tmp_path / f"srv_{counter}"
        workdir.mkdir(parents=True, exist_ok=True)
        srv = launch_server(workdir, **kwargs)
        started.append(srv)
        return srv

    yield _start
    for srv in reversed(started):
        srv.stop()


@pytest.fixture
def server(server_factory: Callable[..., OrqisServer]) -> OrqisServer:
    return server_factory()


@pytest.fixture
def api_client(server: OrqisServer) -> Generator[httpx.Client, None, None]:
    with server.client(with_header=True) as c:
        yield c
