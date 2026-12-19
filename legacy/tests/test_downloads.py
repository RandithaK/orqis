import asyncio

import httpx
import pytest
from orqis_core.models.downloads import DownloadManager

PAYLOAD = bytes(range(256)) * 4096  # 1 MiB


def server(requests: list[httpx.Request]) -> httpx.MockTransport:
    def handler(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        rng = request.headers.get("range")
        if rng:
            start = int(rng.split("=")[1].rstrip("-"))
            body = PAYLOAD[start:]
            return httpx.Response(206, content=body, headers={"content-length": str(len(body))})
        return httpx.Response(200, content=PAYLOAD, headers={"content-length": str(len(PAYLOAD))})

    return httpx.MockTransport(handler)


async def _wait(mgr: DownloadManager, key: str) -> None:
    while mgr.is_running(key):
        await asyncio.sleep(0.01)


async def test_download_and_resume(tmp_path) -> None:
    reqs: list[httpx.Request] = []
    finished = []
    mgr = DownloadManager(tmp_path, client_factory=lambda: httpx.AsyncClient(transport=server(reqs)), on_finish=finished.append)
    (tmp_path / "m.gguf.part").write_bytes(PAYLOAD[:1000])  # left over from an interrupted download
    mgr.start("m", "https://example.test/m.gguf", "m.gguf")
    await _wait(mgr, "m")
    assert (tmp_path / "m.gguf").read_bytes() == PAYLOAD
    assert not (tmp_path / "m.gguf.part").exists()
    assert reqs[0].headers["range"] == "bytes=1000-"
    assert finished[0].status == "done" and finished[0].received == len(PAYLOAD)


@pytest.mark.parametrize("bad", ["../x.gguf", "a/b.gguf", ".hidden"])
async def test_rejects_path_traversal(tmp_path, bad) -> None:
    with pytest.raises(ValueError):
        DownloadManager(tmp_path).start("k", "https://example.test/x", bad)


async def test_http_error_is_reported(tmp_path) -> None:
    finished = []
    transport = httpx.MockTransport(lambda r: httpx.Response(404))
    mgr = DownloadManager(tmp_path, client_factory=lambda: httpx.AsyncClient(transport=transport), on_finish=finished.append)
    mgr.start("m", "https://example.test/m.gguf", "m.gguf")
    await _wait(mgr, "m")
    assert finished[0].status == "error" and "404" in finished[0].error
