# AjelixCode Harness Benchmarking

Two ways to benchmark `ajelix-run` on the four FrontierHarness Eval v1.1 metrics
(**Pass Rate**, **Cost / Pass**, **KV Cache Hit Rate**, **Time / Pass**):

## 1. Local Zero-Docker Smoke Benchmark (Windows / macOS / Linux)

Runs 6 self-contained, deterministically graded tasks targeting the exact harness
bottlenecks (large-file reads, noisy build logs, cross-file regex refactor,
multi-step debugging, >60s command handoff, and hung-process recovery):

```powershell
# Fast 4-task baseline
python bench/local/run_bench.py --label baseline --model <model> --base-url <url> --fast

# Full 6-task suite (includes 65s handoff + hang recovery)
python bench/local/run_bench.py --label baseline --model <model> --base-url <url>

# Compare before vs. after
python bench/local/run_bench.py --compare bench/results/baseline.json bench/results/wave1.json
```

## 2. Official FrontierHarness Eval v1.1 via Harbor (Docker required)

1. Build the Linux `ajelix-run` binary:
   ```bash
   docker build -f bench/harbor/Dockerfile.linux-build --output bench/bin .
   ```
2. Install Harbor (`uv tool install harbor`) and run against FrontierHarness Eval v1.1:
   ```bash
   harbor run \
     -d frontier-harness-eval/frontier-harness-eval@v1.1.0 \
     --agent-import-path bench.harbor.ajelix_agent:AjelixCodeAgent \
     -m openai/gpt-5.4 \
     -l 10
   ```
