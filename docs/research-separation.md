# Product and research separation

Orqis contains the local AI product: Studio (`orqis-studio`), the Axum/core engine (`orqis-server`, `orqis-core`, `orqis-engine`), agents, routing, tools, models, voice, and ONNX image generation (`orqis-image-worker`). Research experiments and experimental scheduling algorithms are maintained separately and are not part of this repository.

## What stays in Orqis

- The routing cost model (`crates/orqis-core/src/routing/cost_model.rs`): model speeds, switch costs, VRAM fit, plan estimates, and the static-routing baseline simulation.
- Built-in routers (`crates/orqis-core/src/routing/registry.rs`): `static` (each agent's own model) and `greedy` (the quickest capable model for each step on its own, counting load time).
- Built-in residency policies (`crates/orqis-core/src/routing/residency.rs`): `lru` and `static`.
- Learned speeds (`routing_stats.json`), profiling, preloading, the scheduler, and their tests.

## Extension points

Custom routers (`CostRouter`) and residency policies (`ResidencyPolicy`) can be registered through `orqis_core::routing::{register_router, register_policy}`. `/api/orchestration` and the Orchestration page list whatever is registered (`router_info` / `policy_info`). If a saved setting names a router or policy that isn't installed (such as a legacy `adaptive` or `workflow` entry), Orqis logs a warning and falls back to `greedy` or `lru`.

## Research workspace & legacy archive

Benchmark suites, experiment runners, results, and experimental lookahead routers live in a separate research workspace. The product codebase in `crates/` does not import any research modules, and `Packager.toml` packages only product crates, configs, and runtime libraries.

The original Python/FastAPI and Electron/React product implementation is archived under [`legacy/`](../legacy/README.md) for reference. Local models, `.orqis/`, Cargo `target/`, and packaging outputs stay gitignored.
