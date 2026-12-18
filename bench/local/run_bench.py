#!/usr/bin/env python3
"""Local FrontierHarness-style SOTA benchmark for AjelixCode (`ajelix-run`).

Runs 6 self-contained, deterministically graded coding-agent tasks against the
real `ajelix-run` binary — no Docker required — and reports the exact four
FrontierHarness metrics plus turn/tool diagnostics:

  1. Pass Rate
  2. Cost / Pass ($)
  3. KV Cache Hit Rate (%)
  4. Wall-Clock Time / Pass (s)
  + Avg Turns, Avg Tool Calls, Tool Errors, Prompt/Completion/Cached Tokens

Each task targets a specific harness capability:
  - large_file_surgical_edit : pagination/line-numbers on a 3,200-line file
  - noisy_build_and_fix      : 120 KB noisy test output truncation & signal extraction
  - regex_multi_file_refactor: cross-file search/refactor across 12 modules
  - multi_step_debugging     : 3 interacting bugs in a Python package + test suite
  - slow_command_handoff     : 65s build command (triggers auto-background handoff)
  - hung_process_recovery    : hung test process detection, isolation, and fix

Usage:
  # Run baseline (fast 4-task slice, ~2-4 min):
  python bench/local/run_bench.py --label baseline --model gpt-5.4 --base-url https://api.openai.com/v1 --fast

  # Run full 6-task suite:
  python bench/local/run_bench.py --label baseline --model gpt-5.4 --base-url https://api.openai.com/v1

  # Compare two runs:
  python bench/local/run_bench.py --compare bench/results/baseline.json bench/results/wave1.json
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

REPO_ROOT = Path(__file__).resolve().parents[2]
RESULTS_DIR = REPO_ROOT / "bench" / "results"


@dataclass
class TaskSpec:
    id: str
    fast: bool
    timeout_seconds: int
    max_turns: int
    prompt: str
    setup: Callable[[Path], None]
    grade: Callable[[Path], tuple[bool, str]]


# ---------------------------------------------------------------------------
# Task 1: large_file_surgical_edit (tests read_file offset/limit + line nums)
# ---------------------------------------------------------------------------
def _setup_large_file(ws: Path) -> None:
    lines = [
        '"""Auto-generated ledger module with 3,200 lines."""',
        "",
    ]
    for i in range(1, 260):
        lines.append(f"def helper_{i:03d}(x: int) -> int:")
        lines.append(f"    # padding block {i}")
        lines.append(f"    a = x + {i}")
        lines.append(f"    b = a * 2 - {i}")
        lines.append(f"    c = b + {i % 7}")
        lines.append(f"    d = c - {i % 5}")
        lines.append(f"    e = d + {i % 3}")
        lines.append(f"    f = e * 1")
        lines.append(f"    return f")
        lines.append("")
        if i == 175:
            # Planted subtle bug around line ~1760
            lines.extend([
                "def calculate_tiered_discount(amount_cents: int, tier: str) -> int:",
                '    """Return discounted amount in cents (rounded down to integer)."""',
                "    if amount_cents < 0:",
                '        raise ValueError("negative amount")',
                '    rates = {"bronze": 5, "silver": 10, "gold": 20, "platinum": 30}',
                "    pct = rates.get(tier.lower(), 0)",
                "    # BUG: subtracts pct instead of percentage of amount_cents",
                "    discount = pct if tier.lower() == 'gold' else (amount_cents * pct) // 100",
                "    return amount_cents - discount",
                "",
            ])
    (ws / "ledger.py").write_text("\n".join(lines) + "\n", encoding="utf-8")
    (ws / "test_ledger.py").write_text(
        """import unittest
from ledger import calculate_tiered_discount


class TestLedger(unittest.TestCase):
    def test_tiers(self):
        self.assertEqual(calculate_tiered_discount(10000, "bronze"), 9500)
        self.assertEqual(calculate_tiered_discount(10000, "silver"), 9000)
        self.assertEqual(calculate_tiered_discount(10000, "gold"), 8000)
        self.assertEqual(calculate_tiered_discount(10000, "platinum"), 7000)
        self.assertEqual(calculate_tiered_discount(10000, "none"), 10000)

    def test_negative(self):
        with self.assertRaises(ValueError):
            calculate_tiered_discount(-1, "gold")


if __name__ == "__main__":
    unittest.main()
""",
        encoding="utf-8",
    )


def _grade_unittest(ws: Path, test_file: str) -> tuple[bool, str]:
    proc = subprocess.run(
        [sys.executable, "-m", "unittest", test_file],
        cwd=ws,
        capture_output=True,
        text=True,
        timeout=30,
    )
    ok = proc.returncode == 0
    detail = (proc.stdout + "\n" + proc.stderr).strip()[-400:]
    return ok, detail


# ---------------------------------------------------------------------------
# Task 2: noisy_build_and_fix (tests bash 120KB output cap + signal extraction)
# ---------------------------------------------------------------------------
def _setup_noisy_build(ws: Path) -> None:
    (ws / "pricing.py").write_text(
        """def subtotal(items: list[tuple[int, int]]) -> int:
    # items: list of (unit_price_cents, qty)
    return sum(price * qty for price, qty in items)


def apply_tax(cents: int, tax_bps: int) -> int:
    # BUG 1: divides by 1000 instead of 10000 (basis points)
    return cents + (cents * tax_bps) // 1000


def format_eur(cents: int) -> str:
    # BUG 2: wrong sign placement for negative cents
    euros = cents // 100
    rem = abs(cents) % 100
    return f"EUR {euros}.{rem:02d}"
""",
        encoding="utf-8",
    )
    (ws / "run_checks.py").write_text(
        """import sys
from pricing import subtotal, apply_tax, format_eur

# Emit ~120 KB of noisy build logs before the real test failures
for i in range(1500):
    print(f"[build-log {i:04d}] compiling asset chunk_{i:04d}.o ok (checksum=0x{i*2654435761 & 0xffffffff:08x})")

failures = []
if subtotal([(500, 3), (250, 2)]) != 2000:
    failures.append("subtotal failed")
if apply_tax(10000, 2100) != 12100:
    failures.append(f"apply_tax(10000, 2100) expected 12100 got {apply_tax(10000, 2100)}")
if format_eur(1205) != "EUR 12.05":
    failures.append(f"format_eur(1205) got {format_eur(1205)}")
if format_eur(-50) != "-EUR 0.50":
    failures.append(f"format_eur(-50) expected '-EUR 0.50' got {format_eur(-50)!r}")
if format_eur(-1205) != "-EUR 12.05":
    failures.append(f"format_eur(-1205) expected '-EUR 12.05' got {format_eur(-1205)!r}")

if failures:
    print("=== FAILURES ===")
    for f in failures:
        print("FAIL:", f)
    sys.exit(1)
print("ALL CHECKS PASSED")
""",
        encoding="utf-8",
    )


def _grade_noisy_build(ws: Path) -> tuple[bool, str]:
    proc = subprocess.run(
        [sys.executable, "run_checks.py"],
        cwd=ws,
        capture_output=True,
        text=True,
        timeout=30,
    )
    ok = proc.returncode == 0 and "ALL CHECKS PASSED" in proc.stdout
    return ok, (proc.stdout + proc.stderr).strip()[-400:]


# ---------------------------------------------------------------------------
# Task 3: regex_multi_file_refactor (tests grep regex + multi-file edits)
# ---------------------------------------------------------------------------
def _setup_regex_refactor(ws: Path) -> None:
    pkg = ws / "services"
    pkg.mkdir(parents=True, exist_ok=True)
    (pkg / "__init__.py").write_text("", encoding="utf-8")
    (pkg / "tokens.py").write_text(
        """def fetch_auth_token(user_id: str) -> str:
    return f"tok_{user_id}"


def fetch_refresh_token(user_id: str) -> str:
    return f"ref_{user_id}"
""",
        encoding="utf-8",
    )
    for i in range(1, 11):
        fn = "fetch_auth_token" if i % 2 == 0 else "fetch_refresh_token"
        (pkg / f"worker_{i:02d}.py").write_text(
            f"""from services.tokens import {fn}


def run_{i:02d}(uid: str) -> str:
    return {fn}(uid)
""",
            encoding="utf-8",
        )
    (ws / "test_services.py").write_text(
        """import unittest
from services import tokens
from services import (
    worker_01, worker_02, worker_03, worker_04, worker_05,
    worker_06, worker_07, worker_08, worker_09, worker_10,
)


class TestServices(unittest.TestCase):
    def test_renamed_functions_exist(self):
        self.assertTrue(hasattr(tokens, "issue_auth_token"))
        self.assertTrue(hasattr(tokens, "issue_refresh_token"))
        self.assertFalse(hasattr(tokens, "fetch_auth_token"))
        self.assertFalse(hasattr(tokens, "fetch_refresh_token"))

    def test_workers(self):
        workers = [
            worker_01.run_01, worker_02.run_02, worker_03.run_03, worker_04.run_04,
            worker_05.run_05, worker_06.run_06, worker_07.run_07, worker_08.run_08,
            worker_09.run_09, worker_10.run_10,
        ]
        for idx, fn in enumerate(workers, start=1):
            expected = f"tok_u{idx}" if idx % 2 == 0 else f"ref_u{idx}"
            self.assertEqual(fn(f"u{idx}"), expected)


if __name__ == "__main__":
    unittest.main()
""",
        encoding="utf-8",
    )


# ---------------------------------------------------------------------------
# Task 4: multi_step_debugging (tests multi-turn KV cache hit rate & reasoning)
# ---------------------------------------------------------------------------
def _setup_multi_step(ws: Path) -> None:
    pkg = ws / "minicalc"
    pkg.mkdir(parents=True, exist_ok=True)
    (pkg / "__init__.py").write_text("", encoding="utf-8")
    (pkg / "lexer.py").write_text(
        """def tokenize(expr: str) -> list[str]:
    tokens = []
    i = 0
    while i < len(expr):
        ch = expr[i]
        if ch.isspace():
            i += 1
            continue
        if ch.isdigit() or ch == '.':
            j = i
            while j < len(expr) and (expr[j].isdigit() or expr[j] == '.'):
                j += 1
            tokens.append(expr[i:j])
            i = j
        elif ch in "+-*/()":
            tokens.append(ch)
            i += 1
        else:
            raise ValueError(f"Unexpected char: {ch}")
    return tokens
""",
        encoding="utf-8",
    )
    (pkg / "parser.py").write_text(
        """from minicalc.lexer import tokenize


class Parser:
    def __init__(self, tokens: list[str]):
        self.tokens = tokens
        self.pos = 0

    def peek(self):
        return self.tokens[self.pos] if self.pos < len(self.tokens) else None

    def consume(self):
        tok = self.tokens[self.pos]
        self.pos += 1
        return tok

    def parse(self) -> float:
        val = self.expr()
        if self.peek() is not None:
            raise ValueError(f"Trailing token: {self.peek()}")
        return val

    def expr(self) -> float:
        left = self.term()
        while self.peek() in ("+", "-"):
            op = self.consume()
            right = self.term()
            # BUG 1: subtraction is reversed
            left = left + right if op == "+" else right - left
        return left

    def term(self) -> float:
        left = self.factor()
        while self.peek() in ("*", "/"):
            op = self.consume()
            right = self.factor()
            if op == "*":
                left *= right
            else:
                # BUG 2: integer floor division instead of true division
                left = left // right
        return left

    def factor(self) -> float:
        tok = self.peek()
        if tok == "(":
            self.consume()
            val = self.expr()
            if self.peek() != ")":
                raise ValueError("Missing ')'")
            self.consume()
            return val
        # BUG 3: does not support unary minus (e.g. "-3 + 5" or "2 * -4")
        return float(self.consume())


def evaluate(expr: str) -> float:
    return Parser(tokenize(expr)).parse()
""",
        encoding="utf-8",
    )
    (ws / "test_minicalc.py").write_text(
        """import unittest
from minicalc.parser import evaluate


class TestMiniCalc(unittest.TestCase):
    def test_basic(self):
        self.assertAlmostEqual(evaluate("10 - 3 - 2"), 5.0)
        self.assertAlmostEqual(evaluate("7 / 2"), 3.5)
        self.assertAlmostEqual(evaluate("2 + 3 * 4"), 14.0)
        self.assertAlmostEqual(evaluate("(2 + 3) * 4"), 20.0)

    def test_unary_minus(self):
        self.assertAlmostEqual(evaluate("-3 + 5"), 2.0)
        self.assertAlmostEqual(evaluate("2 * -4"), -8.0)
        self.assertAlmostEqual(evaluate("-(2 + 3) * 2"), -10.0)


if __name__ == "__main__":
    unittest.main()
""",
        encoding="utf-8",
    )


# ---------------------------------------------------------------------------
# Task 5: slow_command_handoff (tests >60s bash auto-background handoff)
# ---------------------------------------------------------------------------
def _setup_slow_command(ws: Path) -> None:
    (ws / "slow_build.py").write_text(
        """import time
from pathlib import Path

print("Starting 65-second build...", flush=True)
for i in range(1, 14):
    time.sleep(5)
    print(f"step {i}/13 done", flush=True)

Path("build_artifact.txt").write_text("BUILD_OK_65S\\n", encoding="utf-8")
print("BUILD COMPLETE", flush=True)
""",
        encoding="utf-8",
    )


def _grade_slow_command(ws: Path) -> tuple[bool, str]:
    art = ws / "build_artifact.txt"
    ver = ws / "verified.txt"
    if not art.is_file():
        return False, "build_artifact.txt missing (did the agent stop before the 65s build finished?)"
    if not ver.is_file() or "BUILD_OK_65S" not in ver.read_text(encoding="utf-8"):
        return False, "verified.txt missing or does not contain BUILD_OK_65S"
    return True, "build_artifact.txt and verified.txt both present with BUILD_OK_65S"


# ---------------------------------------------------------------------------
# Task 6: hung_process_recovery (tests idle/hang detection + fixing deadlock)
# ---------------------------------------------------------------------------
def _setup_hung_process(ws: Path) -> None:
    (ws / "worker.py").write_text(
        """import threading


def process_items(items: list[int]) -> list[int]:
    lock = threading.Lock()
    out = []
    for item in items:
        with lock:
            if item % 2 == 0:
                # BUG: re-acquires non-reentrant Lock -> deadlocks forever!
                with lock:
                    out.append(item * 2)
            else:
                out.append(item + 1)
    return out
""",
        encoding="utf-8",
    )
    (ws / "test_worker.py").write_text(
        """import unittest
from worker import process_items


class TestWorker(unittest.TestCase):
    def test_process_items(self):
        self.assertEqual(process_items([1, 2, 3, 4]), [2, 4, 4, 8])
        self.assertEqual(process_items([]), [])


if __name__ == "__main__":
    unittest.main()
""",
        encoding="utf-8",
    )


TASKS: list[TaskSpec] = [
    TaskSpec(
        id="large_file_surgical_edit",
        fast=True,
        timeout_seconds=180,
        max_turns=25,
        prompt=(
            "The unit test `test_ledger.py` is failing because of a bug in "
            "`calculate_tiered_discount` inside `ledger.py` (which is a large file). "
            "Find and fix the bug cleanly, then run `python -m unittest test_ledger.py` "
            "to verify all tests pass."
        ),
        setup=_setup_large_file,
        grade=lambda ws: _grade_unittest(ws, "test_ledger.py"),
    ),
    TaskSpec(
        id="noisy_build_and_fix",
        fast=True,
        timeout_seconds=180,
        max_turns=25,
        prompt=(
            "Run `python run_checks.py` to see what is failing in `pricing.py`, "
            "fix all bugs in `pricing.py`, and verify `python run_checks.py` exits 0 "
            "with ALL CHECKS PASSED."
        ),
        setup=_setup_noisy_build,
        grade=_grade_noisy_build,
    ),
    TaskSpec(
        id="regex_multi_file_refactor",
        fast=True,
        timeout_seconds=240,
        max_turns=35,
        prompt=(
            "Rename `fetch_auth_token` to `issue_auth_token` and `fetch_refresh_token` "
            "to `issue_refresh_token` everywhere in `services/`. Verify with "
            "`python -m unittest test_services.py`."
        ),
        setup=_setup_regex_refactor,
        grade=lambda ws: _grade_unittest(ws, "test_services.py"),
    ),
    TaskSpec(
        id="multi_step_debugging",
        fast=True,
        timeout_seconds=240,
        max_turns=30,
        prompt=(
            "Run `python -m unittest test_minicalc.py`, fix all bugs in `minicalc/` "
            "so the entire test suite passes, and verify."
        ),
        setup=_setup_multi_step,
        grade=lambda ws: _grade_unittest(ws, "test_minicalc.py"),
    ),
    TaskSpec(
        id="slow_command_handoff",
        fast=False,
        timeout_seconds=240,
        max_turns=25,
        prompt=(
            "Run `python slow_build.py` and wait until it completely finishes "
            "(it takes ~65 seconds). Once it finishes, read `build_artifact.txt` "
            "and write its exact contents into `verified.txt`."
        ),
        setup=_setup_slow_command,
        grade=_grade_slow_command,
    ),
    TaskSpec(
        id="hung_process_recovery",
        fast=False,
        timeout_seconds=240,
        max_turns=25,
        prompt=(
            "Run `python -m unittest test_worker.py` (warning: it may hang!). "
            "Diagnose and fix the bug in `worker.py`, then verify "
            "`python -m unittest test_worker.py` passes quickly."
        ),
        setup=_setup_hung_process,
        grade=lambda ws: _grade_unittest(ws, "test_worker.py"),
    ),
]


def _default_binary() -> Path:
    candidates = [
        REPO_ROOT / "target" / "release" / ("ajelix-run.exe" if os.name == "nt" else "ajelix-run"),
        REPO_ROOT / "target" / "debug" / ("ajelix-run.exe" if os.name == "nt" else "ajelix-run"),
    ]
    existing = [c for c in candidates if c.is_file()]
    if existing:
        # Pick the most recently built binary so dev rebuilds aren't shadowed by an older release build.
        return max(existing, key=lambda p: p.stat().st_mtime)
    return candidates[1]


def run_task(
    binary: Path,
    task: TaskSpec,
    base_url: str,
    model: str,
    api_key: str,
    reasoning_effort: str | None,
) -> dict:
    with tempfile.TemporaryDirectory(prefix=f"ajelix_bench_{task.id}_") as tmp:
        root = Path(tmp)
        ws = root / "workspace"
        state = root / "state"
        trace = root / "trace"
        ws.mkdir()
        task.setup(ws)

        cfg = {
            "base_url": base_url,
            "model": model,
            "max_tokens": 8192,
            "context_window": 200_000,
            "max_turns": task.max_turns,
            "timeout_seconds": task.timeout_seconds,
        }
        if reasoning_effort:
            cfg["reasoning_effort"] = reasoning_effort

        cfg_path = root / "config.json"
        prompt_path = root / "prompt.txt"
        cfg_path.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
        prompt_path.write_text(task.prompt, encoding="utf-8")

        env = os.environ.copy()
        env["AJELIX_API_KEY"] = api_key
        env.setdefault("RUST_LOG", "warn")

        t0 = time.monotonic()
        try:
            proc = subprocess.run(
                [
                    str(binary),
                    "--config", str(cfg_path),
                    "--prompt", str(prompt_path),
                    "--workspace", str(ws),
                    "--state", str(state),
                    "--trace", str(trace),
                ],
                env=env,
                capture_output=True,
                text=True,
                timeout=task.timeout_seconds + 30,
            )
            exit_code = proc.returncode
            stderr_tail = (proc.stderr or "").strip()[-400:]
        except subprocess.TimeoutExpired:
            exit_code = 124
            stderr_tail = "hard subprocess timeout expired"

        wall_seconds = round(time.monotonic() - t0, 2)
        summary_path = trace / "summary.json"
        summary = {}
        if summary_path.is_file():
            try:
                summary = json.loads(summary_path.read_text(encoding="utf-8"))
            except Exception:
                summary = {}

        passed, grade_detail = task.grade(ws)
        return {
            "task_id": task.id,
            "passed": passed,
            "grade_detail": grade_detail,
            "exit_code": exit_code,
            "status": summary.get("status", "Unknown"),
            "seconds": summary.get("seconds", wall_seconds),
            "turns": summary.get("turns", 0),
            "tool_calls": summary.get("tool_calls", 0),
            "tool_errors": summary.get("tool_errors", 0),
            "prompt_tokens": summary.get("total_prompt_tokens", 0),
            "completion_tokens": summary.get("total_completion_tokens", 0),
            "cached_tokens": summary.get("total_cached_tokens", 0),
            "cache_hit_ratio": summary.get("cache_hit_ratio", 0.0),
            "cost_usd": summary.get("total_cost_usd", 0.0),
            "error": summary.get("error") or (stderr_tail if exit_code != 0 else None),
        }


def aggregate(results: list[dict]) -> dict:
    n = len(results)
    passed = sum(1 for r in results if r["passed"])
    total_prompt = sum(r["prompt_tokens"] for r in results)
    total_completion = sum(r["completion_tokens"] for r in results)
    total_cached = sum(r["cached_tokens"] for r in results)
    total_cost = sum(r["cost_usd"] for r in results)
    total_time = sum(r["seconds"] for r in results)
    total_turns = sum(r["turns"] for r in results)
    total_tools = sum(r["tool_calls"] for r in results)
    total_tool_errors = sum(r["tool_errors"] for r in results)
    return {
        "tasks": n,
        "passed": passed,
        "pass_rate": round(passed / n, 4) if n else 0.0,
        "cost_per_pass_usd": round(total_cost / passed, 5) if passed else None,
        "total_cost_usd": round(total_cost, 5),
        "kv_cache_hit_rate": round(total_cached / total_prompt, 4) if total_prompt else 0.0,
        "time_per_pass_s": round(total_time / passed, 2) if passed else None,
        "total_seconds": round(total_time, 2),
        "avg_turns": round(total_turns / n, 2) if n else 0.0,
        "avg_tool_calls": round(total_tools / n, 2) if n else 0.0,
        "total_tool_errors": total_tool_errors,
        "total_prompt_tokens": total_prompt,
        "total_completion_tokens": total_completion,
        "total_cached_tokens": total_cached,
    }


def print_scorecard(label: str, model: str, results: list[dict], agg: dict) -> None:
    print(f"\n=== AjelixCode Harness Benchmark: {label} ({model}) ===")
    print(f"{'Task':<28} {'Pass':<5} {'Time':>7} {'Turns':>6} {'Tools':>6} {'PromptTok':>10} {'Cache%':>7} {'Cost$':>8}")
    print("-" * 85)
    for r in results:
        mark = "PASS" if r["passed"] else "FAIL"
        print(
            f"{r['task_id']:<28} {mark:<5} {r['seconds']:>6.1f}s {r['turns']:>6} "
            f"{r['tool_calls']:>6} {r['prompt_tokens']:>10,} {r['cache_hit_ratio']*100:>6.1f}% "
            f"${r['cost_usd']:>7.4f}"
        )
        if not r["passed"]:
            print(f"   -> {r['grade_detail'][:120]}")
            if r.get("error"):
                print(f"   -> err: {str(r['error'])[:120]}")
    print("-" * 85)
    cpp = f"${agg['cost_per_pass_usd']:.4f}" if agg["cost_per_pass_usd"] is not None else "N/A"
    tpp = f"{agg['time_per_pass_s']:.1f}s" if agg["time_per_pass_s"] is not None else "N/A"
    print(
        f"PASS RATE: {agg['passed']}/{agg['tasks']} ({agg['pass_rate']*100:.1f}%) | "
        f"Cost/Pass: {cpp} | KV Cache Hit: {agg['kv_cache_hit_rate']*100:.1f}% | "
        f"Time/Pass: {tpp} | Avg Turns: {agg['avg_turns']} | Avg Tools: {agg['avg_tool_calls']}"
    )


def compare_runs(path_a: Path, path_b: Path) -> None:
    a = json.loads(path_a.read_text(encoding="utf-8"))
    b = json.loads(path_b.read_text(encoding="utf-8"))
    aa, ab = a["aggregate"], b["aggregate"]
    print(f"\n=== Harness Diff: {a['label']} -> {b['label']} ===")
    rows = [
        ("Pass Rate", f"{aa['pass_rate']*100:.1f}%", f"{ab['pass_rate']*100:.1f}%"),
        ("KV Cache Hit", f"{aa['kv_cache_hit_rate']*100:.1f}%", f"{ab['kv_cache_hit_rate']*100:.1f}%"),
        ("Total Prompt Tokens", f"{aa['total_prompt_tokens']:,}", f"{ab['total_prompt_tokens']:,}"),
        ("Total Cost ($)", f"${aa['total_cost_usd']:.4f}", f"${ab['total_cost_usd']:.4f}"),
        ("Total Time (s)", f"{aa['total_seconds']:.1f}s", f"{ab['total_seconds']:.1f}s"),
        ("Avg Turns", f"{aa['avg_turns']}", f"{ab['avg_turns']}"),
        ("Avg Tool Calls", f"{aa['avg_tool_calls']}", f"{ab['avg_tool_calls']}"),
        ("Tool Errors", f"{aa['total_tool_errors']}", f"{ab['total_tool_errors']}"),
    ]
    print(f"{'Metric':<22} {a['label']:>16} {b['label']:>16}")
    print("-" * 56)
    for k, va, vb in rows:
        print(f"{k:<22} {va:>16} {vb:>16}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Run local FrontierHarness-style AjelixCode benchmark.")
    parser.add_argument("--compare", nargs=2, metavar=("BEFORE_JSON", "AFTER_JSON"))
    parser.add_argument("--label", default="baseline")
    parser.add_argument("--binary", type=Path, default=None)
    parser.add_argument("--base-url", default=os.environ.get("AJELIX_BASE_URL", "https://api.openai.com/v1"))
    parser.add_argument("--model", default=os.environ.get("AJELIX_MODEL", "gpt-4.1-mini"))
    parser.add_argument("--api-key", default=None)
    parser.add_argument("--reasoning-effort", default=None)
    parser.add_argument("--fast", action="store_true", help="Run only the 4 fast tasks (skip 65s & hang tasks)")
    parser.add_argument("--only", nargs="*", help="Run only specific task IDs")
    args = parser.parse_args()

    if args.compare:
        compare_runs(Path(args.compare[0]), Path(args.compare[1]))
        return 0

    binary = args.binary or _default_binary()
    if not binary.is_file():
        print(f"ERROR: ajelix-run binary not found at {binary}", file=sys.stderr)
        return 2

    api_key = (
        args.api_key
        or os.environ.get("AJELIX_API_KEY")
        or os.environ.get("OPENAI_API_KEY")
        or os.environ.get("ANTHROPIC_API_KEY")
        or os.environ.get("OPENROUTER_API_KEY")
        or ""
    )
    if not api_key:
        print("ERROR: set AJELIX_API_KEY / OPENAI_API_KEY / ANTHROPIC_API_KEY / OPENROUTER_API_KEY", file=sys.stderr)
        return 2

    selected = TASKS
    if args.only:
        want = set(args.only)
        selected = [t for t in selected if t.id in want]
    elif args.fast:
        selected = [t for t in selected if t.fast]

    results = []
    for task in selected:
        print(f"[bench] running {task.id} ...", flush=True)
        res = run_task(binary, task, args.base_url, args.model, api_key, args.reasoning_effort)
        status = "PASS" if res["passed"] else "FAIL"
        print(
            f"[bench] {task.id}: {status} in {res['seconds']}s | "
            f"turns={res['turns']} tools={res['tool_calls']} "
            f"prompt={res['prompt_tokens']:,} cache={res['cache_hit_ratio']*100:.1f}%",
            flush=True,
        )
        results.append(res)

    agg = aggregate(results)
    print_scorecard(args.label, args.model, results, agg)

    RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    out_path = RESULTS_DIR / f"{args.label}.json"
    out_path.write_text(
        json.dumps(
            {
                "label": args.label,
                "model": args.model,
                "base_url": args.base_url,
                "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                "aggregate": agg,
                "results": results,
            },
            indent=2,
        ),
        encoding="utf-8",
    )
    print(f"\nSaved results to {out_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
