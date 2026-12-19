"""Chat: route, make the model resident, stream the reply (using tools when needed), persist it.

Events (all carry ``conversation_id`` and ``message_id``):
- ``chat.started``  model chosen (+ reason), message placeholder created
- ``chat.status``   e.g. switching models: which ones were unloaded to make room
- ``chat.delta``    batched content / reasoning text
- ``chat.tool``     a tool call started or finished (approval prompts arrive as ``approval.requested``)
- ``chat.done``     final status (complete | cancelled | error) and stats
"""

from __future__ import annotations

import asyncio
import contextlib
import logging
import time
from dataclasses import dataclass, field
from typing import Any

from orqis_core.agents.base_agent import run_agent_loop
from orqis_core.context.context_manager import project_note
from orqis_core.events import EventBus
from orqis_core.history.store import ConversationStore
from orqis_core.inference.base_provider import ChatParams, ProviderError
from orqis_core.resources.memory_manager import ModelManager
from orqis_core.routing.base_router import RouteDecision
from orqis_core.routing.chat_router import route_chat
from orqis_core.tools.registry import ToolRunner

log = logging.getLogger(__name__)

SYSTEM_PROMPT = (
    "You are Orqis, a helpful AI assistant. You run locally on this computer, so the conversation stays private "
    "and model inference stays on this computer. Tools may access the internet when you request it. "
    "Answer clearly and concisely, and use Markdown for structure, tables and code."
)
CHARS_PER_TOKEN = 3.5  # rough estimate for trimming history; milestone 5 uses the real tokenizer
FLUSH_EVERY_S = 0.05
MAX_ATTACHMENT_CHARS = 60_000


class ChatBusy(RuntimeError):
    pass


@dataclass
class Attachment:
    name: str
    content: str


@dataclass
class ChatRequest:
    text: str
    conversation_id: str | None = None
    model: str = "auto"
    thinking: bool = False
    tools: bool = True
    attachments: list[Attachment] = field(default_factory=list)
    project_id: str | None = None


def user_content(text: str, attachments: list[dict[str, Any]] | None) -> str:
    """What the model sees for a user turn: the message plus attached file contents."""
    if not attachments:
        return text
    blocks = [f"<file name=\"{a['name']}\">\n{a['content']}\n</file>" for a in attachments]
    return "\n\n".join([*blocks, text])


class ChatService:
    def __init__(self, manager: ModelManager, store: ConversationStore, bus: EventBus, tools: ToolRunner | None = None) -> None:
        self.manager = manager
        self.store = store
        self.bus = bus
        self.tools = tools
        self._task: asyncio.Task[None] | None = None
        self._active: dict[str, str] | None = None
        self.gpu_busy_elsewhere = lambda: False  # set by the engine: a workflow run is using the GPU

    @property
    def active(self) -> dict[str, str] | None:
        return self._active if self._task and not self._task.done() else None

    # ---- routing -------------------------------------------------------------------------
    def route(self, text: str, tools: bool = False) -> RouteDecision:
        installed = {r.id for r in self.manager.registry.list() if r.installed and r.state != "error"}
        loaded = {r.id for r in self.manager.registry.list() if r.state == "loaded"}
        return route_chat(text, installed, loaded, tools=tools)

    # ---- lifecycle -----------------------------------------------------------------------
    async def start(self, req: ChatRequest) -> dict[str, Any]:
        if self.active:
            raise ChatBusy("A reply is already being generated. Stop it or wait for it to finish.")
        if self.gpu_busy_elsewhere():
            raise ChatBusy("A multi-agent task is running. Stop it or wait for it to finish.")
        text = req.text.strip()
        if not text:
            raise ValueError("Message is empty")
        conv = self.store.conversation(req.conversation_id) if req.conversation_id else None
        if req.conversation_id and conv is None:
            raise KeyError(f"Unknown conversation '{req.conversation_id}'")
        if conv is None and req.project_id and self.store.project(req.project_id) is None:
            raise KeyError(f"Unknown project '{req.project_id}'")
        if conv is None:
            conv = self.store.create_conversation(text.splitlines()[0][:80], project=req.project_id)

        use_tools = req.tools and self.tools is not None and bool(self.tools.schemas())
        if req.model == "auto":
            decision = self.route(text, tools=use_tools)
        else:
            rec = self.manager.registry.get(req.model)  # KeyError for unknown ids
            if not rec.installed:
                raise ValueError(f"{rec.spec.name} isn't downloaded")
            decision = RouteDecision(req.model, "chosen manually")

        attachments = [{"name": a.name, "content": a.content[:MAX_ATTACHMENT_CHARS]} for a in req.attachments]
        user = self.store.add_message(conv["id"], "user", text, attachments=attachments or None)
        reply = self.store.add_message(conv["id"], "assistant", "", model_id=decision.model_id,
                                       route_reason=decision.reason, status="streaming")
        info = {
            "conversation_id": conv["id"],
            "conversation_title": conv["title"],
            "user_message_id": user["id"],
            "user_text": text,
            "attachments": [a["name"] for a in attachments],
            "message_id": reply["id"],
            "model_id": decision.model_id,
            "reason": decision.reason,
            "preferred": decision.preferred,
            "avoided_switch": decision.avoided_switch,
            "thinking": req.thinking,
            "tools": use_tools,
            "project_id": conv.get("project"),
        }
        self.bus.publish("chat.started", info)
        self._active = {"conversation_id": conv["id"], "message_id": reply["id"]}
        self._task = asyncio.get_running_loop().create_task(
            self._run(conv["id"], reply["id"], decision.model_id, req.thinking, use_tools, conv.get("project")),
            name=f"chat-{reply['id']}")
        return info

    async def cancel(self, message_id: str | None = None) -> bool:
        active = self.active
        if not active or (message_id and active["message_id"] != message_id) or not self._task:
            return False
        self._task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await self._task
        return True

    async def shutdown(self) -> None:
        await self.cancel()

    # ---- generation ----------------------------------------------------------------------
    async def _make_resident(self, model_id: str, ids: dict[str, str]) -> None:
        mgr = self.manager
        rec = mgr.registry.get(model_id)
        if rec.state == "loaded" and mgr.provider.is_loaded(model_id):
            return
        need, _ = mgr.vram_needed(rec)
        budget = mgr.hardware.vram_budget_gb
        evicted: list[str] = []
        # Unload the largest resident models until the chosen one fits.
        for other in sorted(mgr.loaded_ids(), key=lambda m: mgr.vram_needed(mgr.registry.get(m))[0], reverse=True):
            if other == model_id or mgr.vram_committed(exclude=model_id) + need <= budget:
                continue
            evicted.append(other)
            await mgr.unload(other)
        self.bus.publish("chat.status", {**ids, "status": "loading", "model_id": model_id, "evicted": evicted})
        await mgr.load(model_id)

    def _history(self, conv_id: str, reply_id: str, ctx: int, max_tokens: int, system: str) -> list[dict[str, Any]]:
        """System prompt + the most recent turns that fit the context window."""
        budget_chars = int((ctx - max_tokens) * CHARS_PER_TOKEN * 0.9) - len(system)
        turns: list[dict[str, Any]] = []
        for m in reversed(self.store.messages(conv_id)):
            if m["id"] == reply_id or m["status"] == "error" or (m["role"] == "assistant" and not m["content"]):
                continue
            content = user_content(m["content"], m.get("attachments")) if m["role"] == "user" else m["content"]
            if m["role"] == "assistant" and m.get("tool_calls"):
                notes = [f"- {t['title']}: {t['status']}" + (f" -> {str(t.get('preview') or '')[:600]}" if t.get("preview") else "")
                         for t in m["tool_calls"]]
                content = "[Tool results from this turn]\n" + "\n".join(notes) + "\n\n" + content
            if turns and budget_chars - len(content) < 0:
                break
            budget_chars -= len(content)
            turns.append({"role": m["role"], "content": content})
        return [{"role": "system", "content": system}, *reversed(turns)]

    async def _run(self, conv_id: str, msg_id: str, model_id: str, thinking: bool, use_tools: bool,
                   project_id: str | None = None) -> None:
        ids = {"conversation_id": conv_id, "message_id": msg_id}
        content: list[str] = []
        reasoning: list[str] = []
        pending_c: list[str] = []
        pending_r: list[str] = []
        tool_log: list[dict[str, Any]] = []
        last_flush = time.monotonic()
        stats: dict[str, Any] = {}
        started = time.perf_counter()

        def flush() -> None:
            nonlocal last_flush
            if pending_c or pending_r:
                self.bus.publish("chat.delta", {**ids, "content": "".join(pending_c), "reasoning": "".join(pending_r)})
                pending_c.clear()
                pending_r.clear()
            last_flush = time.monotonic()

        def on_text(text: str, thought: str) -> None:
            content.append(text)
            reasoning.append(thought)
            pending_c.append(text)
            pending_r.append(thought)
            if time.monotonic() - last_flush >= FLUSH_EVERY_S:
                flush()

        def on_tool(entry: dict[str, Any]) -> None:
            flush()
            i = next((k for k, t in enumerate(tool_log) if t["id"] == entry["id"]), None)
            if i is None:
                tool_log.append(entry)
            else:
                tool_log[i] = entry
            self.bus.publish("chat.tool", {**ids, "call": entry})

        def finish(status: str, error: str | None = None) -> None:
            flush()
            self.store.update_message(msg_id, content="".join(content).strip(), reasoning="".join(reasoning), status=status,
                                      error=error, stats=stats or None, tool_calls=tool_log or None)
            self.bus.publish("chat.done", {**ids, "status": status, "error": error, "stats": stats, "model_id": model_id})

        try:
            switch_started = time.perf_counter()
            await self._make_resident(model_id, ids)
            switch_s = time.perf_counter() - switch_started
            rec = self.manager.registry.get(model_id)
            max_tokens = 4096 if thinking else 2048
            tools = self.tools if use_tools else None
            project = self.store.project(project_id) if project_id else None
            if self.tools is not None:
                self.tools.focus = project.get("folder") if project else None
            note = project_note(project)
            system = SYSTEM_PROMPT + ("\n\n" + note if note else "") + ("\n\n" + tools.system_note() if tools else "")
            temperature = 0.6 if thinking else (0.4 if tools else 0.7)  # tool calls need steadier output
            params = ChatParams(max_tokens=max_tokens, temperature=temperature, top_p=0.95 if thinking else 0.8,
                                thinking=thinking, tools=tools.schemas() if tools else None)
            messages = self._history(conv_id, msg_id, rec.ctx, max_tokens, system)
            result = await run_agent_loop(
                self.manager.provider, model_id, messages, params, tools, context=ids, on_text=on_text, on_tool=on_tool,
                max_rounds=tools.settings.limits.max_tool_steps if tools else 0,
            )
            stats = {**result.stats, "switch_s": round(switch_s, 2), "thinking": thinking,
                     "total_s": round(time.perf_counter() - started, 2)}
            finish("complete")
        except asyncio.CancelledError:
            finish("cancelled")
        except (ProviderError, KeyError, OSError) as e:
            log.warning("Chat generation failed: %s", e)
            finish("error", str(e))
        except Exception as e:
            log.exception("Unexpected chat failure")
            finish("error", f"Unexpected error: {e}")
        finally:
            self._active = None
            if self.tools is not None:
                self.tools.focus = None
