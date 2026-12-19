"""Local image generation: runtime setup, model downloads, generating and the gallery."""

from __future__ import annotations

import asyncio
import logging
import time
from pathlib import Path
from typing import Any

from fastapi import APIRouter, HTTPException, Request
from orqis_core.engine import Engine
from orqis_core.images.service import ImageBusy, ImageError, ImageRequest, slugify, unique_path
from orqis_core.tools.filesystem import ToolError
from pydantic import BaseModel, Field

router = APIRouter(prefix="/api/images", tags=["images"])
log = logging.getLogger(__name__)


def engine(request: Request) -> Engine:
    return request.app.state.engine


@router.get("")
def status(request: Request) -> dict:
    return engine(request).images.view()


@router.post("/setup", status_code=202)
async def setup(request: Request) -> dict:
    """Install the image runtime (ONNX Runtime + DirectML) in .orqis/image-venv; progress arrives as images.setup events."""
    eng = engine(request)
    eng.images.start_setup()
    return eng.images.view()


def _spec_or_404(eng: Engine, model_id: str) -> None:
    try:
        eng.images.spec(model_id)
    except KeyError as e:
        raise HTTPException(404, f"Unknown image model '{model_id}'") from e


@router.post("/models/{model_id}/download", status_code=202)
async def download(model_id: str, request: Request) -> dict:
    eng = engine(request)
    _spec_or_404(eng, model_id)
    eng.images.start_download(model_id)
    return eng.images.view()


@router.delete("/models/{model_id}/download")
async def cancel_download(model_id: str, request: Request) -> dict:
    eng = engine(request)
    _spec_or_404(eng, model_id)
    return {"cancelled": await eng.images.cancel_download(model_id)}


@router.delete("/models/{model_id}")
async def delete_model(model_id: str, request: Request) -> dict:
    eng = engine(request)
    _spec_or_404(eng, model_id)
    try:
        await eng.images.delete_model(model_id)
    except ImageBusy as e:
        raise HTTPException(409, str(e)) from e
    return eng.images.view()


class GenerateBody(BaseModel):
    prompt: str = Field(min_length=1, max_length=1000)
    model: str | None = None
    negative_prompt: str = Field("", max_length=1000)
    width: int | None = Field(None, ge=256, le=1536)
    height: int | None = Field(None, ge=256, le=1536)
    steps: int | None = Field(None, ge=1, le=50)
    guidance: float | None = Field(None, ge=0, le=20)
    seed: int | None = Field(None, ge=0, le=2**31 - 1)
    count: int = Field(1, ge=1, le=4)
    project_id: str | None = None


def _output_dir(eng: Engine, project_id: str | None) -> tuple[Path, str | None]:
    """The project's folder when it has one Orqis may write to, else Orqis's scratch folder."""
    sub = eng.images.config.output_folder
    if project_id:
        project = eng.history.project(project_id)
        if project is None:
            raise HTTPException(404, "Project not found")
        folder = project.get("folder")
        if folder and Path(folder).is_dir():
            try:
                return eng.tools.guard().resolve(str(Path(folder) / sub), write=True), folder
            except ToolError:
                pass  # connected read-only: fall back to the scratch folder
    return eng.tools.scratch / sub, None


@router.post("/generate", status_code=202)
async def generate(body: GenerateBody, request: Request) -> dict:
    """Start generating; progress arrives as image.progress events, each picture as image.created, then image.done."""
    eng = engine(request)
    svc = eng.images
    if not svc.runtime_ready():
        raise HTTPException(409, "Image generation isn't set up yet")
    if svc.gpu_busy_elsewhere():
        raise HTTPException(409, "A chat reply, agent task or assistant turn is using the GPU. Wait for it to finish or stop it first.")
    if svc.active:
        raise HTTPException(409, "Another image is being generated")
    req = ImageRequest(prompt=body.prompt, model=body.model, negative_prompt=body.negative_prompt, width=body.width,
                       height=body.height, steps=body.steps, guidance=body.guidance, seed=body.seed)
    try:
        spec, params = svc.resolve_request(req)
    except KeyError as e:
        raise HTTPException(404, str(e).strip("'\"")) from e
    except (ImageError, ValueError) as e:
        raise HTTPException(400, str(e)) from e
    req.model, req.seed = spec.id, params["seed"]
    out_dir, folder = _output_dir(eng, body.project_id)
    out_dir.mkdir(parents=True, exist_ok=True)
    stem = slugify(params["prompt"])
    outputs: list[Path] = []
    for i in range(body.count):
        p = unique_path(out_dir / f"{stem}-{params['seed'] + i}.png")
        outputs.append(p)
        p.touch()  # reserve the name; the worker replaces it atomically
    extra: dict[str, Any] = {"project_id": body.project_id, "folder": folder}

    async def run() -> None:
        try:
            await svc.generate(req, outputs, owner="page", extra=extra)
        except ImageError as e:
            log.info("Image generation stopped: %s", e)
        finally:
            for p in outputs:  # remove reserved names that never got an image
                if p.is_file() and p.stat().st_size == 0:
                    p.unlink(missing_ok=True)

    request.app.state.background.add(task := asyncio.create_task(run()))
    task.add_done_callback(request.app.state.background.discard)
    return {"model": spec.id, "seed": params["seed"], "count": body.count, "outputs": [str(p) for p in outputs],
            "steps": params["steps"], "width": params["width"], "height": params["height"]}


class ChatImageBody(BaseModel):
    text: str = Field(min_length=1, max_length=1000)
    conversation_id: str | None = None
    project_id: str | None = None
    model: str | None = None
    width: int | None = Field(None, ge=256, le=1536)
    height: int | None = Field(None, ge=256, le=1536)
    steps: int | None = Field(None, ge=1, le=50)
    seed: int | None = Field(None, ge=0, le=2**31 - 1)


@router.post("/chat", status_code=202)
async def chat_image(body: ChatImageBody, request: Request) -> dict:
    """Image mode in the Workspace: the prompt goes straight to the image model and the picture is saved in the
    conversation, as a reply with a generate_image call. Progress arrives as the usual chat.started, chat.tool and
    chat.done events, so the chat thread and History show it like any other turn."""
    eng = engine(request)
    svc = eng.images
    if not svc.ready():
        raise HTTPException(409, "Image generation isn't set up yet. Set it up on the Images page.")
    if svc.gpu_busy_elsewhere():
        raise HTTPException(409, "A chat reply, agent task or assistant turn is using the GPU. Wait for it to finish or stop it first.")
    if svc.active:
        raise HTTPException(409, "Another image is being generated")
    req = ImageRequest(prompt=body.text, model=body.model, width=body.width, height=body.height, steps=body.steps, seed=body.seed)
    try:
        spec, params = svc.resolve_request(req)
    except KeyError as e:
        raise HTTPException(404, str(e).strip("'\"")) from e
    except (ImageError, ValueError) as e:
        raise HTTPException(400, str(e)) from e
    req.model, req.seed = spec.id, params["seed"]

    conv = eng.history.conversation(body.conversation_id) if body.conversation_id else None
    if body.conversation_id and conv is None:
        raise HTTPException(404, "Conversation not found")
    if conv is None:
        if body.project_id and eng.history.project(body.project_id) is None:
            raise HTTPException(404, "Project not found")
        conv = eng.history.create_conversation(body.text.splitlines()[0][:80], project=body.project_id)
    out_dir, folder = _output_dir(eng, conv.get("project"))
    out_dir.mkdir(parents=True, exist_ok=True)
    path = unique_path(out_dir / f"{slugify(params['prompt'])}-{params['seed']}.png")
    path.touch()  # reserve the name; the worker replaces it atomically

    user = eng.history.add_message(conv["id"], "user", body.text)
    reason = f"Image · {spec.name}"
    reply = eng.history.add_message(conv["id"], "assistant", "", route_reason=reason, status="streaming")
    ids = {"conversation_id": conv["id"], "message_id": reply["id"]}
    info = {**ids, "conversation_title": conv["title"], "user_message_id": user["id"], "user_text": body.text, "attachments": [],
            "model_id": None, "reason": reason, "thinking": False, "tools": False, "project_id": conv.get("project"), "image": True}
    eng.bus.publish("chat.started", info)
    call: dict[str, Any] = {"id": f"img_{reply['id'][-8:]}", "name": "generate_image", "title": f"Generate image: {params['prompt'][:80]}",
                            "args": {"prompt": params["prompt"], "width": params["width"], "height": params["height"],
                                     "steps": params["steps"], "seed": params["seed"]},
                            "status": "running"}
    eng.bus.publish("chat.tool", {**ids, "call": call})
    started = time.perf_counter()

    async def run() -> None:
        status, error, content, stats = "complete", None, "", None
        try:
            [img] = await svc.generate(req, [path], owner="page",
                                       extra={"project_id": conv.get("project"), "folder": folder, "conversation_id": conv["id"]})
            secs = time.perf_counter() - started
            call.update(status="ok", files=[path.name], files_abs=[str(path)], duration_ms=int(secs * 1000),
                        preview=f"{img['width']}×{img['height']}, seed {img['seed']}")
            content = (f"Created with {spec.name} · {img['width']}×{img['height']} · {img['steps']} step"
                       f"{'' if img['steps'] == 1 else 's'} · seed {img['seed']} · saved as `{path.name}`")
            stats = {"total_s": round(secs, 2), "generate_s": img.get("generate_s"), "load_s": img.get("load_s")}
        except ImageError as e:
            status = "cancelled" if str(e) == "Cancelled" else "error"
            error = None if status == "cancelled" else str(e)
            call.update(status="error", error=str(e))
        finally:
            if path.is_file() and path.stat().st_size == 0:
                path.unlink(missing_ok=True)
            eng.history.update_message(reply["id"], content=content, status=status, error=error, tool_calls=[call], stats=stats)
            eng.bus.publish("chat.tool", {**ids, "call": call})
            eng.bus.publish("chat.done", {**ids, "status": status, "error": error, "stats": stats or {}, "model_id": None})

    request.app.state.background.add(task := asyncio.create_task(run()))
    task.add_done_callback(request.app.state.background.discard)
    return info


@router.post("/cancel")
async def cancel(request: Request) -> dict:
    return {"cancelled": await engine(request).images.cancel()}


@router.get("/gallery")
def gallery(request: Request, project: str | None = None, limit: int = 200) -> dict:
    eng = engine(request)
    folder = None
    if project:
        p = eng.history.project(project)
        if p is None:
            raise HTTPException(404, "Project not found")
        folder = p.get("folder")
        if not folder:
            return {"images": [e for e in eng.images.gallery(limit=limit) if e.get("project_id") == project]}
    return {"images": eng.images.gallery(folder, limit=max(1, min(limit, 500)))}


@router.delete("/gallery/{image_id}")
def delete_image(image_id: str, request: Request) -> dict:
    if not engine(request).images.delete_image(image_id):
        raise HTTPException(404, "Image not found")
    return {"deleted": image_id}
