from __future__ import annotations

import asyncio
import contextlib

from fastapi import APIRouter, WebSocket, WebSocketDisconnect

from apps.api.routes.system import VERSION, system_payload
from apps.api.security import origin_allowed

router = APIRouter(tags=["events"])


@router.websocket("/ws")
async def events(ws: WebSocket) -> None:
    """Single event stream for the desktop app: a ``hello`` snapshot, then live events."""
    if not origin_allowed(ws.headers.get("origin")):
        await ws.close(code=1008)
        return
    await ws.accept()
    app = ws.app
    bus = app.state.bus
    monitor = app.state.monitor
    queue = bus.subscribe()

    async def drain_client() -> None:
        # The client doesn't send anything yet; reading lets us notice a closed socket promptly.
        with contextlib.suppress(WebSocketDisconnect):
            while True:
                await ws.receive_text()

    reader = asyncio.create_task(drain_client())
    try:
        await ws.send_json(
            {
                "type": "hello",
                "data": {
                    "version": VERSION,
                    "system": system_payload(monitor),
                    "history": [s.to_dict() for s in monitor.history],
                },
            }
        )
        while not reader.done():
            getter = asyncio.create_task(queue.get())
            done, _ = await asyncio.wait({getter, reader}, return_when=asyncio.FIRST_COMPLETED)
            if getter not in done:
                getter.cancel()
                break
            await ws.send_json(getter.result().to_dict())
    except (WebSocketDisconnect, RuntimeError):
        pass
    finally:
        bus.unsubscribe(queue)
        reader.cancel()
