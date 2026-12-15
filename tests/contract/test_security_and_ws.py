"""Black-box contract tests for HTTP security middleware and the 3 WebSocket routes."""

from __future__ import annotations

import hashlib
import json
import time
from typing import Any

import httpx
import pytest
from websockets.exceptions import ConnectionClosed, InvalidStatus
from websockets.sync.client import connect as ws_connect

from tests.contract.conftest import OrqisServer

ALLOWED_ORIGINS = [
    "http://localhost:5173",
    "http://127.0.0.1:5173",
    "null",
    "file://",
]
EXT_ORIGIN_A = "chrome-extension://" + "a" * 32
EXT_ORIGIN_B = "chrome-extension://" + "b" * 32


def _assert_ws_rejected(url: str, *, origin: str | None = None, first_msg: dict[str, Any] | None = None) -> None:
    """Assert that a WebSocket handshake or post-accept auth frame is rejected (HTTP 403 or WS 1008)."""
    kwargs: dict[str, Any] = {"open_timeout": 5}
    if origin is not None:
        kwargs["origin"] = origin
    try:
        with ws_connect(url, **kwargs) as ws:
            if first_msg is not None:
                ws.send(json.dumps(first_msg))
            ws.recv(timeout=5)
            pytest.fail(f"Expected WebSocket rejection for {url} (origin={origin!r}), but received a message")
    except InvalidStatus as exc:
        assert exc.response.status_code in (400, 403), f"Unexpected HTTP rejection status {exc.response.status_code}"
    except ConnectionClosed as exc:
        assert exc.rcvd is not None and exc.rcvd.code == 1008, f"Expected close 1008, got {exc.rcvd!r}"


# ---- RequireClientHeader & CORS -----------------------------------------------------------------


def test_safe_methods_do_not_require_client_header(server: OrqisServer) -> None:
    with server.client(with_header=False) as client:
        assert client.get("/api/health").status_code == 200
        assert client.get("/api/system").status_code == 200
        opts = client.options(
            "/api/chat",
            headers={
                "Origin": "http://localhost:5173",
                "Access-Control-Request-Method": "POST",
                "Access-Control-Request-Headers": "Content-Type, X-Orqis-Client",
            },
        )
        assert opts.status_code == 200


@pytest.mark.parametrize(
    "method,path,body",
    [
        ("POST", "/api/models/small/load", None),
        ("PUT", "/api/settings", {"threads": 4}),
        ("PATCH", "/api/conversations/conv_missing", {"title": "New"}),
        ("DELETE", "/api/conversations/conv_missing", None),
        ("POST", "/api/assistant/browser/pair", None),
    ],
)
def test_unsafe_methods_require_non_empty_client_header(
    server: OrqisServer, method: str, path: str, body: dict[str, Any] | None
) -> None:
    with server.client(with_header=False) as client:
        r_missing = client.request(method, path, json=body)
        assert r_missing.status_code == 403
        assert r_missing.json() == {"detail": "Missing X-Orqis-Client header"}

        r_empty = client.request(method, path, json=body, headers={"X-Orqis-Client": ""})
        assert r_empty.status_code == 403
        assert r_empty.json() == {"detail": "Missing X-Orqis-Client header"}


@pytest.mark.parametrize("origin", ALLOWED_ORIGINS)
def test_cors_allows_desktop_origins_and_preflight(server: OrqisServer, origin: str) -> None:
    with server.client(with_header=False) as client:
        get_resp = client.get("/api/health", headers={"Origin": origin})
        assert get_resp.status_code == 200
        assert get_resp.headers.get("access-control-allow-origin") == origin

        preflight = client.options(
            "/api/chat",
            headers={
                "Origin": origin,
                "Access-Control-Request-Method": "POST",
                "Access-Control-Request-Headers": "Content-Type, X-Orqis-Client",
            },
        )
        assert preflight.status_code == 200
        assert preflight.headers.get("access-control-allow-origin") == origin
        raw_allow = preflight.headers.get("access-control-allow-headers", "")
        allow_headers = {h.strip().lower() for h in raw_allow.split(",")}
        assert {"content-type", "x-orqis-client"} <= allow_headers


def test_cors_rejects_foreign_origin(server: OrqisServer) -> None:
    with server.client(with_header=False) as client:
        get_resp = client.get("/api/health", headers={"Origin": "https://evil.example"})
        assert get_resp.status_code == 200
        assert "access-control-allow-origin" not in get_resp.headers

        preflight = client.options(
            "/api/chat",
            headers={
                "Origin": "https://evil.example",
                "Access-Control-Request-Method": "POST",
                "Access-Control-Request-Headers": "X-Orqis-Client",
            },
        )
        assert preflight.status_code == 400
        assert "access-control-allow-origin" not in preflight.headers


# ---- /ws event stream ---------------------------------------------------------------------------


def test_ws_rejects_foreign_origin(server: OrqisServer) -> None:
    _assert_ws_rejected(server.ws_url("/ws"), origin="https://evil.example")


@pytest.mark.parametrize("origin", [None, *ALLOWED_ORIGINS])
def test_ws_allows_trusted_origins_and_sends_hello_snapshot(server: OrqisServer, origin: str | None) -> None:
    kwargs: dict[str, Any] = {"open_timeout": 5}
    if origin is not None:
        kwargs["origin"] = origin
    with ws_connect(server.ws_url("/ws"), **kwargs) as ws:
        hello = json.loads(ws.recv(timeout=5))
        assert hello["type"] == "hello"
        data = hello["data"]
        assert isinstance(data["version"], str) and data["version"]
        assert "system" in data and "budgets" in data["system"]
        assert data["system"]["gpu"]["name"] == "Fake RTX"
        assert isinstance(data["history"], list)

        sample = json.loads(ws.recv(timeout=5))
        assert sample["type"] == "resources.sample"
        assert "ts" in sample and sample["data"]["gpu_util_percent"] == 42.0


# ---- /ws/assistant/audio ------------------------------------------------------------------------


def test_audio_ws_rejects_foreign_origin_and_bad_token(server: OrqisServer) -> None:
    _assert_ws_rejected(server.ws_url("/ws/assistant/audio"), origin="https://evil.example")
    _assert_ws_rejected(server.ws_url("/ws/assistant/audio"), first_msg={"token": "invalid-token"})


def test_audio_ws_handshake_frame_bounds_and_duplicate_socket(server: OrqisServer, api_client: httpx.Client) -> None:
    # Start a voice test session.
    started = api_client.post("/api/assistant/start", json={"voice": True, "test_only": True})
    assert started.status_code == 200
    payload = started.json()
    token = payload["audio_token"]
    session_id = payload["session_id"]

    with ws_connect(server.ws_url("/ws/assistant/audio"), open_timeout=5) as ws:
        ws.send(json.dumps({"token": token, "input_label": "Contract Mic"}))
        ready = json.loads(ws.recv(timeout=5))
        assert ready == {"type": "ready", "session_id": session_id}

        # Duplicate active audio connection must be rejected with 1008.
        _assert_ws_rejected(server.ws_url("/ws/assistant/audio"), first_msg={"token": token})

        # Send valid 16 kHz mono PCM16 frame (3200 bytes <= 6400, even length).
        ws.send(b"\x00\x10" * 1600)
        deadline = time.monotonic() + 5.0
        mic: dict[str, Any] = {}
        while time.monotonic() < deadline:
            mic = api_client.get("/api/assistant/status").json()["microphone"]
            if mic.get("connected") and mic.get("last_frame_at"):
                break
            time.sleep(0.05)
        assert mic["connected"] is True
        assert mic["label"] == "Contract Mic"
        assert mic["last_sound_at"] > 0

        # Control text frames should be accepted without breaking the connection.
        ws.send(json.dumps({"type": "mute", "value": True}))
        ws.send(json.dumps({"type": "mute", "value": False}))
        ws.send(json.dumps({"type": "played", "audio_id": "none"}))

        # Frame > 6400 bytes must close the audio WebSocket and end the session.
        ws.send(b"\x00" * 6402)
        with pytest.raises(ConnectionClosed):
            for _ in range(10):
                ws.recv(timeout=5)

    deadline = time.monotonic() + 5.0
    while time.monotonic() < deadline:
        st = api_client.get("/api/assistant/status").json()
        if st["state"] == "off" and not st["microphone"]["connected"]:
            break
        time.sleep(0.05)
    assert st["state"] == "off"

    # Odd-length PCM16 frame must also close the socket and end the session.
    started2 = api_client.post("/api/assistant/start", json={"voice": True, "test_only": True}).json()
    with ws_connect(server.ws_url("/ws/assistant/audio"), open_timeout=5) as ws2:
        ws2.send(json.dumps({"token": started2["audio_token"]}))
        assert json.loads(ws2.recv(timeout=5))["type"] == "ready"
        ws2.send(b"\x01\x02\x03")
        with pytest.raises(ConnectionClosed):
            for _ in range(10):
                ws2.recv(timeout=5)


# ---- /ws/assistant/browser ----------------------------------------------------------------------


@pytest.mark.parametrize(
    "bad_origin",
    [
        None,
        "https://example.com",
        "http://localhost:5173",
        "chrome-extension://short",
        "chrome-extension://" + "q" * 32,  # outside [a-p]
        "chrome-extension://" + "a" * 31,  # wrong length
        "chrome-extension://" + "a" * 33,  # wrong length
    ],
)
def test_browser_ws_enforces_extension_origin_regex(server: OrqisServer, bad_origin: str | None) -> None:
    _assert_ws_rejected(server.ws_url("/ws/assistant/browser"), origin=bad_origin)


def test_browser_pairing_persistence_and_sha256_reconnect(server: OrqisServer, api_client: httpx.Client) -> None:
    pair = api_client.post("/api/assistant/browser/pair").json()
    code = pair["code"]
    assert len(code) == 6 and code.isdigit()
    assert pair["expires_in"] == 120

    wrong_code = f"{(int(code) + 1) % 1_000_000:06d}"
    _assert_ws_rejected(
        server.ws_url("/ws/assistant/browser"),
        origin=EXT_ORIGIN_A,
        first_msg={"code": wrong_code, "name": "Bad"},
    )

    with ws_connect(server.ws_url("/ws/assistant/browser"), origin=EXT_ORIGIN_A, open_timeout=5) as ws:
        ws.send(json.dumps({"code": code, "name": "Contract Chrome"}))
        connected = json.loads(ws.recv(timeout=5))
        assert connected["type"] == "connected"
        token = connected["token"]
        assert isinstance(token, str) and len(token) >= 16

        st = api_client.get("/api/assistant/status").json()["browser"]
        assert st == {"connected": True, "paired": True, "name": "Contract Chrome"}

    # Verify assistant-browser.json persistence and SHA-256 digest.
    browser_file = server.data_dir / "assistant-browser.json"
    assert browser_file.is_file()
    persisted = json.loads(browser_file.read_text(encoding="utf-8"))
    assert persisted["origin"] == EXT_ORIGIN_A
    assert persisted["name"] == "Contract Chrome"
    assert persisted["digest"] == hashlib.sha256(token.encode("utf-8")).hexdigest()

    # Reconnect with valid token and matching origin.
    with ws_connect(server.ws_url("/ws/assistant/browser"), origin=EXT_ORIGIN_A, open_timeout=5) as ws:
        ws.send(json.dumps({"token": token}))
        reconnect = json.loads(ws.recv(timeout=5))
        assert reconnect == {"type": "connected", "token": token}

    # Same token from a different extension ID must be rejected.
    _assert_ws_rejected(
        server.ws_url("/ws/assistant/browser"),
        origin=EXT_ORIGIN_B,
        first_msg={"token": token},
    )

    # Revocation clears assistant-browser.json and invalidates the token.
    rev = api_client.delete("/api/assistant/browser")
    assert rev.status_code == 200 and rev.json() == {"revoked": True}
    assert not browser_file.exists()

    _assert_ws_rejected(
        server.ws_url("/ws/assistant/browser"),
        origin=EXT_ORIGIN_A,
        first_msg={"token": token},
    )
