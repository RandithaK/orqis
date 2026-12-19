# Product and research separation

Orqis contains the local AI product: Studio (`orqis-studio`), the Axum/core engine (`orqis-server`, `orqis-core`, `orqis-engine`), agents, routing, tools, models, voice, and ONNX image generation (`orqis-image-worker`). Research experiments are maintained separately.

During the initial separation, research material was moved into a sibling `Orqis Research/` folder outside this Git repository and must be backed up or versioned separately. A fresh product clone does not need it.

| Previous product path | Research workspace path |
|---|---|
| `experiments/` including existing results | `experiments/` |
| `packages/orqis_core/bench/` *(pre-Rust Python tree)* | `packages/orqis_research/bench/` |
| `apps/api/routes/experiments.py` *(pre-Rust Python tree)* | `packages/orqis_research/api/routes.py` |
| `tests/test_bench.py`, `tests/test_experiments_api.py` | `tests/` |
| Research Lab pages and store | `archive/desktop/` |
| Original README with measurements and benchmark notes | `archive/product-readme-before-extraction.md` |

The product codebase in `crates/` does not import any research modules, and `Packager.toml` packages only product crates, configs, and runtime libraries. Adaptive routing, residency policies, profiling, and their tests stay in Orqis (`crates/orqis-core`) because they power normal product behavior.

The original Python/FastAPI and Electron/React product implementation is archived under [`legacy/`](../legacy/README.md) for reference. Local models, `.orqis/`, Cargo `target/`, and packaging outputs stay gitignored.
