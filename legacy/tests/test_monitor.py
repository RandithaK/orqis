import asyncio

from orqis_core.events import EventBus
from orqis_core.resources.monitor import NullGpu, ResourceMonitor


def test_sample_with_gpu(hw_config, fake_gpu) -> None:
    s = ResourceMonitor(hw_config, gpu=fake_gpu).sample()
    assert 0 <= s.cpu_percent <= 100
    assert 0 < s.ram_used_gb <= s.ram_total_gb
    assert (s.gpu_util_percent, s.vram_used_gb, s.gpu_temp_c) == (42.0, 3.5, 61.0)
    assert s.gpu_processes[0]["name"] == "llama-server.exe"


def test_sample_without_gpu_degrades_to_none(hw_config) -> None:
    m = ResourceMonitor(hw_config, gpu=NullGpu())
    s = m.sample()
    assert s.gpu_util_percent is None and s.vram_used_gb is None and s.gpu_processes == []
    assert m.system_info().gpu is None
    assert m.system_info().ram_total_gb > 0


def test_system_info(hw_config, fake_gpu) -> None:
    info = ResourceMonitor(hw_config, gpu=fake_gpu).system_info()
    assert info.gpu.name == "Fake RTX" and info.cpu_threads >= 1 and info.cpu_name


async def test_loop_fills_history_and_publishes(hw_config, fake_gpu) -> None:
    bus = EventBus()
    q = bus.subscribe()
    m = ResourceMonitor(hw_config, bus, gpu=fake_gpu)
    m.start()
    event = await asyncio.wait_for(q.get(), timeout=2)
    assert event.type == "resources.sample" and event.data["vram_used_gb"] == 3.5
    await asyncio.sleep(0.4)
    await m.stop()
    assert len(m.history) == hw_config.history_len  # ring buffer is capped
    assert fake_gpu.closed
