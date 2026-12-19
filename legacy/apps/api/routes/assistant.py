from __future__ import annotations

from fastapi import APIRouter, HTTPException, Request, WebSocket
from orqis_core.chat import ChatBusy
from pydantic import BaseModel, Field

router = APIRouter(tags=["assistant"])


def service(request: Request):
    return request.app.state.engine.assistant


@router.get("/api/assistant/status")
def status(request: Request):
    return service(request).status()


@router.get("/api/assistant/settings")
def settings(request: Request):
    return service(request).settings.model_dump()


@router.put("/api/assistant/settings")
async def update_settings(body: dict, request: Request):
    try:
        return await service(request).update_settings(body)
    except ValueError as e:
        raise HTTPException(400, str(e)) from e


@router.post("/api/assistant/setup", status_code=202)
async def setup(request: Request):
    try:
        return service(request).setup()
    except ChatBusy as e:
        raise HTTPException(409, str(e)) from e


@router.post("/api/assistant/setup/cancel")
async def cancel_setup(request: Request):
    import asyncio
    import contextlib

    task = service(request)._setup_task
    if task and not task.done():
        task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await task
    return service(request).setup_status


class StartBody(BaseModel):
    voice: bool = False
    conversation_id: str | None = None
    project_id: str | None = None
    test_only: bool = False


@router.post("/api/assistant/start")
async def start(body: StartBody, request: Request):
    try:
        return await service(request).start(**body.model_dump())
    except (ValueError, RuntimeError, KeyError) as e:
        raise HTTPException(409, str(e)) from e


@router.post("/api/assistant/stop")
async def stop(request: Request):
    await service(request).stop()
    return {"stopped": True}


@router.post("/api/assistant/interrupt")
async def interrupt(request: Request):
    await service(request).interrupt()
    return {"interrupted": True}


@router.post("/api/assistant/listen")
async def listen_now(request: Request):
    try:
        await service(request).listen_now()
        return {"listening": True}
    except ValueError as e:
        raise HTTPException(409, str(e)) from e


class TurnBody(BaseModel):
    text: str = Field(min_length=1, max_length=12000)


@router.post("/api/assistant/turn", status_code=202)
async def turn(body: TurnBody, request: Request):
    try:
        return await service(request).turn(body.text)
    except ChatBusy as e:
        raise HTTPException(409, str(e)) from e
    except (ValueError, KeyError) as e:
        raise HTTPException(400, str(e)) from e


@router.post("/api/assistant/voice/preview")
async def preview(request: Request):
    s = service(request)
    try:
        return await s.speech.call(
            "speak",
            {
                "text": "Hello. I'm Orqis, your local assistant. What would you like to do?",
                "voice": s.settings.voice,
                "speed": s.settings.speed,
            },
            timeout=120,
        )
    except RuntimeError as e:
        raise HTTPException(409, str(e)) from e
    finally:
        if not s.voice:
            await s.speech.stop()


@router.post("/api/assistant/browser/pair")
def pair(request: Request):
    return service(request).browser.pair()


@router.delete("/api/assistant/browser")
async def revoke(request: Request):
    await service(request).browser.revoke()
    return {"revoked": True}


@router.get("/api/assistant/memories")
def memories(request: Request):
    return {"memories": request.app.state.engine.history.assistant_memories()}


@router.delete("/api/assistant/memories")
def forget_all(request: Request):
    request.app.state.engine.history.forget()
    return {"deleted": True}


@router.delete("/api/assistant/memories/{key}")
def forget(key: str, request: Request):
    request.app.state.engine.history.forget(key)
    return {"deleted": True}


class MemoryBody(BaseModel):
    text: str = Field(min_length=1, max_length=300)


@router.put("/api/assistant/memories/{key}")
def correct(key: str, body: MemoryBody, request: Request):
    store = request.app.state.engine.history
    item = next((m for m in store.assistant_memories() if m["key"] == key), None)
    if not item:
        raise HTTPException(404, "Preference not found")
    store.remember(key, body.text, item["source_message"])
    return {"memories": store.assistant_memories()}


@router.websocket("/ws/assistant/audio")
async def audio(ws: WebSocket):
    await ws.app.state.engine.assistant.audio(ws)


@router.websocket("/ws/assistant/browser")
async def browser(ws: WebSocket):
    await ws.app.state.engine.assistant.browser.serve(ws)
