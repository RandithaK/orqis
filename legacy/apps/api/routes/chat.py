from __future__ import annotations

from typing import Literal

from fastapi import APIRouter, HTTPException, Request
from orqis_core.chat import Attachment, ChatBusy, ChatRequest
from orqis_core.engine import Engine
from pydantic import BaseModel, Field

router = APIRouter(prefix="/api", tags=["chat"])


def engine(request: Request) -> Engine:
    return request.app.state.engine


class AttachmentBody(BaseModel):
    name: str = Field(max_length=260)
    content: str = Field(max_length=200_000)


class ChatBody(BaseModel):
    text: str = Field(min_length=1, max_length=100_000)
    conversation_id: str | None = None
    model: str = "auto"
    thinking: bool = False
    tools: bool = True
    attachments: list[AttachmentBody] = Field(default_factory=list, max_length=10)
    project_id: str | None = None


@router.post("/chat", status_code=202)
async def chat(body: ChatBody, request: Request) -> dict:
    """Start a reply. Tokens stream over the event WebSocket as ``chat.delta``; ``chat.done`` ends it."""
    eng = engine(request)
    try:
        return await eng.chat.start(ChatRequest(
            text=body.text, conversation_id=body.conversation_id, model=body.model, thinking=body.thinking, tools=body.tools,
            attachments=[Attachment(a.name, a.content) for a in body.attachments], project_id=body.project_id,
        ))
    except ChatBusy as e:
        raise HTTPException(409, str(e)) from e
    except KeyError as e:
        raise HTTPException(404, str(e).strip("'\"")) from e
    except (ValueError, LookupError) as e:
        raise HTTPException(400, str(e)) from e


@router.post("/chat/cancel")
async def cancel(request: Request, message_id: str | None = None) -> dict:
    return {"cancelled": await engine(request).chat.cancel(message_id)}


@router.get("/chat/route")
def preview_route(text: str, request: Request) -> dict:
    """Which model 'auto' would pick for this text right now (used for the composer hint)."""
    try:
        d = engine(request).chat.route(text)
    except LookupError as e:
        raise HTTPException(400, str(e)) from e
    return {"model_id": d.model_id, "reason": d.reason, "preferred": d.preferred, "avoided_switch": d.avoided_switch}


@router.get("/conversations")
def conversations(request: Request, kind: Literal["chat", "task", "assistant"] | None = None, q: str | None = None,
                  project: str | None = None) -> dict:
    eng = engine(request)
    return {"conversations": eng.history.list(kind=kind, q=q, project=project), "active": eng.chat.active}


@router.delete("/conversations")
async def delete_all(request: Request) -> dict:
    """Clear all history. Refused while a reply or task is running, so nothing is half-saved."""
    eng = engine(request)
    if eng.chat.active or eng.orchestrator.active or eng.assistant.active:
        raise HTTPException(409, "Stop the running reply or task first")
    await eng.assistant.stop()
    eng.assistant.conversation_id = None
    return {"deleted": eng.history.delete_all()}


@router.get("/conversations/{conv_id}")
def conversation(conv_id: str, request: Request) -> dict:
    eng = engine(request)
    conv = eng.history.conversation(conv_id)
    if conv is None:
        raise HTTPException(404, "Conversation not found")
    return {**conv, "messages": eng.history.messages(conv_id), "runs": eng.history.runs_for(conv_id)}


class RenameBody(BaseModel):
    title: str = Field(min_length=1, max_length=120)


@router.patch("/conversations/{conv_id}")
def rename(conv_id: str, body: RenameBody, request: Request) -> dict:
    eng = engine(request)
    if eng.history.conversation(conv_id) is None:
        raise HTTPException(404, "Conversation not found")
    eng.history.rename(conv_id, body.title)
    return eng.history.conversation(conv_id) or {}


@router.delete("/conversations/{conv_id}")
async def delete(conv_id: str, request: Request) -> dict:
    eng = engine(request)
    active = eng.chat.active
    if eng.assistant.conversation_id == conv_id:
        await eng.assistant.stop()
        eng.assistant.conversation_id = None
    if active and active["conversation_id"] == conv_id:
        await eng.chat.cancel()
    if not eng.history.delete(conv_id):
        raise HTTPException(404, "Conversation not found")
    return {"deleted": conv_id}
