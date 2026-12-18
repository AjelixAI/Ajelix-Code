"""Harbor agent adapter for AjelixCode (`ajelix-run`).

Usage with FrontierHarness Eval v1.1:
    harbor run \\
      -d frontier-harness-eval/frontier-harness-eval@v1.1.0 \\
      --agent-import-path bench.harbor.ajelix_agent:AjelixCodeAgent \\
      -m openai/gpt-5.4 \\
      -l 10

Environment variables:
    AJELIX_RUN_LINUX_BIN   Path to Linux `ajelix-run` binary on the host
                           (built via `bench/harbor/Dockerfile.linux-build`).
                           Defaults to `<repo>/bench/bin/ajelix-run-linux`.
    AJELIX_BASE_URL        OpenAI-compatible base URL (defaults based on model
                           provider or OPENAI_BASE_URL).
    AJELIX_API_KEY         API key (falls back to OPENAI_API_KEY /
                           ANTHROPIC_API_KEY / OPENROUTER_API_KEY).
    AJELIX_MAX_TURNS       Turn budget per task (default: 150).
    AJELIX_TIMEOUT_SECONDS Wall-clock timeout per task in seconds (default: 1800).
    AJELIX_REASONING_EFFORT Optional reasoning effort (e.g. "medium", "high").
"""

from __future__ import annotations

import json
import os
import shlex
from pathlib import Path
from typing import Any

from harbor.agents.base import BaseAgent
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext

DEFAULT_LINUX_BIN = Path(__file__).resolve().parents[1] / "bin" / "ajelix-run-linux"


def _resolve_provider_defaults(model_name: str) -> tuple[str, str, str]:
    """Return (base_url, api_model, api_key) from Harbor's `provider/model` slug."""
    slug = (model_name or "").strip()
    provider, _, raw_model = slug.partition("/")
    if not raw_model:
        raw_model = slug
        provider = ""

    provider_l = provider.lower()
    base_url = os.environ.get("AJELIX_BASE_URL") or os.environ.get("OPENAI_BASE_URL")
    if not base_url:
        if provider_l == "openrouter":
            base_url = "https://openrouter.ai/api/v1"
        elif provider_l == "anthropic":
            base_url = "https://api.anthropic.com/v1"
        else:
            base_url = "https://api.openai.com/v1"

    api_key = (
        os.environ.get("AJELIX_API_KEY")
        or (os.environ.get("OPENROUTER_API_KEY") if provider_l == "openrouter" else None)
        or (os.environ.get("ANTHROPIC_API_KEY") if provider_l == "anthropic" else None)
        or os.environ.get("OPENAI_API_KEY")
        or os.environ.get("OPENROUTER_API_KEY")
        or os.environ.get("ANTHROPIC_API_KEY")
        or ""
    )
    api_model = slug if provider_l == "openrouter" else raw_model
    return base_url, api_model, api_key


class AjelixCodeAgent(BaseAgent):
    """Runs the headless `ajelix-run` binary inside Harbor task containers."""

    @staticmethod
    def name() -> str:
        return "ajelix-code"

    def version(self) -> str | None:
        return "0.15.10"

    async def setup(self, environment: BaseEnvironment) -> None:
        bin_path = Path(os.environ.get("AJELIX_RUN_LINUX_BIN") or DEFAULT_LINUX_BIN)
        if not bin_path.is_file():
            raise FileNotFoundError(
                f"Linux ajelix-run binary not found at {bin_path}. "
                "Build it with: docker build -f bench/harbor/Dockerfile.linux-build "
                "--output bench/bin ."
            )
        await environment.upload_file(bin_path, "/usr/local/bin/ajelix-run")
        await environment.exec("chmod +x /usr/local/bin/ajelix-run")

    async def run(
        self,
        instruction: str,
        environment: BaseEnvironment,
        context: AgentContext,
    ) -> None:
        base_url, api_model, api_key = _resolve_provider_defaults(self.model_name or "")
        max_turns = int(os.environ.get("AJELIX_MAX_TURNS", "150"))
        timeout_seconds = int(os.environ.get("AJELIX_TIMEOUT_SECONDS", "1800"))
        context_window = int(os.environ.get("AJELIX_CONTEXT_WINDOW", "200000"))
        max_tokens = int(os.environ.get("AJELIX_MAX_TOKENS", "16384"))
        reasoning_effort = os.environ.get("AJELIX_REASONING_EFFORT") or None

        config = {
            "base_url": base_url,
            "model": api_model,
            "max_tokens": max_tokens,
            "context_window": context_window,
            "max_turns": max_turns,
            "timeout_seconds": timeout_seconds,
        }
        if reasoning_effort:
            config["reasoning_effort"] = reasoning_effort

        work_root = "/tmp/ajelix-bench"
        await environment.exec(
            f"mkdir -p {work_root}/state {work_root}/trace"
        )

        # Write config and prompt inside the container without leaking api_key to disk.
        config_b64 = __import__("base64").b64encode(
            json.dumps(config).encode("utf-8")
        ).decode("ascii")
        prompt_b64 = __import__("base64").b64encode(
            instruction.encode("utf-8")
        ).decode("ascii")
        await environment.exec(
            f"printf %s {shlex.quote(config_b64)} | base64 -d > {work_root}/config.json && "
            f"printf %s {shlex.quote(prompt_b64)} | base64 -d > {work_root}/prompt.txt"
        )

        # Detect container working directory (Harbor task workspace).
        pwd_res = await environment.exec("pwd")
        workspace_dir = (pwd_res.stdout or "/app").strip() or "/app"

        env_vars = {
            "AJELIX_API_KEY": api_key,
            "RUST_LOG": os.environ.get("AJELIX_RUST_LOG", "warn"),
        }
        cmd = (
            f"/usr/local/bin/ajelix-run "
            f"--config {work_root}/config.json "
            f"--prompt {work_root}/prompt.txt "
            f"--workspace {shlex.quote(workspace_dir)} "
            f"--state {work_root}/state "
            f"--trace {work_root}/trace"
        )
        await environment.exec(cmd, env=env_vars, timeout_sec=timeout_seconds + 60)

        # Persist full trajectory files into Harbor's host logs_dir for
        # post-mortem turn-by-turn inspection.
        if getattr(self, "logs_dir", None):
            self.logs_dir.mkdir(parents=True, exist_ok=True)
            for fname in ("events.jsonl", "summary.json", "answer.txt"):
                try:
                    await environment.download_file(
                        f"{work_root}/trace/{fname}",
                        self.logs_dir / fname,
                    )
                except Exception:
                    pass

        # Populate Harbor's AgentContext from summary.json so FrontierHarness
        # scores Cost/pass, KV Cache Hit Rate, and Token counts accurately.
        summary_res = await environment.exec(f"cat {work_root}/trace/summary.json")
        if summary_res.stdout:
            try:
                summary = json.loads(summary_res.stdout)
                context.n_input_tokens = int(summary.get("total_prompt_tokens", 0))
                context.n_output_tokens = int(summary.get("total_completion_tokens", 0))
                context.n_cache_tokens = int(summary.get("total_cached_tokens", 0))
                cost = summary.get("total_cost_usd")
                if cost is not None:
                    context.cost_usd = float(cost)
                context.metadata = {
                    **(context.metadata or {}),
                    "ajelix_status": summary.get("status"),
                    "ajelix_turns": summary.get("turns"),
                    "ajelix_tool_calls": summary.get("tool_calls"),
                    "ajelix_tool_errors": summary.get("tool_errors"),
                    "ajelix_cache_hit_ratio": summary.get("cache_hit_ratio"),
                    "ajelix_seconds": summary.get("seconds"),
                }
            except Exception:
                pass
