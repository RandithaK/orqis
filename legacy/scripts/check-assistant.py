"""Reproducible local runtime check, without using the microphone or operating user applications.

Run .venv/Scripts/python scripts/check-assistant.py --setup-speech [--model]
The model check uses Orqis's private model store on a separate temporary Ollama port.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import io
import json
import struct
import time
import wave
import zlib
from array import array

from orqis_core.assistant.runtime import LocalRuntime, WorkerClient
from orqis_core.assistant.speech_worker import ASR_MODEL
from orqis_core.config import data_dir, load_hardware_config, models_dir
from orqis_core.inference.base_provider import ChatParams
from orqis_core.inference.ollama_provider import OllamaProvider
from orqis_core.models.registry import ModelRegistry, load_models_config
from orqis_core.resources.memory_manager import ModelManager
from orqis_core.resources.profiler import ProfileStore


async def main():
    args = argparse.ArgumentParser()
    args.add_argument("--setup-speech", action="store_true")
    args.add_argument("--model", action="store_true")
    args.add_argument("--skip-speech", action="store_true")
    options = args.parse_args()
    data, models = data_dir(), models_dir()
    report_dir = data / "assistant-validation"
    report_dir.mkdir(parents=True, exist_ok=True)
    try:
        report = json.loads((report_dir / "report.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        report = {}
    last_stage = [""]

    def progress(kind, item):
        stage = item.get("stage") or item.get("status") or kind
        if stage != last_stage[0]:
            print(stage, flush=True)
            last_stage[0] = stage

    runtime = LocalRuntime(data, models, progress)
    if options.setup_speech:
        await runtime.setup()
    if not options.skip_speech and not runtime.ready():
        raise SystemExit("Speech runtime needs an update. Run this check with --setup-speech first.")
    if runtime.ready() and not options.skip_speech:
        report["speech_recognition_model"] = f"whisper-{ASR_MODEL} (CPU int8)"
        events = []

        async def event(item):
            events.append(item)
            print(json.dumps(item), flush=True)

        speech = WorkerClient(runtime, "speech", event)
        try:
            await speech.call("configure", {"wake_phrase": "Hey Orquis"}, timeout=120)
            start = time.perf_counter()
            audio = await speech.call("speak", {"text": "Hey Orquis. Open the calculator.", "voice": 3}, timeout=120)
            report["tts_seconds"] = round(time.perf_counter() - start, 3)
            wav = base64.b64decode(audio["wav"])
            (report_dir / "voice-preview.wav").write_bytes(wav)
            with wave.open(io.BytesIO(wav), "rb") as f:
                rate = f.getframerate()
                original = array("h", f.readframes(f.getnframes()))
            samples = array(
                "h",
                (
                    original[min(len(original) - 1, int(i * rate / 16000))]
                    for i in range(int(len(original) * 16000 / rate))
                ),
            )
            samples.extend([0] * 24000)
            raw = samples.tobytes()
            for offset in range(0, len(raw), 3200):
                await speech.send({"op": "audio", "pcm": base64.b64encode(raw[offset : offset + 3200]).decode()})
                await asyncio.sleep(0.02)
            for _ in range(120):
                if any(e.get("event") == "transcript" for e in events):
                    break
                await asyncio.sleep(0.1)
            report["wake_detected"] = any(e.get("event") == "wake" for e in events)
            if not report["wake_detected"]:
                # Diagnose speech recognition separately from wake detection.
                await speech.call("listen")
                for offset in range(0, len(raw), 3200):
                    await speech.send({"op": "audio", "pcm": base64.b64encode(raw[offset : offset + 3200]).decode()})
                    await asyncio.sleep(0.02)
                for _ in range(120):
                    if any(e.get("event") == "transcript" for e in events):
                        break
                    await asyncio.sleep(0.1)
            report["transcripts"] = [e["text"] for e in events if e.get("event") == "transcript"]
            report["speech_runtime"] = str(runtime.python)
        finally:
            await speech.stop()
    if options.model:
        cfg = load_models_config()
        cfg.runtime.ollama_port = 11501
        provider = OllamaProvider(cfg.runtime, data)
        registry = ModelRegistry(cfg, models)
        hw = load_hardware_config()
        hw.vram_budget_gb = min(6.3, hw.vram_budget_gb)
        manager = ModelManager(registry, provider, cfg.runtime, hw, ProfileStore(report_dir / "profiles.json"))
        try:
            rec = registry.get("assistant")
            await provider.pull_native(rec, lambda item: progress("model", item))
            registry.refresh()
            report["load_seconds"] = await manager.load("assistant")

            def chunk(kind, content):
                return struct.pack(">I", len(content)) + kind + content + struct.pack(">I", zlib.crc32(kind + content))

            png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 1280, 720, 8, 2, 0, 0, 0))
            png += chunk(b"IDAT", zlib.compress((b"\0" + b"\xff\x00\x00" * 640 + b"\x00\x00\xff" * 640) * 720)) + chunk(
                b"IEND", b""
            )
            parts = []
            start = time.perf_counter()
            async for piece in provider.chat_stream(
                "assistant",
                [
                    {
                        "role": "user",
                        "content": "What two colors are shown? Answer briefly.",
                        "images": [base64.b64encode(png).decode()],
                    }
                ],
                ChatParams(max_tokens=40, thinking=False),
            ):
                parts.append(piece.content)
                if piece.done:
                    report["vision_stats"] = piece.stats
            report["vision_seconds"] = round(time.perf_counter() - start, 3)
            report["vision_answer"] = "".join(parts)
            report["resident_vram_gb"] = await provider.resident_vram_gb("assistant")
            fresh = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 1280, 720, 8, 2, 0, 0, 0))
            fresh += chunk(
                b"IDAT", zlib.compress((b"\0" + b"\x00\xff\x00" * 640 + b"\xff\xff\x00" * 640) * 720)
            ) + chunk(b"IEND", b"")
            start = time.perf_counter()
            warm = []
            async for piece in provider.chat_stream(
                "assistant",
                [
                    {
                        "role": "user",
                        "content": "What two colors are shown? Answer briefly.",
                        "images": [base64.b64encode(fresh).decode()],
                    }
                ],
                ChatParams(max_tokens=40, thinking=False),
            ):
                warm.append(piece.content)
                if piece.done:
                    report["warm_vision_stats"] = piece.stats
            report["warm_vision_seconds"] = round(time.perf_counter() - start, 3)
            report["warm_vision_answer"] = "".join(warm)
            tools = [
                {
                    "type": "function",
                    "function": {
                        "name": "get_clock",
                        "description": "Get current UTC time.",
                        "parameters": {"type": "object", "properties": {}, "required": []},
                    },
                }
            ]
            calls = []
            start = time.perf_counter()
            async for piece in provider.chat_stream(
                "assistant",
                [{"role": "user", "content": "Use get_clock to check the current UTC time."}],
                ChatParams(max_tokens=100, thinking=False, tools=tools),
            ):
                calls.extend(piece.tool_calls)
            report["tool_call_seconds"] = round(time.perf_counter() - start, 3)
            report["tool_call_supported"] = any(call["name"] == "get_clock" for call in calls)
            if not report["tool_call_supported"]:
                raise RuntimeError("Vision model did not make the requested tool call")
            print(json.dumps(report, indent=2), flush=True)
        finally:
            await manager.shutdown()
            provider._job.close()
    (report_dir / "report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print("Report:", report_dir / "report.json", flush=True)
    if (
        runtime.ready()
        and not options.skip_speech
        and (not report.get("wake_detected") or not report.get("transcripts"))
    ):
        raise SystemExit("Speech pipeline check failed; see the report")


if __name__ == "__main__":
    asyncio.run(main())
