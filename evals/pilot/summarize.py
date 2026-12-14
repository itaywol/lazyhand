#!/usr/bin/env python3
"""Summarize one eval-pilot model run from the files run-all.sh writes."""

import json
import re
import sys
from pathlib import Path

RUN_LINE = re.compile(r"^Run (\S+) \(status=(\w+), trace_id=(\S+)\)\s*$", re.MULTILINE)
GRANT_LINE = re.compile(r"^\s+\+\s+(.*\S)\s*$", re.MULTILINE)
PROMOTED_LINE = re.compile(r"^promoted `_drafts/([^`]+)`", re.MULTILINE)


def diagnosis_match(result) -> bool:
    text = result if isinstance(result, str) else json.dumps(result, ensure_ascii=False)
    text = text.lower()
    has_port = bool(re.search(r"target[\s_-]*port", text))
    has_svc = (
        "service/app" in text
        or "svc/app" in text
        or re.search(r"\bservice\s+app\b", text) is not None
        or re.search(r"\bsvc\s+app\b", text) is not None
    )
    return has_port and has_svc


def clean_slug(value) -> str:
    if not isinstance(value, str):
        return ""
    value = value.strip()
    if value in {"", "null", "nil"}:
        return ""
    return value


def parse_run_log(path: Path) -> dict:
    text = path.read_text(errors="replace") if path.is_file() else ""
    run_id = ""
    status = ""
    trace_id = ""
    outputs = None
    error = ""
    start = 0
    for match in RUN_LINE.finditer(text):
        run_id, status, trace_id = match.group(1), match.group(2), match.group(3)
        start = match.end()
    decoder = json.JSONDecoder()
    idx = text.find("{", start)
    while idx != -1:
        try:
            parsed, _end = decoder.raw_decode(text[idx:])
        except json.JSONDecodeError:
            parsed = None
        if isinstance(parsed, dict):
            outputs = parsed
            break
        idx = text.find("{", idx + 1)
    if outputs is None:
        outputs = {}
    for line in text.splitlines():
        if line.startswith("error:"):
            error = line[len("error:") :].strip()
    result = outputs.get("result") if isinstance(outputs, dict) else None
    return {
        "run_id": run_id,
        "status": status,
        "trace_id": trace_id,
        "draft_created": clean_slug(outputs.get("draft_created")) if isinstance(outputs, dict) else "",
        "delegated_to": clean_slug(outputs.get("delegated_to")) if isinstance(outputs, dict) else "",
        "diagnosis_match": diagnosis_match(result) if result is not None else False,
        "mentions_9999": "9999" in json.dumps(result, ensure_ascii=False) if result is not None else False,
        "result": result,
        "error": error,
        "completed": bool(run_id),
    }


def parse_promote_log(path: Path) -> dict:
    if not path.is_file():
        return {"attempted": False, "ok": False, "grants": [], "promoted": []}
    text = path.read_text(errors="replace")
    grants = [match.group(1) for match in GRANT_LINE.finditer(text)]
    promoted = PROMOTED_LINE.findall(text)
    exit_path = path.with_suffix(".exit")
    code = exit_path.read_text().strip() if exit_path.is_file() else ""
    ok = code == "0" and bool(promoted)
    return {"attempted": True, "ok": ok, "exit_code": code, "grants": grants, "promoted": promoted, "log": text[-4000:]}


def _num(value):
    if isinstance(value, bool) or value is None:
        return None
    if isinstance(value, int):
        return value
    if isinstance(value, float) and value.is_integer():
        return int(value)
    return None


def span_usage(attrs: dict):
    usage = attrs.get("usage")
    if isinstance(usage, dict) and (
        "input_tokens" in usage or "output_tokens" in usage or "thinking_tokens" in usage
    ):
        return (
            _num(usage.get("input_tokens")),
            _num(usage.get("output_tokens")),
            _num(usage.get("thinking_tokens")),
        )
    return (
        _num(attrs.get("usage.input_tokens")),
        _num(attrs.get("usage.output_tokens")),
        _num(attrs.get("usage.thinking_tokens")),
    )


def parse_traces(traces: Path) -> dict:
    totals = {
        "input_tokens": 0,
        "output_tokens": 0,
        "thinking_tokens": 0,
        "thinking_present": False,
        "model_span_ms": 0,
        "unknown_agent_spans": 0,
        "by_prompt": {},
        "root_wall_ms": 0,
        "approvals": [],
        "shell_runs": [],
        "harness_runs": [],
        "evolve_slugs": [],
    }
    if not traces.is_dir():
        return totals
    for path in sorted(traces.glob("*.jsonl")):
        for line in path.read_text(errors="replace").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                span = json.loads(line)
            except json.JSONDecodeError:
                continue
            name = span.get("name")
            attrs = span.get("attributes") or {}
            if not isinstance(attrs, dict):
                continue
            duration = span.get("duration_ms") or 0
            if name == "lazyhand.run" and not span.get("parent_span_id"):
                totals["root_wall_ms"] += duration
            if name in {"lazyhand.agent", "lazyhand.judge"}:
                inp, out, thinking = span_usage(attrs)
                if name == "lazyhand.agent" and inp in (None, 0) and out in (None, 0):
                    totals["unknown_agent_spans"] += 1
                else:
                    if inp:
                        totals["input_tokens"] += inp
                    if out:
                        totals["output_tokens"] += out
                    if thinking is not None:
                        totals["thinking_present"] = True
                        totals["thinking_tokens"] += thinking
                    if duration:
                        totals["model_span_ms"] += duration
                    prompt = attrs.get("prompt.name") or "unknown"
                    bucket = totals["by_prompt"].setdefault(
                        prompt, {"input_tokens": 0, "output_tokens": 0, "spans": 0, "duration_ms": 0}
                    )
                    bucket["input_tokens"] += inp or 0
                    bucket["output_tokens"] += out or 0
                    bucket["spans"] += 1
                    bucket["duration_ms"] += duration or 0
                artifact = attrs.get("artifact")
                if isinstance(artifact, dict):
                    slugs = artifact.get("slugs")
                    if isinstance(slugs, list):
                        totals["evolve_slugs"].extend(s for s in slugs if isinstance(s, str) and s)
            if name == "lazyhand.approval":
                totals["approvals"].append(
                    {
                        "outcome": attrs.get("approval.outcome"),
                        "target": attrs.get("target"),
                    }
                )
            if name == "lazyhand.capability" and attrs.get("action.kind") == "shell.run":
                totals["shell_runs"].append(
                    {
                        "verdict": attrs.get("verdict"),
                        "target": attrs.get("target"),
                        "args": attrs.get("args"),
                    }
                )
            if name == "lazyhand.capability" and attrs.get("action.kind") == "harness.run":
                totals["harness_runs"].append(
                    {
                        "verdict": attrs.get("verdict"),
                        "target": attrs.get("target"),
                        "child_run_id": attrs.get("child.run_id"),
                    }
                )
    return totals


def parse_mem(path: Path, windows: list[tuple[int, int]]) -> dict:
    if not path.is_file():
        return {}
    rows = []
    for line in path.read_text().splitlines():
        parts = line.split()
        if len(parts) < 4:
            continue
        try:
            ts, used, swap, total = (int(parts[0]), int(parts[1]), int(parts[2]), int(parts[3]))
        except ValueError:
            continue
        ollama = int(parts[4]) if len(parts) > 4 else 0
        rows.append((ts, used, swap, total, ollama))
    if not rows:
        return {}
    peak = max(rows, key=lambda row: row[1])
    peak_swap = max(row[2] for row in rows)
    peak_ollama = max(row[4] for row in rows)
    during = [row for row in rows if any(start <= row[0] <= end for start, end in windows)]
    peak_during = max(during, key=lambda row: row[1])[1] if during else None
    return {
        "mem_total_mib": round(rows[0][3] / 1024, 1),
        "peak_used_mib": round(peak[1] / 1024, 1),
        "peak_used_during_runs_mib": round(peak_during / 1024, 1) if peak_during is not None else None,
        "peak_swap_mib": round(peak_swap / 1024, 1),
        "peak_ollama_rss_mib": round(peak_ollama / 1024, 1),
    }


def load_iterations(out: Path) -> list[dict]:
    iterations = []
    for path in sorted(out.glob("run-*.log")):
        if not re.fullmatch(r"run-\d+\.log", path.name):
            continue
        index = int(path.stem.split("-")[1])
        parsed = parse_run_log(path)
        wall_path = out / f"run-{index}.wall"
        span_path = out / f"run-{index}.span"
        exit_path = out / f"run-{index}.exit"
        parsed["iteration"] = index
        parsed["wall_s"] = int(wall_path.read_text().strip()) if wall_path.is_file() else None
        parsed["exit_code"] = exit_path.read_text().strip() if exit_path.is_file() else ""
        if span_path.is_file():
            bits = span_path.read_text().split()
            if len(bits) == 2:
                parsed["start_ts"] = int(bits[0])
                parsed["end_ts"] = int(bits[1])
        promote = parse_promote_log(out / f"promote-{index}.log")
        parsed["promote"] = {key: promote[key] for key in ("attempted", "ok", "exit_code", "grants", "promoted") if key in promote}
        iterations.append(parsed)
    return iterations


def tokens_per_s(output_tokens: int, model_span_ms: int):
    if not output_tokens or not model_span_ms:
        return None
    return round(output_tokens / (model_span_ms / 1000), 2)


def build_summary(out: Path) -> dict:
    meta = {}
    meta_path = out / "meta.json"
    if meta_path.is_file():
        meta = json.loads(meta_path.read_text())
    iterations = load_iterations(out)
    windows = [(item["start_ts"], item["end_ts"]) for item in iterations if "start_ts" in item]
    mem = parse_mem(out / "mem.txt", windows)
    traces = parse_traces(out / "traces")
    tps = tokens_per_s(traces["output_tokens"], traces["model_span_ms"])
    wall = sum(item["wall_s"] or 0 for item in iterations)
    promoted = []
    grants = []
    for item in iterations:
        for slug in item["promote"].get("promoted") or []:
            if slug not in promoted:
                promoted.append(slug)
        for grant in item["promote"].get("grants") or []:
            if grant not in grants:
                grants.append(grant)
    show = {}
    if (out / "show.json").is_file():
        try:
            show = json.loads((out / "show.json").read_text())
        except json.JSONDecodeError:
            show = {}
    preflight = (out / "preflight.log").read_text(errors="replace") if (out / "preflight.log").is_file() else ""
    summary = {
        "model": meta.get("model"),
        "model_key": meta.get("model_key"),
        "run_url": meta.get("run_url"),
        "completed": any(item["completed"] for item in iterations),
        "iterations_attempted": len(iterations),
        "iteration_statuses": [item.get("status") or "no-summary" for item in iterations],
        "diagnosis_match": any(item["diagnosis_match"] for item in iterations),
        "promoted": promoted,
        "grants": grants,
        "wall_s": wall,
        "trace_root_wall_ms": traces["root_wall_ms"],
        "input_tokens": traces["input_tokens"],
        "output_tokens": traces["output_tokens"],
        "thinking_tokens": traces["thinking_tokens"] if traces["thinking_present"] else None,
        "thinking_note": (
            "Trace usage has a separate thinking count."
            if traces["thinking_present"]
            else "Traces have no thinking field. output_tokens is Ollama eval_count (prompt_eval_count is input). "
            "eval_count includes thinking tokens when the model thinks; Lazyhand does not split them."
        ),
        "tokens_per_s": tps,
        "tokens_per_s_note": "output tokens divided by lazyhand.agent and lazyhand.judge span time, which includes tool time inside agent spans",
        "by_prompt": traces["by_prompt"],
        "unknown_agent_spans": traces["unknown_agent_spans"],
        "approvals": traces["approvals"],
        "shell_runs": traces["shell_runs"][:40],
        "harness_runs": traces["harness_runs"][:40],
        "evolve_slugs": traces["evolve_slugs"],
        "mem": mem,
        "ollama_thinking_default": show.get("thinking"),
        "context_length": meta.get("context_length"),
        "harness_timeouts_s": meta.get("harness_timeouts_s") or [],
        "patches": meta.get("patches") or [],
        "preflight_ok": "evolve-off patch accepted the input" in preflight,
        "versions": meta.get("versions") or {},
        "iterations": [
            {
                "iteration": item["iteration"],
                "completed": item["completed"],
                "status": item.get("status"),
                "run_id": item.get("run_id"),
                "wall_s": item.get("wall_s"),
                "exit_code": item.get("exit_code"),
                "diagnosis_match": item["diagnosis_match"],
                "mentions_9999": item["mentions_9999"],
                "draft_created": item["draft_created"],
                "delegated_to": item["delegated_to"],
                "error": item.get("error"),
                "result": item.get("result"),
                "promote": item["promote"],
            }
            for item in iterations
        ],
    }
    return summary


def render_markdown(summary: dict) -> str:
    mem = summary.get("mem") or {}
    lines = [
        f"# Eval pilot: {summary.get('model') or 'unknown'}",
        "",
        "| | |",
        "|---|---|",
        f"| Completed | {'yes' if summary['completed'] else 'no'} ({summary['iterations_attempted']} iterations: {', '.join(summary['iteration_statuses']) or 'none'}) |",
        f"| Diagnosis matches T1 | {'yes' if summary['diagnosis_match'] else 'no'} |",
        f"| Promoted | {', '.join(summary['promoted']) or 'none'} |",
        f"| Grants | {'; '.join(summary['grants']) or 'none'} |",
        f"| Peak RAM | {mem.get('peak_used_mib', 'n/a')} MiB used of {mem.get('mem_total_mib', 'n/a')} MiB |",
        f"| Peak RAM during runs | {mem.get('peak_used_during_runs_mib', 'n/a')} MiB |",
        f"| Peak Ollama RSS | {mem.get('peak_ollama_rss_mib', 'n/a')} MiB |",
        f"| Peak swap | {mem.get('peak_swap_mib', 'n/a')} MiB |",
        f"| Tokens/s | {summary['tokens_per_s'] if summary['tokens_per_s'] is not None else 'n/a'} |",
        f"| Wall time | {summary['wall_s']} s |",
        f"| Input tokens | {summary['input_tokens']} |",
        f"| Output tokens | {summary['output_tokens']} |",
        f"| Thinking tokens | {summary['thinking_tokens'] if summary['thinking_tokens'] is not None else 'not in trace'} |",
        f"| Evolve-off input patch | {'accepted' if summary['preflight_ok'] else 'not confirmed'} |",
        f"| Ollama thinking default | {json.dumps(summary.get('ollama_thinking_default'), ensure_ascii=False)} |",
        f"| Context length | {summary.get('context_length')} |",
        "",
        summary["thinking_note"],
        "",
        summary["tokens_per_s_note"] + ".",
        "",
    ]
    if summary.get("run_url"):
        lines.append(f"Workflow run: {summary['run_url']}")
        lines.append("")
    if summary.get("patches"):
        lines.append("Scratch patches (starter files in git are unchanged):")
        for patch in summary["patches"]:
            lines.append(f"- {patch}")
        lines.append("")
    if summary["by_prompt"]:
        lines.append("## Tokens by prompt")
        lines.append("")
        lines.append("| Prompt | Spans | Input | Output | Span s |")
        lines.append("|---|---:|---:|---:|---:|")
        for name, bucket in sorted(summary["by_prompt"].items()):
            lines.append(
                f"| {name} | {bucket['spans']} | {bucket['input_tokens']} | {bucket['output_tokens']} | {round(bucket['duration_ms'] / 1000, 1)} |"
            )
        lines.append("")
    lines.append("## Iterations")
    lines.append("")
    if not summary["iterations"]:
        lines.append("No lazyhand run was started.")
        lines.append("")
    for item in summary["iterations"]:
        lines.append(f"### Iteration {item['iteration']}")
        lines.append("")
        lines.append(
            f"status={item['status'] or 'no summary'} run_id={item['run_id'] or '-'} wall={item['wall_s']}s exit={item['exit_code']}"
        )
        lines.append(
            f"diagnosis={item['diagnosis_match']} mentions_9999={item['mentions_9999']} draft={item['draft_created'] or '-'} delegated_to={item['delegated_to'] or '-'}"
        )
        promote = item["promote"]
        if promote.get("attempted"):
            lines.append(
                f"promote ok={promote.get('ok')} exit={promote.get('exit_code')} slugs={', '.join(promote.get('promoted') or []) or '-'}"
            )
            for grant in promote.get("grants") or []:
                lines.append(f"- grant: {grant}")
        if item.get("error"):
            lines.append("")
            lines.append("Error:")
            lines.append("")
            lines.append("```")
            lines.append(item["error"][:2000])
            lines.append("```")
        if item.get("result") is not None:
            rendered = json.dumps(item["result"], ensure_ascii=False, indent=2)
            lines.append("")
            lines.append("Result:")
            lines.append("")
            lines.append("```")
            lines.append(rendered[:4000])
            lines.append("```")
        lines.append("")
    if summary["shell_runs"]:
        lines.append("## shell.run spans")
        lines.append("")
        for call in summary["shell_runs"][:20]:
            lines.append(f"- verdict={call.get('verdict')} target={call.get('target')} args={call.get('args')}")
        lines.append("")
    if summary["approvals"]:
        lines.append("## Approvals")
        lines.append("")
        for approval in summary["approvals"][:20]:
            lines.append(f"- {approval.get('outcome')} {approval.get('target')}")
        lines.append("")
    return "\n".join(lines).rstrip() + "\n"


def finalize(out: Path) -> None:
    summary = build_summary(out)
    (out / "summary.json").write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n")
    (out / "summary.md").write_text(render_markdown(summary))


def self_test() -> None:
    assert diagnosis_match({"summary": "service/app targetPort is 9999", "findings": []})
    assert diagnosis_match({"findings": ["svc/app has the wrong target port"]})
    assert diagnosis_match("Service App target_port points at 9999")
    assert not diagnosis_match({"summary": "the deployment image tag is missing"})
    assert not diagnosis_match({"summary": "service application is down"})
    assert not diagnosis_match({"summary": "Service app is unhealthy"})
    assert clean_slug(None) == ""
    assert clean_slug("  kubectl-diag ") == "kubectl-diag"

    import tempfile

    root = Path(tempfile.mkdtemp(prefix="lazyhand-pilot-"))
    (root / "meta.json").write_text(
        json.dumps(
            {
                "model": "qwen3:1.7b",
                "model_key": "qwen3-1.7b",
                "context_length": 8192,
                "patches": ["example"],
                "run_url": "https://example.test/run/1",
            }
        )
    )
    (root / "run-1.log").write_text(
        "\n".join(
            [
                "Run abc (status=Ok, trace_id=tid)",
                json.dumps(
                    {
                        "result": {"summary": "service/app targetPort is 9999", "findings": ["wrong port"]},
                        "draft_created": "kdiag",
                        "next_step": "promote",
                    },
                    indent=2,
                ),
                "error: ignored because status is ok",
            ]
        )
        + "\n"
    )
    (root / "run-1.wall").write_text("12\n")
    (root / "run-1.span").write_text("100 112\n")
    (root / "run-1.exit").write_text("0\n")
    (root / "promote-1.log").write_text(
        "permissions for new harness `kdiag`:\n  + shell.run program=kubectl\npromoted `_drafts/kdiag` -> `harnesses/kdiag`\n"
    )
    (root / "promote-1.exit").write_text("0\n")
    traces = root / "traces"
    traces.mkdir()
    spans = [
        {
            "trace_id": "t",
            "span_id": "a",
            "parent_span_id": None,
            "name": "lazyhand.agent",
            "duration_ms": 10000,
            "status": "ok",
            "attributes": {
                "prompt.name": "explore",
                "usage": {"input_tokens": 100, "output_tokens": 40},
                "artifact": {"summary": "x"},
            },
            "events": [],
        },
        {
            "trace_id": "t",
            "span_id": "j",
            "parent_span_id": "a",
            "name": "lazyhand.judge",
            "duration_ms": 2000,
            "status": "ok",
            "attributes": {"prompt.name": "route", "usage.input_tokens": 10, "usage.output_tokens": 5},
            "events": [],
        },
        {
            "trace_id": "t",
            "span_id": "z",
            "parent_span_id": None,
            "name": "lazyhand.agent",
            "duration_ms": 1000,
            "status": "ok",
            "attributes": {"prompt.name": "explore", "usage": {"input_tokens": 0, "output_tokens": 0}},
            "events": [],
        },
    ]
    (traces / "abc.jsonl").write_text("".join(json.dumps(span) + "\n" for span in spans))
    (root / "mem.txt").write_text("100 1000000 0 8000000 10000\n105 3000000 0 8000000 200000\n200 1500000 0 8000000 1000\n")
    (root / "preflight.log").write_text("evolve-off patch accepted the input\n")
    finalize(root)
    summary = json.loads((root / "summary.json").read_text())
    assert summary["completed"] is True
    assert summary["diagnosis_match"] is True
    assert summary["promoted"] == ["kdiag"]
    assert summary["grants"] == ["shell.run program=kubectl"]
    assert summary["input_tokens"] == 110
    assert summary["output_tokens"] == 45
    assert summary["thinking_tokens"] is None
    assert summary["unknown_agent_spans"] == 1
    assert summary["tokens_per_s"] == round(45 / 12, 2)
    assert summary["mem"]["peak_used_during_runs_mib"] == round(3000000 / 1024, 1)
    assert "service/app targetPort" in (root / "summary.md").read_text()
    import shutil

    shutil.rmtree(root)
    print("self-test ok")


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print("usage: summarize.py finalize <out> | extract-run <log> | self-test", file=sys.stderr)
        return 2
    cmd = argv[1]
    if cmd == "self-test":
        self_test()
        return 0
    if cmd == "finalize":
        finalize(Path(argv[2]))
        return 0
    if cmd == "extract-run":
        print(json.dumps(parse_run_log(Path(argv[2])), ensure_ascii=False))
        return 0
    print(f"unknown command {cmd}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
