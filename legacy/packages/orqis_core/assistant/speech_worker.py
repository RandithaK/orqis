"""CPU speech worker. Input is 16 kHz mono signed PCM16, captured by Electron."""

from __future__ import annotations

import base64
import concurrent.futures
import io
import json
import re
import sys
import threading
import time
import wave
from pathlib import Path

# Also used by the installer; this worker runs as a standalone isolated script.
ASR_MODEL = "small.en"
TTS_RULES = "english-tn/english_tn.fst"


def spoken_text(text: str) -> str:
    """Remove display formatting and name math symbols before English number normalization."""
    text = re.sub(r"```[\s\S]*?```", "Code is shown in the transcript.", text)
    text = re.sub(r"!?\[([^\]]+)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"\*\*(.+?)\*\*|__(.+?)__", lambda m: m[1] or m[2], text, flags=re.DOTALL)
    text = re.sub(r"(?<!\w)([*_])(?=\S)(.+?)(?<=\S)\1(?!\w)", r"\2", text)
    text = re.sub(r"(?m)^\s*(?:#{1,6}\s+|[-*+]\s+)", "", text)
    text = text.replace("`", "")
    symbols = {
        "×": " times ", "·": " times ", "÷": " divided by ", "≈": " is approximately ",
        "−": " minus ", "≤": " is less than or equal to ", "≥": " is greater than or equal to ",
        "≠": " is not equal to ",
    }
    text = text.translate(str.maketrans(symbols))
    text = re.sub(r"\bOrq(?:ui|i)s\b", "or kiss", text, flags=re.IGNORECASE)
    return re.sub(r"\s+", " ", text).strip()


def clean_transcript(text: str) -> str:
    """Discard Whisper's repetitive filler hallucinations on silence and synthetic noise."""
    words = re.findall(r"[a-z']+", text.casefold())
    if len(words) >= 4 and len(set(words)) <= 2:
        return ""
    return text.strip()


def wake_aliases(phrase: str) -> list[str]:
    if phrase.casefold() == "hey orquis":
        return [phrase, "Hey or kiss", "Hey or keys", "Hey or quees", "Hey orkies", "Hey orqueis",
                "Hey orqis", "Hey orcus", "Hey orcas", "Hey orchids", "Hey or quiz"]
    return [phrase]


def strip_wake_phrase(text: str, phrase: str, *, partial: bool = False) -> str | None:
    """Match a wake phrase only at the start, preserving the complete following request."""
    words = list(re.finditer(r"[a-z]+", text.casefold()))
    aliases = wake_aliases(phrase)
    if partial:
        aliases += [alias.split(" ", 1)[1] for alias in aliases if " " in alias]
        if phrase.casefold() == "hey orquis":
            # These ASR errors may be removed only after the independent keyword spotter woke us.
            aliases += ["Pay your keys", "Hey your keys", "Hey your kiss"]
    for alias in sorted(aliases, key=len, reverse=True):
        target = "".join(re.findall(r"[a-z]+", alias.casefold()))
        for count in range(1, min(len(words), len(alias.split()) + 1) + 1):
            prefix = "".join(w.group() for w in words[:count])
            if prefix == target:
                return text[words[count - 1].end():].lstrip(" ,.!?:;").strip()
    return None


def main() -> None:
    import numpy as np
    import sentencepiece as spm
    import sherpa_onnx as sherpa

    root = Path(sys.argv[-1])
    kws_dir = root / "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01"
    asr_dir = root / f"sherpa-onnx-whisper-{ASR_MODEL}"
    tts_dir = root / "kokoro-multi-lang-v1_0"

    def model(folder, pattern):
        files = sorted(folder.glob(pattern))
        return str(next((p for p in files if "int8" in p.name), files[0]))

    recognizer = sherpa.OfflineRecognizer.from_whisper(
        encoder=model(asr_dir, "*encoder*.onnx"),
        decoder=model(asr_dir, "*decoder*.onnx"),
        tokens=str(asr_dir / f"{ASR_MODEL}-tokens.txt"),
        language="en",
        task="transcribe",
        num_threads=4,
    )
    config = sherpa.OfflineTtsConfig(
        model=sherpa.OfflineTtsModelConfig(
            kokoro=sherpa.OfflineTtsKokoroModelConfig(
                model=str(tts_dir / "model.onnx"),
                voices=str(tts_dir / "voices.bin"),
                tokens=str(tts_dir / "tokens.txt"),
                data_dir=str(tts_dir / "espeak-ng-data"),
                lexicon=str(tts_dir / "lexicon-us-en.txt"),
            ),
            num_threads=3,
            provider="cpu",
        ),
        rule_fsts=str(root / TTS_RULES),
        max_num_sentences=1,
    )
    tts = sherpa.OfflineTts(config)
    vad_config = sherpa.VadModelConfig()
    vad_config.silero_vad.model = str(root / "silero_vad.onnx")
    # Allow a short thinking pause without splitting one request into two turns.
    vad_config.silero_vad.min_silence_duration = 1.0
    vad_config.silero_vad.min_speech_duration = 0.25
    vad_config.silero_vad.max_speech_duration = 30
    vad_config.sample_rate = 16000
    vad = sherpa.VoiceActivityDetector(vad_config, buffer_size_in_seconds=60)
    tokenizer = spm.SentencePieceProcessor(model_file=str(kws_dir / "bpe.model"))
    lock = threading.Lock()
    asr_pool = concurrent.futures.ThreadPoolExecutor(max_workers=1)
    tts_pool = concurrent.futures.ThreadPoolExecutor(max_workers=1)
    state = {
        "mode": "armed",
        "until": 0.0,
        "phrase": "Hey Orquis",
        "followup": 30,
        "first": False,
        "utterance_start": 0.0,
        "speech": False,
        "generation": 0,
    }
    pending = np.empty(0, dtype=np.float32)
    asr_future = None

    def emit(item):
        with lock:
            print(json.dumps(item), flush=True)

    def configure(item):
        nonlocal kws, stream
        state["phrase"] = item.get("wake_phrase", "Hey Orquis")
        state["followup"] = item.get("followup_seconds", 30)
        keywords = root / "active-keywords.txt"
        # Include the uncommon product name's spoken English spelling.
        aliases = wake_aliases(state["phrase"])
        state["aliases"] = aliases
        keywords.write_text(
            "\n".join(" ".join(tokenizer.encode(alias.upper(), out_type=str)) + " @orquis" for alias in aliases) + "\n",
            encoding="utf-8",
        )
        kws = sherpa.KeywordSpotter(
            tokens=str(kws_dir / "tokens.txt"),
            encoder=model(kws_dir, "*encoder*.onnx"),
            decoder=model(kws_dir, "*decoder*.onnx"),
            joiner=model(kws_dir, "*joiner*.onnx"),
            keywords_file=str(keywords),
            keywords_threshold=item.get("wake_threshold", 0.35),
            num_threads=1,
        )
        stream = kws.create_stream()

    def transcribe(samples, started, first, generation, wake_only=False):
        try:
            if not len(samples) or float(np.max(np.abs(samples))) < 0.001:
                return
            s = recognizer.create_stream()
            s.accept_waveform(16000, samples)
            recognizer.decode_stream(s)
            text = clean_transcript(s.result.text)
            if generation != state["generation"]:
                return
            remainder = strip_wake_phrase(text, state["phrase"], partial=first and not wake_only)
            if wake_only:
                # KWS is fast but brittle for uncommon names/accents. Only a matching spoken
                # prefix may wake the local VAD+Whisper fallback; other speech is discarded.
                if remainder is None:
                    return
                if state["mode"] == "armed":
                    state["mode"], state["until"] = "listening", time.monotonic() + state["followup"]
                    emit({"event": "wake", "source": "transcription"})
                text = remainder
            elif first and remainder is not None:
                text = remainder
            if text and generation == state["generation"]:
                emit({"event": "transcript", "text": text, "started_at": started})
        except Exception as e:  # noqa: BLE001 - report native recognition errors over the worker protocol
            emit({"event": "error", "error": str(e)})

    def speak(item):
        try:
            spoken = spoken_text(item["text"][:1600])
            audio = tts.generate(spoken, sid=int(item.get("voice", 3)), speed=float(item.get("speed", 1)))
            pcm = (np.clip(audio.samples, -1, 1) * 32767).astype("<i2").tobytes()
            output = io.BytesIO()
            with wave.open(output, "wb") as wav:
                wav.setnchannels(1)
                wav.setsampwidth(2)
                wav.setframerate(audio.sample_rate)
                wav.writeframes(pcm)
            emit({"id": item["id"], "result": {"wav": base64.b64encode(output.getvalue()).decode()}})
        except Exception as e:  # noqa: BLE001 - report native synthesis errors over the worker protocol
            emit({"id": item["id"], "error": str(e)})

    kws = stream = None
    configure({})
    if "--check" in sys.argv:
        tts.generate("Ready.", sid=3)
        print("Speech runtime ready", flush=True)
        return
    for line in sys.stdin:
        item = {}
        try:
            item = json.loads(line)
            op = item["op"]
            if op == "speak":
                tts_pool.submit(speak, item)
                continue
            if op == "configure":
                configure(item)
            elif op == "listen":
                state["mode"], state["until"] = "listening", time.monotonic() + item.get("seconds", state["followup"])
            elif op == "reset":
                state["generation"] += 1
                state["mode"], state["speech"] = "armed", False
                pending = np.empty(0, dtype=np.float32)
                vad.reset()
                stream = kws.create_stream()
            elif op == "audio":
                raw = base64.b64decode(item["pcm"], validate=True)
                if len(raw) > 6400 or len(raw) % 2:
                    raise ValueError("Invalid audio frame")
                samples = np.frombuffer(raw, dtype="<i2").astype(np.float32) / 32768
                if state["mode"] == "armed":
                    stream.accept_waveform(16000, samples)
                    while kws.is_ready(stream):
                        kws.decode_stream(stream)
                        if kws.get_result(stream):
                            state["mode"], state["first"], state["until"] = "listening", True, time.monotonic() + 10
                            kws.reset_stream(stream)
                            emit({"event": "wake", "source": "keyword"})
                            break
                pending = np.concatenate((pending, samples))
                if state["mode"] != "armed" and time.monotonic() > state["until"] and not state["speech"]:
                    state["mode"] = "armed"
                    stream = kws.create_stream()
                    vad.reset()
                    pending = np.empty(0, dtype=np.float32)
                    emit({"event": "sleep"})
                    continue
                while len(pending) >= 512:
                    vad.accept_waveform(pending[:512])
                    pending = pending[512:]
                    if vad.is_speech_detected() and not state["speech"]:
                        state["speech"], state["utterance_start"] = True, time.time()
                        if state["mode"] != "armed":
                            emit({"event": "speech_started", "started_at": state["utterance_start"]})
                    while not vad.empty():
                        segment = np.array(vad.front.samples)
                        vad.pop()
                        wake_only = state["mode"] == "armed"
                        if not wake_only or asr_future is None or asr_future.done():
                            asr_future = asr_pool.submit(
                                transcribe, segment, state["utterance_start"], state["first"],
                                state["generation"], wake_only,
                            )
                        state["first"], state["speech"] = False, False
                        if not wake_only:
                            state["until"] = time.monotonic() + state["followup"]
            if item.get("id"):
                emit({"id": item["id"], "result": {}})
        except Exception as e:  # noqa: BLE001 - keep the worker protocol alive after malformed input
            emit({"id": item.get("id"), "event": "error", "error": str(e)})


if __name__ == "__main__":
    main()
