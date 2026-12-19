"""Image generation: service, GPU handover, the generate_image tool, downloads and the API (with a fake worker)."""

import asyncio
import json
import sys
import time
from pathlib import Path

import httpx
import pytest
from fastapi.testclient import TestClient
from orqis_core.engine import Engine
from orqis_core.events import EventBus
from orqis_core.images.service import ImageBusy, ImageError, ImageRequest, ImageService
from orqis_core.inference.base_provider import ChatChunk
from orqis_core.resources.monitor import ResourceMonitor

from apps.api.main import create_app
from tests.conftest import FakeProvider
from tests.test_orchestrator import PLAN, _until, env, plan_chunks  # noqa: F401 - env is a fixture

H = {"X-Orqis-Client": "test"}
FAKE = Path(__file__).with_name("fake_image_worker.py")
PNG = b"\x89PNG\r\n\x1a\n"


def install_model(images_dir: Path, model_id: str = "sd-turbo") -> Path:
    d = images_dir / model_id
    d.mkdir(parents=True, exist_ok=True)
    (d / ".complete").write_text("{}", encoding="utf-8")
    return d


def fake_service(svc: ImageService) -> ImageService:
    svc.worker_command = [sys.executable, "-u", str(FAKE)]
    return svc


# ---- API --------------------------------------------------------------------------------------
@pytest.fixture
def client(hw_config, fake_gpu, models_config, model_dir, tmp_path):
    def factory() -> Engine:
        eng = Engine.create(monitor=ResourceMonitor(hw_config, gpu=fake_gpu), provider=FakeProvider(), directory=model_dir,
                            models_config=models_config, data=tmp_path / "data")
        fake_service(eng.images)
        return eng

    with TestClient(create_app(engine_factory=factory)) as c:
        yield c


def _wait_gallery(client, n: int = 1, **params) -> list[dict]:
    deadline = time.time() + 10
    while time.time() < deadline:
        images = client.get("/api/images/gallery", params=params).json()["images"]
        if len(images) >= n and client.get("/api/images").json()["active"] is None:
            return images
        time.sleep(0.05)
    raise AssertionError("images never appeared")


def test_status_before_models(client) -> None:
    body = client.get("/api/images").json()
    assert body["runtime"]["ready"] is True  # fake worker
    assert body["ready"] is False and body["default_model"] is None
    sd = next(m for m in body["models"] if m["id"] == "sd-turbo")
    assert sd["installed"] is False and sd["license"]
    r = client.post("/api/images/generate", json={"prompt": "a fox"}, headers=H)
    assert r.status_code == 400 and "No image model" in r.json()["detail"]


def test_generate_from_the_page(client, model_dir, tmp_path) -> None:
    install_model(model_dir / "images")
    assert client.get("/api/images").json()["ready"] is True
    r = client.post("/api/images/generate", json={"prompt": "A Red Fox!", "seed": 5, "count": 2, "steps": 9,
                                                   "width": 500}, headers=H)
    assert r.status_code == 202
    info = r.json()
    assert info["seed"] == 5 and info["steps"] == 4 and info["width"] == 512  # clamped to the model / rounded to 64
    images = _wait_gallery(client, 2)
    assert [Path(i["path"]).name for i in images] == ["a-red-fox-6.png", "a-red-fox-5.png"]  # newest first
    for i in images:
        assert Path(i["path"]).read_bytes().startswith(PNG)
        assert Path(i["path"]).parent == tmp_path / "data" / "scratch" / "images"
        assert i["source"] == "page" and i["model"] == "sd-turbo"
    assert client.get("/api/images").json()["resident"] == "sd-turbo"  # kept warm after a page job


def test_generate_into_a_project_folder(client, model_dir, tmp_path) -> None:
    install_model(model_dir / "images")
    folder = tmp_path / "proj"
    folder.mkdir()
    p = client.post("/api/projects", json={"name": "Art", "folder": str(folder)}, headers=H).json()
    client.post("/api/images/generate", json={"prompt": "logo", "seed": 1, "project_id": p["id"]}, headers=H)
    images = _wait_gallery(client, 1, project=p["id"])
    assert Path(images[0]["path"]) == folder / "images" / "logo-1.png"
    assert client.get("/api/images/gallery", params={"project": "proj_nope"}).status_code == 404


def test_delete_image(client, model_dir) -> None:
    install_model(model_dir / "images")
    client.post("/api/images/generate", json={"prompt": "a cat", "seed": 1, "count": 2}, headers=H)
    images = _wait_gallery(client, 2)
    gone, kept = images[0], images[1]
    assert client.delete(f"/api/images/gallery/{gone['id']}", headers=H).json() == {"deleted": gone["id"]}
    assert not Path(gone["path"]).exists() and Path(kept["path"]).is_file()
    assert [i["id"] for i in client.get("/api/images/gallery").json()["images"]] == [kept["id"]]
    assert client.delete(f"/api/images/gallery/{gone['id']}", headers=H).status_code == 404


def test_generate_validation(client, model_dir) -> None:
    install_model(model_dir / "images")
    assert client.post("/api/images/generate", json={"prompt": ""}, headers=H).status_code == 422
    assert client.post("/api/images/generate", json={"prompt": "x", "count": 9}, headers=H).status_code == 422
    assert client.post("/api/images/generate", json={"prompt": "x", "model": "nope"}, headers=H).status_code == 404
    assert client.post("/api/images/models/nope/download", headers=H).status_code == 404


def test_setup_and_download_routes_start_background_work(client, model_dir) -> None:
    """Both routes start asyncio tasks, so they must run on the event loop (regression: sync routes crashed)."""
    svc = client.app.state.engine.images
    ran: list[str] = []

    async def fake_setup() -> None:
        ran.append("setup")

    svc._setup = fake_setup
    assert client.post("/api/images/setup", headers=H).status_code == 202
    files = {"model_index.json": b"{}", "unet/model.onnx": b"u" * 64}

    def handler(request: httpx.Request) -> httpx.Response:
        if "/api/models/" in request.url.path:
            return httpx.Response(200, json=[{"type": "file", "path": p, "size": len(b)} for p, b in files.items()])
        return httpx.Response(200, content=files[request.url.path.split("/resolve/")[1].split("/", 1)[1]])

    svc._client_factory = lambda: httpx.AsyncClient(transport=httpx.MockTransport(handler))
    svc.config.models[0].include = []
    assert client.post("/api/images/models/sd-turbo/download", headers=H).status_code == 202
    deadline = time.time() + 5
    while time.time() < deadline and not client.get("/api/images").json()["ready"]:
        time.sleep(0.05)
    assert ran == ["setup"] and client.get("/api/images").json()["ready"] is True
    assert (model_dir / "images" / "sd-turbo" / "unet" / "model.onnx").read_bytes() == b"u" * 64


def test_delete_model(client, model_dir) -> None:
    d = install_model(model_dir / "images")
    assert client.delete("/api/images/models/sd-turbo", headers=H).status_code == 200
    assert not d.exists() and client.get("/api/images").json()["ready"] is False


# ---- service ------------------------------------------------------------------------------------
@pytest.fixture
async def svc_env(env, tmp_path):  # noqa: F811
    orch, provider, _store, bus, work = env
    svc = fake_service(ImageService(tmp_path / "data", tmp_path / "models", bus, orch.manager))
    orch.manager.before_load = svc.before_llm_load
    orch.manager.external_vram_gb = svc.resident_vram_gb
    orch.tools.images = svc
    install_model(tmp_path / "models" / "images")
    yield orch, provider, svc, bus, work
    await svc.shutdown()


async def test_tool_job_hands_the_gpu_back(svc_env) -> None:
    orch, provider, svc, bus, work = svc_env
    await orch.manager.load("small")
    provider.calls.clear()
    q = bus.subscribe()
    res = await orch.tools.execute("generate_image", {"prompt": "a fox", "file": "fox.png", "seed": 3})
    assert res.status == "ok", res.error
    assert res.files == ["fox.png"] and res.files_abs == [str(work.resolve() / "fox.png")]
    assert (work / "fox.png").read_bytes().startswith(PNG)
    # the language model made room and came back; the image model was released
    assert provider.calls == ["unload:small", "load:small"]
    assert orch.manager.registry.get("small").state == "loaded" and svc.resident is None
    types = [q.get_nowait().type for _ in range(q.qsize())]
    for t in ("image.started", "image.progress", "image.created", "image.done"):
        assert t in types, t
    # never overwrites: the same name gets a suffix
    again = await orch.tools.execute("generate_image", {"prompt": "a fox", "file": "fox.png"})
    assert again.files == ["fox-2.png"] and "already existed" in again.output["message"]
    await svc.shutdown()


async def test_tool_is_offered_only_when_ready(svc_env, tmp_path) -> None:
    orch, _, _svc, _, _ = svc_env
    names = lambda: {s["function"]["name"] for s in orch.tools.schemas()}
    assert "generate_image" in names()
    assert any(a.id == "image" for a in orch._plannable_agents())
    (tmp_path / "models" / "images" / "sd-turbo" / ".complete").unlink()
    assert "generate_image" not in names()
    assert all(a.id != "image" for a in orch._plannable_agents())
    res = await orch.tools.execute("generate_image", {"prompt": "x"})
    assert res.status == "error" and "isn't set up" in res.error


async def test_llm_load_releases_a_warm_image_model(svc_env) -> None:
    orch, _, svc, _, work = svc_env
    await svc.generate(ImageRequest(prompt="warm", seed=1), [work / "a.png"], owner="page")
    assert svc.resident == "sd-turbo" and orch.manager.vram_committed() >= svc.spec("sd-turbo").vram_gb
    await orch.manager.load("small")  # before_load frees the image model first
    assert svc.resident is None
    await svc.shutdown()


async def test_page_jobs_respect_the_gpu(svc_env) -> None:
    _, _, svc, _, work = svc_env
    svc.gpu_busy_elsewhere = lambda: True
    with pytest.raises(ImageBusy):
        await svc.generate(ImageRequest(prompt="x"), [work / "b.png"], owner="page")
    await svc.shutdown()


async def test_cancel_and_restart_after_crash(svc_env, monkeypatch) -> None:
    _, _, svc, _, work = svc_env
    monkeypatch.setenv("FAKE_IMAGE_DELAY", "0.5")
    job = asyncio.create_task(svc.generate(ImageRequest(prompt="slow", steps=4), [work / "slow.png"], owner="page"))
    await _until(lambda: svc.active is not None and svc.active.get("step", 0) >= 1)
    assert await svc.cancel()
    with pytest.raises(ImageError, match="Cancelled"):
        await job
    assert svc.active is None and not (work / "slow.png").exists()
    monkeypatch.setenv("FAKE_IMAGE_DELAY", "0")
    with pytest.raises(ImageError, match="stopped unexpectedly"):
        await svc.generate(ImageRequest(prompt="crash"), [work / "c.png"], owner="page")
    [ok] = await svc.generate(ImageRequest(prompt="fine", seed=2), [work / "d.png"], owner="page")  # a fresh worker
    assert Path(ok["path"]).is_file() and ok["seed"] == 2
    await svc.shutdown()


async def test_download_fetches_the_listed_files(tmp_path) -> None:
    files = {"model_index.json": b"{}", "unet/model.onnx": b"u" * 300, "unet/model.onnx_data": b"d" * 5000,
             "tokenizer/vocab.json": b"{}", "vae_encoder/model.onnx": b"skip me", "README.md": b"skip"}

    def handler(request: httpx.Request) -> httpx.Response:
        path = request.url.path
        if "/api/models/" in path:
            return httpx.Response(200, json=[{"type": "file", "path": p, "size": len(b)} for p, b in files.items()]
                                  + [{"type": "directory", "path": "unet"}])
        name = path.split("/resolve/")[1].split("/", 1)[1]
        return httpx.Response(200, content=files[name])

    bus = EventBus()
    q = bus.subscribe()
    svc = ImageService(tmp_path / "data", tmp_path / "models", bus, manager=None,  # type: ignore[arg-type]
                       client_factory=lambda: httpx.AsyncClient(transport=httpx.MockTransport(handler)))
    svc.config.models[0].include = ["model_index.json", "unet/", "tokenizer/"]
    st = svc.start_download("sd-turbo")
    await svc._download_tasks["sd-turbo"]
    assert st.status == "done", st.error
    d = tmp_path / "models" / "images" / "sd-turbo"
    assert (d / "unet" / "model.onnx_data").read_bytes() == files["unet/model.onnx_data"]
    assert not (d / "vae_encoder").exists() and not (d / "README.md").exists()
    assert svc.installed("sd-turbo") and json.loads((d / ".complete").read_text())["repo"]
    events = [e.data for e in (q.get_nowait() for _ in range(q.qsize())) if e.type == "images.download"]
    assert events[-1]["status"] == "done" and events[-1]["received"] == events[-1]["total"] == 5304


# ---- agents --------------------------------------------------------------------------------------
async def test_image_agent_in_a_task(svc_env) -> None:
    orch, provider, svc, _, work = svc_env
    plan = {"title": "Banner", "steps": [{"id": "a", "title": "Make the banner", "short": "Make banner", "agent": "image",
                                          "instructions": "Create banner.png showing a sunrise", "depends_on": []}]}
    provider.script = [
        plan_chunks(plan),
        [ChatChunk(tool_calls=[{"id": "t1", "name": "generate_image",
                                "arguments": {"prompt": "a sunrise over hills", "file": "banner.png", "width": 768}}])],
        [ChatChunk(content="Saved banner.png.")],
    ]
    info = await orch.start("Create a banner image banner.png")
    await _until(lambda: orch.active is None)
    wf = orch.get(info["run_id"])
    assert wf.status == "done", wf.error
    step = wf.steps[0]
    assert step.agent == "image" and step.files == ["banner.png"] and step.warning is None
    assert (work / "banner.png").read_bytes().startswith(PNG)
    await svc.shutdown()


def test_setup_checks_the_module_not_the_pinned_requirement() -> None:
    from orqis_core.tools.python_executor import import_name

    assert import_name("numpy==2.5.5") == "numpy"
    assert import_name("pandas==2.3.3") == "pandas"  # the Python sandbox's own pin hit this too
    assert import_name("onnxruntime-directml==1.24.4") == "onnxruntime"
    assert import_name("pillow") == "PIL"
    assert import_name("scikit-learn>=1.5") == "sklearn"


def test_image_mode_in_chat(client, model_dir) -> None:
    r = client.post("/api/images/chat", json={"text": "a fox"}, headers=H)
    assert r.status_code == 409 and "Images page" in r.json()["detail"]  # not set up yet
    install_model(model_dir / "images")
    with client.websocket_connect("/ws") as ws:
        ws.receive_json()  # hello
        info = client.post("/api/images/chat", json={"text": "A fox in snow", "seed": 9}, headers=H).json()
        types = []
        while "chat.done" not in types:
            e = ws.receive_json()
            types.append(e["type"])
    assert info["image"] is True and info["reason"] == "Image · SD-Turbo"
    assert types.index("chat.started") < types.index("chat.tool") < types.index("chat.done")
    conv = client.get(f"/api/conversations/{info['conversation_id']}").json()
    user, reply = conv["messages"]
    assert user["content"] == "A fox in snow" and reply["status"] == "complete"
    [call] = reply["tool_calls"]
    assert call["name"] == "generate_image" and call["status"] == "ok" and call["files"] == ["a-fox-in-snow-9.png"]
    assert Path(call["files_abs"][0]).read_bytes().startswith(PNG)
    assert "seed 9" in reply["content"]
    # the next image goes into the same conversation
    again = client.post("/api/images/chat", json={"text": "now at night", "conversation_id": info["conversation_id"]}, headers=H)
    assert again.status_code == 202
    deadline = time.time() + 10
    while time.time() < deadline and client.get(f"/api/conversations/{info['conversation_id']}").json()["messages"][-1]["status"] == "streaming":
        time.sleep(0.05)
    assert len(client.get(f"/api/conversations/{info['conversation_id']}").json()["messages"]) == 4


async def test_32bit_models_are_optimized_once(svc_env, tmp_path) -> None:
    _, _, svc, bus, work = svc_env
    d = tmp_path / "models" / "images" / "sd-turbo"  # fp16: true in the catalog
    assert svc.needs_optimizing("sd-turbo")
    q = bus.subscribe()
    await svc.generate(ImageRequest(prompt="a", seed=1), [work / "o1.png"], owner="page")
    assert (d / "optimized-by-fake").is_file() and svc.optimized("sd-turbo") and not svc.needs_optimizing("sd-turbo")
    phases = [e.data.get("phase") for e in (q.get_nowait() for _ in range(q.qsize())) if e.type == "image.progress"]
    assert "optimizing" in phases
    (d / "optimized-by-fake").unlink()
    await svc.generate(ImageRequest(prompt="b", seed=2), [work / "o2.png"], owner="page")
    assert not (d / "optimized-by-fake").exists()  # not converted twice
    xl = install_model(tmp_path / "models" / "images", "dreamshaper-xl")  # already 16-bit where it matters
    assert not svc.needs_optimizing("dreamshaper-xl")
    await svc.generate(ImageRequest(prompt="c", model="dreamshaper-xl", seed=3), [work / "o3.png"], owner="page")
    assert not (xl / "optimized-by-fake").exists()
