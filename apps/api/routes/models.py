from __future__ import annotations

import asyncio
import logging
import shutil
from pathlib import Path

from fastapi import APIRouter, HTTPException, Request
from orqis_core.engine import Engine
from orqis_core.inference.base_provider import ProviderError
from orqis_core.resources.memory_manager import BudgetError
from pydantic import BaseModel, Field

router = APIRouter(prefix="/api", tags=["models"])
log = logging.getLogger(__name__)


def engine(request: Request) -> Engine:
    return request.app.state.engine


def _record_or_404(eng: Engine, model_id: str):
    try:
        return eng.registry.get(model_id)
    except KeyError as e:
        raise HTTPException(404, str(e)) from e


@router.get("/runtime")
def runtime(request: Request) -> dict:
    return engine(request).runtime_info()


@router.get("/models")
async def list_models(request: Request) -> dict:
    eng = engine(request)
    await eng.manager.reconcile()
    return {
        "models": eng.models_view(),
        "runtime": eng.runtime_info(),
        "budget_gb": eng.hardware.vram_budget_gb,
        "committed_gb": eng.manager.vram_committed(),
    }


def _require_idle_assistant(eng: Engine) -> None:
    if eng.assistant.active:
        raise HTTPException(409, "An assistant turn is active; stop it before managing models.")


@router.post("/models/{model_id}/load")
async def load(model_id: str, request: Request) -> dict:
    eng = engine(request)
    _record_or_404(eng, model_id)
    _require_idle_assistant(eng)
    try:
        load_s = await eng.manager.load(model_id)
    except BudgetError as e:
        raise HTTPException(409, str(e)) from e
    except ProviderError as e:
        raise HTTPException(500, str(e)) from e
    return {"id": model_id, "load_s": load_s}


@router.post("/models/{model_id}/unload")
async def unload(model_id: str, request: Request) -> dict:
    eng = engine(request)
    _record_or_404(eng, model_id)
    _require_idle_assistant(eng)
    await eng.manager.unload(model_id)
    return {"id": model_id}


@router.post("/models/{model_id}/profile", status_code=202)
async def profile(model_id: str, request: Request) -> dict:
    """Starts profiling in the background; results arrive as a ``model.profile`` event."""
    eng = engine(request)
    _require_idle_assistant(eng)
    rec = _record_or_404(eng, model_id)
    if not rec.installed:
        raise HTTPException(409, f"{rec.spec.name} isn't downloaded yet")
    if eng.profiler.busy(model_id):
        raise HTTPException(409, "Already profiling this model")

    async def run() -> None:
        try:
            await eng.profiler.profile(model_id)
        except Exception as e:  # noqa: BLE001 - reported to the UI
            log.warning("Profiling %s failed: %s", model_id, e)
            eng.bus.publish("model.profile", {"id": model_id, "error": str(e)})

    request.app.state.background.add(task := asyncio.create_task(run()))
    task.add_done_callback(request.app.state.background.discard)
    return {"id": model_id, "status": "started"}


class ModelConfigBody(BaseModel):
    ctx: int | None = Field(None, ge=512, le=262144)
    gpu_layers: int | None = Field(None, ge=0, le=999)


@router.put("/models/{model_id}/config")
async def configure(model_id: str, body: ModelConfigBody, request: Request) -> dict:
    eng = engine(request)
    _record_or_404(eng, model_id)
    eng.registry.set_overrides(model_id, **body.model_dump())
    return eng.model_view(model_id)


@router.post("/models/{model_id}/download", status_code=202)
async def download_model(model_id: str, request: Request) -> dict:
    eng = engine(request)
    rec = _record_or_404(eng, model_id)
    if rec.installed:
        raise HTTPException(409, "Already downloaded")
    if not rec.spec.source:
        raise HTTPException(400, "This model has no download source")
    st = eng.downloads.start(model_id, rec.spec.source.url, rec.spec.file)
    eng.registry.set_state(model_id, "downloading")
    return {"key": st.key, "file": st.file}


@router.get("/catalog")
def catalog(request: Request) -> dict:
    return {"models": engine(request).catalog_view()}


@router.post("/catalog/{entry_id}/download", status_code=202)
async def download_catalog(entry_id: str, request: Request) -> dict:
    eng = engine(request)
    entry = next((c for c in eng.catalog if c.id == entry_id), None)
    if entry is None:
        raise HTTPException(404, f"Unknown catalog entry '{entry_id}'")
    if (eng.models_dir / entry.file).is_file():
        raise HTTPException(409, "Already downloaded")
    st = eng.downloads.start(f"catalog:{entry.id}", entry.source.url, entry.file)
    return {"key": st.key, "file": st.file}


@router.delete("/downloads/{key}")
async def cancel_download(key: str, request: Request) -> dict:
    eng = engine(request)
    await eng.downloads.cancel(key)
    eng.registry.refresh()
    return {"key": key}


class ImportBody(BaseModel):
    path: str


@router.post("/models/import")
async def import_model(body: ImportBody, request: Request) -> dict:
    """Copy a local GGUF file into models/ and register it."""
    eng = engine(request)
    src = Path(body.path)
    if src.suffix.lower() != ".gguf" or not src.is_file():
        raise HTTPException(400, "Choose an existing .gguf file")
    dest = eng.models_dir / src.name
    if dest.exists():
        raise HTTPException(409, f"{src.name} is already in the models folder")
    eng.bus.publish("model.import", {"file": src.name, "status": "copying"})
    await asyncio.to_thread(shutil.copy2, src, dest)
    eng.registry.refresh()
    rec = eng.registry.find_by_file(src.name)
    eng.bus.publish("model.import", {"file": src.name, "status": "done", "id": rec.id if rec else None})
    return eng.model_view(rec.id) if rec else {}


@router.get("/storage")
def storage(request: Request) -> dict:
    return engine(request).storage_view()
