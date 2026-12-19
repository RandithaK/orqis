"""Live hardware monitoring: CPU and RAM via psutil, NVIDIA GPU via NVML.

Every sensor is optional. Machines without an NVIDIA GPU (or where a reading is not
supported, e.g. power draw on some laptops, or per-process VRAM under Windows WDDM)
report ``None`` for that field instead of failing.
"""

from __future__ import annotations

import asyncio
import contextlib
import logging
import platform
import time
from collections import deque
from dataclasses import asdict, dataclass, field
from typing import Any, Protocol

import psutil

from orqis_core.config import HardwareConfig
from orqis_core.events import EventBus

log = logging.getLogger(__name__)

GB = 1024**3
MB = 1024**2


@dataclass
class GpuInfo:
    name: str
    vram_total_gb: float
    driver: str | None = None


@dataclass
class GpuReading:
    util_percent: float | None = None
    vram_used_gb: float | None = None
    vram_total_gb: float | None = None
    temp_c: float | None = None
    power_w: float | None = None
    processes: list[dict[str, Any]] = field(default_factory=list)


@dataclass
class SystemInfo:
    os: str
    cpu_name: str
    cpu_cores: int | None
    cpu_threads: int | None
    ram_total_gb: float
    gpu: GpuInfo | None


@dataclass
class ResourceSample:
    ts: float
    cpu_percent: float
    ram_used_gb: float
    ram_total_gb: float
    gpu_util_percent: float | None
    vram_used_gb: float | None
    vram_total_gb: float | None
    gpu_temp_c: float | None
    gpu_power_w: float | None
    cpu_temp_c: float | None
    gpu_processes: list[dict[str, Any]]

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


class GpuBackend(Protocol):
    def info(self) -> GpuInfo | None: ...
    def read(self) -> GpuReading: ...
    def close(self) -> None: ...


class NullGpu:
    """Used when no supported GPU is available."""

    def info(self) -> GpuInfo | None:
        return None

    def read(self) -> GpuReading:
        return GpuReading()

    def close(self) -> None:
        pass


class NvmlGpu:
    """NVIDIA GPU via NVML (nvidia-ml-py). Raises on construction if NVML is unusable."""

    def __init__(self, index: int = 0) -> None:
        import pynvml

        self._nv = pynvml
        pynvml.nvmlInit()
        self._handle = pynvml.nvmlDeviceGetHandleByIndex(index)

    def _try(self, fn, *args):
        try:
            return fn(self._handle, *args)
        except self._nv.NVMLError:
            return None

    def info(self) -> GpuInfo | None:
        nv = self._nv
        mem = nv.nvmlDeviceGetMemoryInfo(self._handle)
        try:
            driver = nv.nvmlSystemGetDriverVersion()
        except nv.NVMLError:
            driver = None
        return GpuInfo(name=nv.nvmlDeviceGetName(self._handle), vram_total_gb=mem.total / GB, driver=driver)

    def read(self) -> GpuReading:
        nv = self._nv
        util = self._try(nv.nvmlDeviceGetUtilizationRates)
        mem = self._try(nv.nvmlDeviceGetMemoryInfo)
        temp = self._try(nv.nvmlDeviceGetTemperature, nv.NVML_TEMPERATURE_GPU)
        power_mw = self._try(nv.nvmlDeviceGetPowerUsage)
        return GpuReading(
            util_percent=float(util.gpu) if util is not None else None,
            vram_used_gb=mem.used / GB if mem is not None else None,
            vram_total_gb=mem.total / GB if mem is not None else None,
            temp_c=float(temp) if temp is not None else None,
            power_w=power_mw / 1000 if power_mw is not None else None,
            processes=self._processes(),
        )

    def _processes(self) -> list[dict[str, Any]]:
        """Processes using the GPU. VRAM per process is unavailable under Windows WDDM (None)."""
        nv = self._nv
        seen: dict[int, dict[str, Any]] = {}
        for fn in (nv.nvmlDeviceGetComputeRunningProcesses, nv.nvmlDeviceGetGraphicsRunningProcesses):
            for p in self._try(fn) or []:
                used = getattr(p, "usedGpuMemory", None)
                vram_mb = used / MB if isinstance(used, int) and 0 < used < 2**62 else None
                try:
                    name = psutil.Process(p.pid).name()
                except (psutil.Error, OSError):
                    name = None
                seen[p.pid] = {"pid": p.pid, "name": name, "vram_mb": vram_mb}
        return list(seen.values())

    def close(self) -> None:
        with contextlib.suppress(Exception):
            self._nv.nvmlShutdown()


def create_gpu_backend(index: int = 0) -> GpuBackend:
    try:
        return NvmlGpu(index)
    except Exception as e:  # noqa: BLE001 - NVML missing, no NVIDIA driver, bad index…
        log.info("NVIDIA GPU monitoring unavailable: %s", e)
        return NullGpu()


def cpu_name() -> str:
    if platform.system() == "Windows":
        try:
            import winreg

            with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
                return str(winreg.QueryValueEx(key, "ProcessorNameString")[0]).strip()
        except OSError:
            pass
    return platform.processor() or platform.machine() or "Unknown CPU"


def cpu_temperature() -> float | None:
    """psutil exposes temperatures on Linux/FreeBSD only; Windows needs vendor tools."""
    reader = getattr(psutil, "sensors_temperatures", None)
    if reader is None:
        return None
    try:
        temps = reader()
    except (OSError, RuntimeError):
        return None
    for key in ("k10temp", "coretemp", "cpu_thermal", "acpitz"):
        if temps.get(key):
            return float(temps[key][0].current)
    return None


class ResourceMonitor:
    def __init__(self, config: HardwareConfig, bus: EventBus | None = None, gpu: GpuBackend | None = None) -> None:
        self.config = config
        self.bus = bus
        self.gpu = gpu if gpu is not None else create_gpu_backend(config.gpu_index)
        self.history: deque[ResourceSample] = deque(maxlen=config.history_len)
        self._task: asyncio.Task[None] | None = None
        self._system: SystemInfo | None = None
        psutil.cpu_percent(interval=0.1)  # prime: psutil measures CPU between consecutive calls

    def system_info(self) -> SystemInfo:
        if self._system is None:
            self._system = SystemInfo(
                os=f"{platform.system()} {platform.release()}",
                cpu_name=cpu_name(),
                cpu_cores=psutil.cpu_count(logical=False),
                cpu_threads=psutil.cpu_count(logical=True),
                ram_total_gb=psutil.virtual_memory().total / GB,
                gpu=self.gpu.info(),
            )
        return self._system

    def sample(self) -> ResourceSample:
        vm = psutil.virtual_memory()
        g = self.gpu.read()
        return ResourceSample(
            ts=time.time(),
            cpu_percent=psutil.cpu_percent(interval=None),
            ram_used_gb=(vm.total - vm.available) / GB,
            ram_total_gb=vm.total / GB,
            gpu_util_percent=g.util_percent,
            vram_used_gb=g.vram_used_gb,
            vram_total_gb=g.vram_total_gb,
            gpu_temp_c=g.temp_c,
            gpu_power_w=g.power_w,
            cpu_temp_c=cpu_temperature(),
            gpu_processes=g.processes,
        )

    @property
    def latest(self) -> ResourceSample | None:
        return self.history[-1] if self.history else None

    async def _loop(self) -> None:
        while True:
            started = time.monotonic()
            try:
                s = await asyncio.to_thread(self.sample)
                self.history.append(s)
                if self.bus is not None:
                    self.bus.publish("resources.sample", s.to_dict())
            except Exception:  # keep monitoring even if one read fails
                log.exception("resource sample failed")
            elapsed = time.monotonic() - started
            await asyncio.sleep(max(0.0, self.config.sample_interval_s - elapsed))

    def start(self) -> None:
        if self._task is None or self._task.done():
            self._task = asyncio.get_running_loop().create_task(self._loop(), name="resource-monitor")

    async def stop(self) -> None:
        if self._task is not None:
            self._task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await self._task
            self._task = None
        self.gpu.close()
