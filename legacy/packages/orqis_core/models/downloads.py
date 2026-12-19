"""Resumable model downloads with progress events.

Files are written to ``<name>.part`` and renamed when complete, so a half-finished
download is never mistaken for a model. Restarting a download resumes from the
``.part`` file using an HTTP Range request.
"""

from __future__ import annotations

import asyncio
import contextlib
import logging
import time
from collections.abc import Callable
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any

import httpx

from orqis_core.events import EventBus

log = logging.getLogger(__name__)

CHUNK = 1 << 20


@dataclass
class DownloadStatus:
    key: str
    file: str
    received: int = 0
    total: int | None = None
    bytes_per_s: float = 0.0
    status: str = "running"  # running | done | error | cancelled
    error: str | None = None


class DownloadManager:
    def __init__(self, directory: Path, bus: EventBus | None = None,
                 client_factory: Callable[[], httpx.AsyncClient] | None = None,
                 on_finish: Callable[[DownloadStatus], None] | None = None) -> None:
        self.directory = directory
        self.bus = bus
        self._client_factory = client_factory or (lambda: httpx.AsyncClient(follow_redirects=True, timeout=httpx.Timeout(30.0, read=60.0)))
        self.on_finish = on_finish  # called once per download with its final status
        self.status: dict[str, DownloadStatus] = {}
        self._tasks: dict[str, asyncio.Task[None]] = {}

    def active(self) -> list[dict[str, Any]]:
        return [asdict(s) for s in self.status.values() if s.status == "running"]

    def is_running(self, key: str) -> bool:
        return key in self._tasks and not self._tasks[key].done()

    def start(self, key: str, url: str, file: str) -> DownloadStatus:
        if self.is_running(key):
            return self.status[key]
        if "/" in file or "\\" in file or file.startswith("."):
            raise ValueError(f"Invalid file name: {file}")
        st = DownloadStatus(key=key, file=file)
        self.status[key] = st
        self._tasks[key] = asyncio.get_running_loop().create_task(self._run(st, url), name=f"download-{key}")
        return st

    async def wait(self, key: str) -> DownloadStatus:
        """Wait for a download started with start(); cancelling the caller cancels the download."""
        task = self._tasks.get(key)
        if task is not None:
            await task
        return self.status[key]

    async def cancel(self, key: str) -> None:
        task = self._tasks.get(key)
        if task and not task.done():
            task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await task

    async def shutdown(self) -> None:
        for key in list(self._tasks):
            await self.cancel(key)

    async def _run(self, st: DownloadStatus, url: str) -> None:
        final = self.directory / st.file
        part = final.with_name(final.name + ".part")
        try:
            async with self._client_factory() as client:
                offset = part.stat().st_size if part.exists() else 0
                headers = {"Range": f"bytes={offset}-"} if offset else {}
                async with client.stream("GET", url, headers=headers) as r:
                    if r.status_code == 416 and offset:  # the .part file already holds the whole file
                        st.received = st.total = offset
                    else:
                        await self._stream_body(r, st, part, offset, url)
            if st.total is not None and st.received < st.total:
                raise RuntimeError("Connection closed before the download finished")
            part.replace(final)
            st.status = "done"
            log.info("Downloaded %s (%d bytes)", st.file, st.received)
        except asyncio.CancelledError:
            st.status = "cancelled"
            raise
        except Exception as e:  # noqa: BLE001 - reported to the UI
            st.status, st.error = "error", str(e)
            log.warning("Download of %s failed: %s", st.file, e)
        finally:
            self._emit(st)
            if self.on_finish:
                self.on_finish(st)

    async def _stream_body(self, r: httpx.Response, st: DownloadStatus, part: Path, offset: int, url: str) -> None:
        if r.status_code not in (200, 206):
            raise RuntimeError(f"HTTP {r.status_code} from {url}")
        if r.status_code == 200:
            offset = 0  # server ignored the Range header: start over
        length = r.headers.get("content-length")
        st.total = offset + int(length) if length else None
        st.received = offset
        window_start, window_bytes, last_emit = time.monotonic(), 0, 0.0
        with part.open("ab" if offset else "wb") as f:
            async for chunk in r.aiter_bytes(CHUNK):
                await asyncio.to_thread(f.write, chunk)
                st.received += len(chunk)
                window_bytes += len(chunk)
                now = time.monotonic()
                if now - window_start >= 1.0:
                    st.bytes_per_s = window_bytes / (now - window_start)
                    window_start, window_bytes = now, 0
                if now - last_emit >= 0.5:
                    last_emit = now
                    self._emit(st)

    def _emit(self, st: DownloadStatus) -> None:
        if self.bus is not None:
            self.bus.publish("model.download", asdict(st))
