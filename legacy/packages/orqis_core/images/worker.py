"""Image generation worker: runs inside .orqis/image-venv, never imported by the engine.

Stable Diffusion 1.x/2.x and SDXL text-to-image on ONNX Runtime + DirectML, with numpy only (no torch,
no diffusers): CLIP tokenizer(s) -> text encoder(s) -> UNet with an Euler sampler -> VAE decoder.

Protocol: one JSON object per line.
  stdin  {"id", "cmd": "ping" | "generate" | "optimize" | "release" | "quit", ...}
  stdout {"id", "event": "ready" | "pong" | "loading" | "progress" | "done" | "released" | "error", ...}
The engine runs one command at a time and kills the process to cancel.
"""

from __future__ import annotations

import gc
import json
import os
import sys
import time
import traceback

import numpy as np

PROVIDERS = ["DmlExecutionProvider", "CPUExecutionProvider"]


def emit(**event) -> None:
    sys.stdout.write(json.dumps(event) + "\n")
    sys.stdout.flush()


# ---- tokenizer ----------------------------------------------------------------------------------
def clip_tokenizer(folder: str):
    """CLIP BPE tokenizer built from vocab.json + merges.txt (the construction transformers uses)."""
    from tokenizers import Regex, Tokenizer, models, normalizers, pre_tokenizers

    with open(os.path.join(folder, "vocab.json"), encoding="utf-8") as f:
        vocab = json.load(f)
    bpe = models.BPE.from_file(os.path.join(folder, "vocab.json"), os.path.join(folder, "merges.txt"),
                               unk_token="<|endoftext|>", end_of_word_suffix="</w>", continuing_subword_prefix="",
                               fuse_unk=False)
    tok = Tokenizer(bpe)
    tok.normalizer = normalizers.Sequence([normalizers.NFC(), normalizers.Replace(Regex(r"\s+"), " "), normalizers.Lowercase()])
    tok.pre_tokenizer = pre_tokenizers.Sequence([
        pre_tokenizers.Split(Regex(r"'s|'t|'re|'ve|'m|'ll|'d|[\p{L}]+|[\p{N}]|[^\s\p{L}\p{N}]+"), behavior="removed", invert=True),
        pre_tokenizers.ByteLevel(add_prefix_space=False),
    ])
    pad = "<|endoftext|>"
    special = os.path.join(folder, "special_tokens_map.json")
    if os.path.exists(special):
        with open(special, encoding="utf-8") as f:
            p = json.load(f).get("pad_token", pad)
        pad = p["content"] if isinstance(p, dict) else p
    bos, eos, pad_id = vocab["<|startoftext|>"], vocab["<|endoftext|>"], vocab.get(pad, vocab["<|endoftext|>"])

    def encode(text: str, length: int = 77) -> list[int]:
        ids = [bos, *tok.encode(text).ids[: length - 2], eos]
        return ids + [pad_id] * (length - len(ids))

    return encode


# ---- pipeline -----------------------------------------------------------------------------------
def _np_type(onnx_type: str):
    return np.float16 if "float16" in onnx_type else np.int64 if "int64" in onnx_type else np.int32 if "int32" in onnx_type else np.float32


class Pipeline:
    """Stable Diffusion 1.x/2.x and SDXL text-to-image on ONNX Runtime.

    SDXL is detected from a second text encoder. Its text encoders run on the CPU by default (about a second per
    prompt) so the GPU only has to hold the UNet and the VAE.
    """

    def __init__(self, folder: str, options: dict | None = None) -> None:
        import onnxruntime as ort

        ort.set_default_logger_severity(3)
        self.ort = ort
        self.folder = folder
        self.options = options or {}
        self.xl = os.path.isdir(os.path.join(folder, "text_encoder_2"))
        text_providers = ["CPUExecutionProvider"] if self.xl and self.options.get("cpu_text_encoders", True) else PROVIDERS
        self.text_encoder = self._session("text_encoder", text_providers)
        self.text_encoder_2 = self._session("text_encoder_2", text_providers) if self.xl else None
        self.unet = self._session("unet", PROVIDERS)
        self.vae = self._session("vae_decoder", PROVIDERS)
        self.device = "DirectML" if "DmlExecutionProvider" in self.unet.get_providers() else "CPU"
        self.encode = clip_tokenizer(os.path.join(folder, "tokenizer"))
        self.encode_2 = clip_tokenizer(os.path.join(folder, "tokenizer_2")) if self.xl else None
        self.sched = self._json("scheduler", "scheduler_config.json")
        index = self._json("model_index.json")
        self.zero_negative = bool(index.get("force_zeros_for_empty_prompt", False))
        self.scaling = float(self._json("vae_decoder", "config.json").get("scaling_factor") or (0.13025 if self.xl else 0.18215))
        unet_in = {i.name: i for i in self.unet.get_inputs()}
        self.t_dtype = _np_type(unet_in["timestep"].type)
        self.t_scalar = len(unet_in["timestep"].shape) == 0
        self.f_dtype = _np_type(unet_in["sample"].type)
        self.emb_dtype = _np_type(unet_in["encoder_hidden_states"].type)
        self.xl_dtypes = {k: _np_type(unet_in[k].type) for k in ("text_embeds", "time_ids") if k in unet_in}
        self.vae_dtype = _np_type(self.vae.get_inputs()[0].type)
        n = int(self.sched.get("num_train_timesteps", 1000))
        b0, b1 = float(self.sched.get("beta_start", 0.00085)), float(self.sched.get("beta_end", 0.012))
        if self.sched.get("beta_schedule", "scaled_linear") == "scaled_linear":
            betas = np.linspace(b0 ** 0.5, b1 ** 0.5, n, dtype=np.float64) ** 2
        else:
            betas = np.linspace(b0, b1, n, dtype=np.float64)
        acp = np.cumprod(1.0 - betas)
        self.train_sigmas = ((1 - acp) / acp) ** 0.5
        self.n_train = n

    def _json(self, *parts: str) -> dict:
        path = os.path.join(self.folder, *parts)
        if not os.path.exists(path):
            return {}
        with open(path, encoding="utf-8") as f:
            return json.load(f)

    def _session(self, part: str, providers: list[str]):
        opts = self.ort.SessionOptions()
        opts.enable_mem_pattern = False  # required by the DirectML provider
        opts.execution_mode = self.ort.ExecutionMode.ORT_SEQUENTIAL
        path = os.path.join(self.folder, part, "model.onnx")
        try:
            return self.ort.InferenceSession(path, opts, providers=providers)
        except Exception:
            if providers == PROVIDERS:
                raise
            # Graphs optimised for DirectML can use operators the CPU provider lacks.
            return self.ort.InferenceSession(path, opts, providers=PROVIDERS)

    def timesteps(self, steps: int) -> np.ndarray:
        n = self.n_train
        spacing = self.options.get("timestep_spacing") or self.sched.get("timestep_spacing", "leading")
        if spacing == "trailing":
            return np.round(np.arange(n, 0, -n / steps)) - 1
        if spacing == "linspace":
            return np.linspace(0, n - 1, steps)[::-1].round()
        ratio = n // steps  # leading
        return (np.arange(0, steps) * ratio).round()[::-1] + int(self.sched.get("steps_offset", 0))

    @staticmethod
    def _hidden(session, outputs: list[np.ndarray], penultimate: bool) -> np.ndarray:
        names = [o.name for o in session.get_outputs()]
        hidden = sorted(((int(n.rsplit(".", 1)[1]), i) for i, n in enumerate(names) if n.startswith("hidden_states.")), reverse=True)
        if penultimate and len(hidden) >= 2:
            return outputs[hidden[1][1]]
        return outputs[names.index("last_hidden_state") if "last_hidden_state" in names else 0]

    def _run_text(self, session, encode, prompts: list[str]) -> list[np.ndarray]:
        dtype = _np_type(session.get_inputs()[0].type)
        ids = np.array([encode(p) for p in prompts], dtype=dtype)
        return session.run(None, {session.get_inputs()[0].name: ids})

    def embed(self, prompts: list[str]) -> tuple[np.ndarray, np.ndarray | None]:
        """Text embeddings for the UNet, plus SDXL's pooled embedding."""
        if not self.xl:
            out = self._run_text(self.text_encoder, self.encode, prompts)
            return self._hidden(self.text_encoder, out, penultimate=False).astype(np.float32), None
        out1 = self._run_text(self.text_encoder, self.encode, prompts)
        out2 = self._run_text(self.text_encoder_2, self.encode_2, prompts)
        h1 = self._hidden(self.text_encoder, out1, penultimate=True).astype(np.float32)
        h2 = self._hidden(self.text_encoder_2, out2, penultimate=True).astype(np.float32)
        names2 = [o.name for o in self.text_encoder_2.get_outputs()]
        pooled = out2[names2.index("text_embeds")] if "text_embeds" in names2 else out2[0]
        return np.concatenate([h1, h2], axis=-1), pooled.astype(np.float32)

    def generate(self, prompt: str, negative: str, width: int, height: int, steps: int, guidance: float, seed: int,
                 on_step) -> np.ndarray:
        cfg = guidance > 1.0
        if cfg:
            emb, pooled = self.embed([negative or "", prompt])
            if self.xl and self.zero_negative and not negative:
                emb[0] = 0.0
                pooled[0] = 0.0
        else:
            emb, pooled = self.embed([prompt])
        batch_n = emb.shape[0]
        extra = {}
        if self.xl:
            extra["text_embeds"] = pooled.astype(self.xl_dtypes.get("text_embeds", np.float32))
            extra["time_ids"] = np.array([[height, width, 0, 0, height, width]] * batch_n, dtype=self.xl_dtypes.get("time_ids", np.float32))
        emb = emb.astype(self.emb_dtype)
        ts = self.timesteps(steps).astype(np.float64)
        sigmas = np.append(np.interp(ts, np.arange(self.n_train), self.train_sigmas), 0.0)
        rng = np.random.default_rng(seed)
        x = rng.standard_normal((1, 4, height // 8, width // 8)) * float((sigmas[0] ** 2 + 1) ** 0.5)
        v_pred = self.sched.get("prediction_type", "epsilon") == "v_prediction"
        sampler = self.options.get("sampler", "auto")
        ancestral = sampler == "euler_a" or (sampler == "auto" and steps > 1)
        # Guidance as two single passes instead of one double batch: same GPU time, half the activation memory
        # (SDXL at 1024x1024 doesn't fit an 8 GB card otherwise).
        split = cfg and self.options.get("cfg_split", self.xl)

        def unet(x_in: np.ndarray, t: float, rows: slice) -> np.ndarray:
            n = rows.stop - rows.start
            batch = np.concatenate([x_in] * n) if n > 1 else x_in
            t_arr = np.array(t, dtype=self.t_dtype) if self.t_scalar else np.full((n,), t, dtype=self.t_dtype)
            feed = {"sample": batch.astype(self.f_dtype), "timestep": t_arr, "encoder_hidden_states": emb[rows],
                    **{k: v[rows] for k, v in extra.items()}}
            return self.unet.run(None, feed)[0].astype(np.float64)

        for i, t in enumerate(ts):
            s, s_next = sigmas[i], sigmas[i + 1]
            x_in = x / ((s ** 2 + 1) ** 0.5)
            if split:
                uncond, cond = unet(x_in, t, slice(0, 1)), unet(x_in, t, slice(1, 2))
                out = uncond + guidance * (cond - uncond)
            else:
                out = unet(x_in, t, slice(0, batch_n))
                if cfg:
                    out = out[0:1] + guidance * (out[1:2] - out[0:1])
            x0 = (out * (-s / (s ** 2 + 1) ** 0.5) + x / (s ** 2 + 1)) if v_pred else (x - s * out)
            if s_next == 0:
                x = x0
            elif ancestral:  # Euler ancestral: deterministic part to sigma_down, then fresh noise of sigma_up
                up = (s_next ** 2 * (s ** 2 - s_next ** 2) / s ** 2) ** 0.5
                down = (s_next ** 2 - up ** 2) ** 0.5
                x = x + (x - x0) / s * (down - s) + rng.standard_normal(x.shape) * up
            else:  # Euler
                x = x + (x - x0) / s * (s_next - s)
            on_step(i + 1, len(ts))
        img = self.decode(x / self.scaling)
        if not np.isfinite(img).all():
            raise RuntimeError("The VAE produced invalid values (this model's VAE may not support 16-bit decoding)")
        return np.clip((img.transpose(1, 2, 0) + 1) * 127.5, 0, 255).round().astype(np.uint8)


    def _vae(self, z: np.ndarray) -> np.ndarray:
        return self.vae.run(None, {self.vae.get_inputs()[0].name: z.astype(self.vae_dtype)})[0][0].astype(np.float32)

    def decode(self, z: np.ndarray, tile: int = 64, overlap: int = 16) -> np.ndarray:
        """VAE decode; large images in overlapping tiles blended with feathered edges, so the decoder never needs
        more memory than a 512x512 image (a 32-bit SDXL VAE at 1024x1024 doesn't fit next to the UNet on 8 GB)."""
        _, _, h, w = z.shape
        if h * w <= int(tile * tile * 1.3) or not self.options.get("vae_tiling", True):
            return self._vae(z)

        def starts(n: int) -> list[int]:
            if n <= tile:
                return [0]
            pos = list(range(0, n - tile, tile - overlap))
            return [*pos, n - tile]

        out = np.zeros((3, h * 8, w * 8), dtype=np.float32)
        weight = np.zeros((1, h * 8, w * 8), dtype=np.float32)
        ramp = np.linspace(0.0, 1.0, overlap * 8 + 2, dtype=np.float32)[1:-1]
        for y in starts(h):
            for x in starts(w):
                th, tw = min(tile, h), min(tile, w)
                part = self._vae(z[:, :, y:y + th, x:x + tw])
                wy, wx = np.ones(th * 8, dtype=np.float32), np.ones(tw * 8, dtype=np.float32)
                if y > 0:
                    wy[: overlap * 8] = ramp
                if y + th < h:
                    wy[-overlap * 8:] = ramp[::-1]
                if x > 0:
                    wx[: overlap * 8] = ramp
                if x + tw < w:
                    wx[-overlap * 8:] = ramp[::-1]
                mask = wy[:, None] * wx[None, :]
                out[:, y * 8:(y + th) * 8, x * 8:(x + tw) * 8] += part * mask
                weight[:, y * 8:(y + th) * 8, x * 8:(x + tw) * 8] += mask
        return out / np.maximum(weight, 1e-6)

def save_png(pixels: np.ndarray, path: str, metadata: dict) -> None:
    from PIL import Image
    from PIL.PngImagePlugin import PngInfo

    info = PngInfo()
    info.add_text("parameters", json.dumps(metadata))
    info.add_text("Software", "Orqis")
    os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
    tmp = path + ".part"
    Image.fromarray(pixels).save(tmp, format="PNG", pnginfo=info)
    os.replace(tmp, path)


# ---- one-time 16-bit conversion ----------------------------------------------------------------------
def _fix_resize_scales(model) -> None:
    """Resize's roi/scales inputs must stay float32; the converter turns their constants into float16."""
    import onnx
    from onnx import numpy_helper

    producers = {o: n for n in model.graph.node for o in n.output if n.op_type == "Constant"}
    inits = {i.name: i for i in model.graph.initializer}
    for node in model.graph.node:
        if node.op_type != "Resize":
            continue
        for name in node.input[1:3]:
            if name in producers:
                for attr in producers[name].attribute:
                    if attr.name == "value" and attr.t.data_type == onnx.TensorProto.FLOAT16:
                        attr.t.CopyFrom(numpy_helper.from_array(numpy_helper.to_array(attr.t).astype(np.float32), attr.t.name))
            elif name in inits and inits[name].data_type == onnx.TensorProto.FLOAT16:
                inits[name].CopyFrom(numpy_helper.from_array(numpy_helper.to_array(inits[name]).astype(np.float32), name))


def optimize_fp16(folder: str, parts: list[str], on_part) -> None:
    """Convert 32-bit model parts to 16-bit in place (inputs and outputs stay 32-bit).

    Halves GPU memory: a 32-bit SD 1.5 UNet doesn't fit an 8 GB card above 512x512 with DirectML.
    """
    import onnx
    from onnxruntime.transformers.float16 import convert_float_to_float16

    for i, part in enumerate(parts):
        d = os.path.join(folder, part)
        src = os.path.join(d, "model.onnx")
        if not os.path.exists(src):
            continue
        on_part(i, len(parts), part)
        model = onnx.load(src, load_external_data=True)
        fp16 = convert_float_to_float16(model, keep_io_types=True, disable_shape_infer=True)
        _fix_resize_scales(fp16)
        tmp = os.path.join(d, "fp16.tmp")
        os.makedirs(tmp, exist_ok=True)
        onnx.save_model(fp16, os.path.join(tmp, "model.onnx"), save_as_external_data=True, all_tensors_to_one_file=True,
                        location="model.onnx_data", size_threshold=1024)
        del model, fp16
        gc.collect()
        for old in ("model.onnx", "model.onnx_data", "model.onnx.data"):
            if os.path.exists(os.path.join(d, old)):
                os.remove(os.path.join(d, old))
        for f in os.listdir(tmp):
            os.replace(os.path.join(tmp, f), os.path.join(d, f))
        os.rmdir(tmp)


# ---- main loop ------------------------------------------------------------------------------------
def main() -> None:
    pipe: Pipeline | None = None
    emit(id=None, event="ready", pid=os.getpid())
    for line in sys.stdin:
        if not line.strip():
            continue
        msg = json.loads(line)
        rid, cmd = msg.get("id"), msg.get("cmd")
        try:
            if cmd == "ping":
                emit(id=rid, event="pong", loaded=pipe.folder if pipe else None)
            elif cmd == "release":
                pipe = None
                gc.collect()
                emit(id=rid, event="released")
            elif cmd == "quit":
                emit(id=rid, event="bye")
                return
            elif cmd == "optimize":
                pipe = None  # Windows can't replace files that are open
                gc.collect()
                t = time.perf_counter()
                optimize_fp16(msg["model_dir"], msg.get("parts") or ["text_encoder", "unet", "vae_decoder"],
                              lambda i, n, part, rid=rid: emit(id=rid, event="progress", step=i, steps=n, part=part))
                emit(id=rid, event="done", seconds=round(time.perf_counter() - t, 1))
            elif cmd == "generate":
                load_s = 0.0
                options = msg.get("options") or {}
                if pipe is None or pipe.folder != msg["model_dir"] or pipe.options != options:
                    pipe = None
                    gc.collect()
                    emit(id=rid, event="loading")
                    t = time.perf_counter()
                    pipe = Pipeline(msg["model_dir"], options)
                    load_s = time.perf_counter() - t
                t = time.perf_counter()
                pixels = pipe.generate(msg["prompt"], msg.get("negative_prompt") or "", int(msg["width"]), int(msg["height"]),
                                       int(msg["steps"]), float(msg.get("guidance") or 0.0), int(msg["seed"]),
                                       lambda i, n, rid=rid: emit(id=rid, event="progress", step=i, steps=n))
                gen_s = time.perf_counter() - t
                save_png(pixels, msg["out"], msg.get("metadata") or {})
                emit(id=rid, event="done", path=msg["out"], load_s=round(load_s, 2), generate_s=round(gen_s, 2),
                     device=pipe.device)
            else:
                emit(id=rid, event="error", message=f"Unknown command {cmd!r}")
        except Exception as e:  # noqa: BLE001 - reported to the engine
            emit(id=rid, event="error", message=f"{type(e).__name__}: {e}", trace=traceback.format_exc()[-2000:])


if __name__ == "__main__":
    main()
