"""A revocable browser-extension bridge; never opens a remote debugging port."""

from __future__ import annotations

import asyncio
import contextlib
import hashlib
import json
import re
import secrets
import time
from pathlib import Path

from starlette.websockets import WebSocketDisconnect


class BrowserBridge:
    def __init__(self, data: Path, emit) -> None:
        self.path, self.emit = data / "assistant-browser.json", emit
        self.socket = None
        self.pending: dict[str, asyncio.Future] = {}
        self.code, self.expires, self.attempts = "", 0.0, 0
        self.paired = {}
        with contextlib.suppress(OSError, ValueError):
            self.paired = json.loads(self.path.read_text(encoding="utf-8"))

    def status(self) -> dict:
        return {
            "connected": self.socket is not None,
            "paired": bool(self.paired),
            "name": self.paired.get("name", "Chrome / Edge"),
        }

    def pair(self) -> dict:
        self.code, self.expires, self.attempts = f"{secrets.randbelow(1_000_000):06}", time.monotonic() + 120, 0
        return {"code": self.code, "expires_in": 120}

    async def serve(self, ws) -> None:
        origin = ws.headers.get("origin", "")
        if not re.fullmatch(r"chrome-extension://[a-p]{32}", origin):
            await ws.close(code=1008)
            return
        await ws.accept()
        authenticated = False
        try:
            hello = await asyncio.wait_for(ws.receive_json(), 10)
            token = hello.get("token", "")
            digest = hashlib.sha256(str(token).encode()).hexdigest()
            if (
                token
                and self.paired.get("origin") == origin
                and secrets.compare_digest(digest, self.paired.get("digest", ""))
            ):
                authenticated = True
            elif self.code and time.monotonic() < self.expires and self.attempts < 10:
                self.attempts += 1
                if secrets.compare_digest(str(hello.get("code", "")), self.code):
                    token = secrets.token_urlsafe(32)
                    self.paired = {
                        "origin": origin,
                        "digest": hashlib.sha256(token.encode()).hexdigest(),
                        "name": str(hello.get("name", "Chrome / Edge"))[:60],
                    }
                    self.path.parent.mkdir(parents=True, exist_ok=True)
                    self.path.write_text(json.dumps(self.paired), encoding="utf-8")
                    self.code, authenticated = "", True
            if not authenticated:
                await ws.close(code=1008, reason="Pairing expired or invalid")
                return
            if self.socket:
                await self.socket.close(code=1000)
                self._disconnect()
            self.socket = ws
            await ws.send_json({"type": "connected", "token": token})
            self.emit("browser", self.status())
            while True:
                item = await ws.receive_json()
                future = self.pending.get(item.get("id"))
                if future and not future.done():
                    if item.get("error"):
                        future.set_exception(RuntimeError(str(item["error"])[:1000]))
                    else:
                        future.set_result(item.get("result", {}))
        except asyncio.CancelledError:
            raise
        except (WebSocketDisconnect, RuntimeError, ValueError, TimeoutError):
            if not authenticated:
                with contextlib.suppress(Exception):
                    await ws.close(code=1008)
        finally:
            if self.socket is ws:
                self.socket = None
                self._disconnect()
                self.emit("browser", self.status())

    def _disconnect(self) -> None:
        for future in self.pending.values():
            if not future.done():
                future.set_exception(RuntimeError("Browser disconnected; reconnect the extension"))

    async def call(self, op: str, args: dict | None = None) -> dict:
        if self.socket is None:
            raise RuntimeError(
                "The Orqis browser extension is not connected. Do it with the desktop tools instead: desktop_launch "
                "app chrome (or edge) with url to open a page, then desktop_wait and desktop_inspect to confirm it"
            )
        key = secrets.token_hex(12)
        future = asyncio.get_running_loop().create_future()
        self.pending[key] = future
        try:
            await self.socket.send_json({"id": key, "op": op, **(args or {})})
            return await asyncio.wait_for(future, 30)
        finally:
            self.pending.pop(key, None)

    async def revoke(self) -> None:
        self.paired, self.code = {}, ""
        self.path.unlink(missing_ok=True)
        await self.close()

    async def close(self) -> None:
        if self.socket:
            with contextlib.suppress(Exception):
                await self.socket.close(code=1000)
        self.socket = None
        self._disconnect()
        self.emit("browser", self.status())
