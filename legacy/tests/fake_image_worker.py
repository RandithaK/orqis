"""Stand-in for packages/orqis_core/images/worker.py: same JSON-lines protocol, stdlib only, tiny PNGs.

FAKE_IMAGE_DELAY (seconds per step) slows it down so tests can cancel; the prompt "crash" kills it.
"""

import json
import os
import struct
import sys
import time
import zlib


def emit(**event) -> None:
    sys.stdout.write(json.dumps(event) + "\n")
    sys.stdout.flush()


def write_png(path: str, w: int, h: int, seed: int) -> None:
    color = bytes(((seed * 37) % 256, (seed * 91) % 256, (seed * 53) % 256))
    raw = b"".join(b"\x00" + color * w for _ in range(h))

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
           + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))
    os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
    with open(path + ".part", "wb") as f:
        f.write(png)
    os.replace(path + ".part", path)


def main() -> None:
    delay = float(os.environ.get("FAKE_IMAGE_DELAY", "0"))
    loaded = None
    emit(id=None, event="ready", pid=os.getpid())
    for line in sys.stdin:
        msg = json.loads(line)
        rid, cmd = msg.get("id"), msg.get("cmd")
        if cmd == "release":
            loaded = None
            emit(id=rid, event="released")
        elif cmd == "ping":
            emit(id=rid, event="pong", loaded=loaded)
        elif cmd == "quit":
            return
        elif cmd == "optimize":
            loaded = None
            for i, part in enumerate(msg.get("parts") or ["text_encoder", "unet", "vae_decoder"]):
                emit(id=rid, event="progress", step=i, steps=3, part=part)
            with open(os.path.join(msg["model_dir"], "optimized-by-fake"), "w") as f:
                f.write("1")
            emit(id=rid, event="done", seconds=0.01)
        elif cmd == "generate":
            if msg["prompt"] == "crash":
                os._exit(3)
            if not os.path.isdir(msg["model_dir"]):
                emit(id=rid, event="error", message=f"no model at {msg['model_dir']}")
                continue
            load_s = 0.0
            if loaded != msg["model_dir"]:
                emit(id=rid, event="loading")
                loaded, load_s = msg["model_dir"], 0.01
            for i in range(int(msg["steps"])):
                time.sleep(delay)
                emit(id=rid, event="progress", step=i + 1, steps=int(msg["steps"]))
            write_png(msg["out"], 8, 8, int(msg["seed"]))
            emit(id=rid, event="done", path=msg["out"], load_s=load_s, generate_s=0.01, device="Fake")


if __name__ == "__main__":
    main()
