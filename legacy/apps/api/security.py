"""Guards for a localhost-only API.

The engine will be able to read and write files and run code, so a random web page the
user visits must not be able to drive it through http://127.0.0.1:
- Only the desktop app's origins may open the event WebSocket.
- State-changing requests must carry an ``X-Orqis-Client`` header. Browsers cannot add
  custom headers to cross-site requests without a CORS preflight, which we refuse for
  unknown origins.
"""

from __future__ import annotations

from starlette.middleware.base import BaseHTTPMiddleware
from starlette.requests import Request
from starlette.responses import JSONResponse, Response

# Electron dev server, and file:// in production (sent as "null" or "file://").
ALLOWED_ORIGINS = ["http://localhost:5173", "http://127.0.0.1:5173", "null", "file://"]
CLIENT_HEADER = "X-Orqis-Client"
SAFE_METHODS = {"GET", "HEAD", "OPTIONS"}


def origin_allowed(origin: str | None) -> bool:
    """No Origin header means a non-browser client (curl, tests, Electron main)."""
    return origin is None or origin in ALLOWED_ORIGINS


class RequireClientHeader(BaseHTTPMiddleware):
    async def dispatch(self, request: Request, call_next) -> Response:
        if request.method not in SAFE_METHODS and not request.headers.get(CLIENT_HEADER):
            return JSONResponse({"detail": f"Missing {CLIENT_HEADER} header"}, status_code=403)
        return await call_next(request)
