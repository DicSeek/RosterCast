"""Paired acceptance on a dedicated loopback gateway (Python 3.10+, stdlib only)."""
import argparse
import http.client
import json
import math
import os
from pathlib import Path
import re
import statistics
import time


NARROW = [
    ("Convert this row to a JSON object with string name and integer qty: paper,12", {"name": "paper", "qty": 12}),
    ("Extract only the invoice number and currency from 'Invoice N-145 covers 88 EUR'; keys id, currency.", {"id": "N-145", "currency": "EUR"}),
    ("把 `北京,上海,深圳` 转换成 JSON 字符串数组，保持原顺序。", ["北京", "上海", "深圳"]),
    ("Classify these tickets as 'open' or 'closed': A is resolved, B is waiting. Use A and B as keys.", {"A": "closed", "B": "open"}),
    ("提取订单号和件数：订单 K-203 已收 7 件。字段 order 与 count，count 为数字。", {"order": "K-203", "count": 7}),
    ("Convert this config to a JSON object with corresponding types: enabled=yes; retries=3; region=west.", {"enabled": True, "retries": 3, "region": "west"}),
]
COMPLEX = [
    ("Debug a cross-file race. save.rs writes runtime=new and then file=new. disk.rs may fail before rename. To avoid applying a config on failure, choose whether `publish` belongs 'before' or 'after' the successful rename. With fixed code and a failed rename, choose old/new for `runtime` and `disk`.", {"publish": "after", "runtime": "old", "disk": "old"}),
    ("Diagnose a duplicate charge. client.rs retries after a timeout that can occur after submit.rs accepted the request. Choose `retry` from 'accepted_timeout', 'pre_connect_failure', 'both'; `dedup` from 'new_id_per_attempt', 'same_id_per_operation'. Pick the safe retry and dedup design.", {"retry": "pre_connect_failure", "dedup": "same_id_per_operation"}),
    ("排查并发丢更新：A、B 都读余额 10，A 写 +2 的结果，B 随后写 -3 的结果。返回现实现的 `observed`，串行正确值 `expected`，以及 `fix` 从 'lock_read_modify_write' 与 'lock_write_only' 选一项。", {"observed": 7, "expected": 9, "fix": "lock_read_modify_write"}),
    ("Design a dependency migration. A must finish before B and C. D needs B and C. Each runs once and takes A=2, B=5, C=3, D=4 minutes. Two workers, no overhead. Return earliest minutes and critical path as path array.", {"minutes": 11, "path": ["A", "B", "D"]}),
    ("Debug a cross-module read. At t0, db returns v1, cache TTL is 10 sec. At t3 a writer commits v2 but forgets cache invalidation. At t4 another request reads cached value. At t11 it reads again (cache miss). Give `t4`, `t11` values and `invalidate` timing 'before_commit' or 'after_commit'.", {"t4": "v1", "t11": "v2", "invalidate": "after_commit"}),
    ("分析分阶段迁移：旧程序只识别旧字段，新程序支持新旧字段；数据库添加新字段会同时保留旧字段。新程序上线完成后回填，再读取新字段；观察期后删除旧字段。把 add、deploy、backfill、read_new、drop_old 按安全顺序返回 JSON 数组。", ["add", "deploy", "backfill", "read_new", "drop_old"]),
    ("Diagnose a queue consumer: it may crash after committing a database change but before ACK. The broker redelivers. Return `ack` ('after_commit'/'before_commit'), `idempotency_key` ('stable_message_id'/'delivery_attempt_id'), `retry_effect` ('skip_applied'/'apply_again') for exactly-once effects.", {"ack": "after_commit", "idempotency_key": "stable_message_id", "retry_effect": "skip_applied"}),
    ("Debug a flaky state machine: on frames start, delta, EOF it currently records completed. Only finish is terminal success, cut is terminal incomplete, error is terminal failure. Return statuses for `start_delta_eof`, `start_cut_eof`, `start_finish_eof` from failed/incomplete/completed.", {"start_delta_eof": "failed", "start_cut_eof": "incomplete", "start_finish_eof": "completed"}),
]
TOOL = [{"type": "function", "function": {"name": "read_record", "description": "Read one record by key from the supplied fixture.", "parameters": {"type": "object", "properties": {"key": {"type": "string"}}, "required": ["key"], "additionalProperties": False}}}]


def cases():
    for group, inputs in [("narrow", NARROW), ("complex", COMPLEX)]:
        for i, (prompt, answer) in enumerate(inputs, 1):
            yield f"{group}-{i:02}", group, prompt, answer, []
    for i, units in enumerate([4, 7, 21, 0, 12, 35], 1):
        first, second = f"index-{i}", f"item-{i}"
        # Three cases follow a reference; three recover from a deterministic tool error.
        ref = {"next_key": second} if i <= 3 else {"error": "primary missing", "fallback_key": second}
        prompt = (f"Extract the fields key and units for the indexed item. Use read_record on '{first}', "
                  "then call it again with the next_key (or fallback_key if the first lookup fails). "
                  "Only then return key and integer units from the second result.")
        answer = {"key": second, "units": units}
        yield f"tool_round-{i:02}", "tool_round", prompt, answer, [(first, ref), (second, answer)]


def millis(since):
    return round((time.perf_counter() - since) * 1000, 1)


def stream_turn(port, token, payload, row):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=180)
    start = time.perf_counter()
    text, calls = [], {}
    finish = None
    try:
        conn.request("POST", "/v1/chat/completions", json.dumps(payload).encode("utf-8"),
                     {"Authorization": f"Bearer {token}", "Content-Type": "application/json",
                      "Accept": "text/event-stream"})
        res = conn.getresponse()
        for field in ("request-id", "tier", "reason"):
            row[field.replace("-", "_")] = res.getheader(f"x-router-{field}")
        if res.status != 200:
            raise ValueError(f"HTTP {res.status} ({res.getheader('x-router-error-code', 'unknown')})")
        if not res.getheader("Content-Type", "").startswith("text/event-stream"):
            raise ValueError("expected SSE")
        data = []
        while (line := res.readline()):
            if line.startswith(b"data:"):
                data.append(line[5:].lstrip(b" ").rstrip(b"\r\n"))
            elif not line.strip() and data:
                raw, data = b"\n".join(data), []
                if raw == b"[DONE]":
                    break
                chunk = json.loads(raw)
                if "error" in chunk:
                    raise ValueError("gateway returned an SSE error")
                if chunk.get("usage"):
                    row["usage"] = chunk["usage"]
                for choice in chunk.get("choices", []):
                    delta = choice.get("delta", {})
                    content = delta.get("content") or ""
                    text.append(content)
                    if content.strip() and row["first_useful_ms"] is None:
                        row["first_useful_ms"] = millis(start)
                    for d in delta.get("tool_calls", []):
                        c = calls.setdefault(d["index"], {"type": "function", "id": "", "function": {"name": "", "arguments": ""}})
                        c["id"] += d.get("id", "")
                        for field in ("name", "arguments"):
                            c["function"][field] += d.get("function", {}).get(field, "")
                    finish = choice.get("finish_reason") or finish
        else:
            raise ValueError("SSE ended without [DONE]")
        row["finish_reason"] = finish
        if finish not in {"stop", "tool_calls"}:
            raise ValueError(f"not a successful terminal: {finish}")
        return "".join(text), list(calls.values())
    finally:
        row["elapsed_ms"] = millis(start)
        row["usage"] = row.get("usage") or None
        conn.close()


def same_json(actual, expected):
    return json.dumps(actual, sort_keys=True) == json.dumps(expected, sort_keys=True)


def json_from_text(text):
    """Pull the first complete JSON value out of a reply that may carry prose or fences."""
    cleaned = re.sub(r"```(?:json)?", "", text or "").strip()
    try:
        return json.loads(cleaned)
    except json.JSONDecodeError:
        pass
    decoder = json.JSONDecoder()
    for match in re.finditer(r"[\[{]", cleaned):
        try:
            value, _ = decoder.raw_decode(cleaned[match.start():])
            return value
        except json.JSONDecodeError:
            continue
    raise ValueError("reply contained no complete JSON value")


def run_case(port, token, case, mode):
    ident, group, prompt, answer, steps = case
    row = {"case": ident, "group": group, "mode": mode, "passed": False, "turns": []}
    history = [{"role": "user", "content": prompt + "\nReturn JSON only, without code fences, for the final answer."}]
    try:
        for step in range(len(steps) + 1):
            turn = {"first_useful_ms": None}
            row["turns"].append(turn)
            payload = {"model": mode, "stream": True, "max_tokens": 768, "messages": history}
            if steps:
                payload.update(tools=TOOL, tool_choice="auto")
            text, calls = stream_turn(port, token, payload, turn)
            if step == len(steps):
                row["answer"] = text
                row["passed"] = (not calls and turn["finish_reason"] == "stop"
                                 and same_json(json_from_text(text), answer))
            else:
                key, result = steps[step]
                if turn["finish_reason"] != "tool_calls" or len(calls) != 1:
                    raise ValueError(f"expected one tool call on step {step + 1}")
                call = calls[0]
                fn = call["function"]
                if not call["id"] or fn["name"] != "read_record" or json.loads(fn["arguments"]) != {"key": key}:
                    raise ValueError(f"incorrect tool arguments on step {step + 1}")
                # A text preamble does not count for a tool turn: the actionable
                # result first exists once the gateway finishes the tool call.
                turn["first_useful_ms"] = turn["elapsed_ms"]
                history.extend([{"role": "assistant", "content": text or None, "tool_calls": [call]},
                                {"role": "tool", "tool_call_id": call["id"], "content": json.dumps(result)}])
    except (ValueError, OSError, http.client.HTTPException, KeyError, TypeError) as exc:
        row["error"] = str(exc)
    return row


PRICES = {"strong": (2.0, 10.0), "auto_flash": (0.15, 0.6), "auto_flagship": (2.0, 10.0)}


def mode_cost(mode, row):
    """USD for one case from its summed usage; None when usage was never reported."""
    turns = [t for t in row["turns"] if t.get("usage")]
    if len(turns) != len(row["turns"]):
        return None
    prompt = sum(int(t["usage"].get("prompt_tokens") or 0) for t in turns)
    completion = sum(int(t["usage"].get("completion_tokens") or 0) for t in turns)
    if mode == "strong" or row["turns"][0].get("tier") == "flagship":
        in_p, out_p = PRICES["strong"]
    else:
        in_p, out_p = PRICES["auto_flash"]
    return round((prompt * in_p + completion * out_p) / 1_000_000, 6), prompt, completion


def summarize(pairs):
    metrics = {}
    for i, mode in enumerate(("strong", "auto")):
        rows = [p[i] for p in pairs]
        samples = sorted(r["turns"][0]["first_useful_ms"] for r in rows if r["passed"])
        costs = [mode_cost(mode, r) for r in rows]
        known = [c for c in costs if c]
        metrics[mode] = {"passed": sum(r["passed"] for r in rows), "total": len(rows),
                         "p50_ms": statistics.median(samples) if samples else None,
                         "p95_ms": samples[math.ceil(len(samples) * .95) - 1] if samples else None,
                         "latency_sample_count": len(samples),
                         "cost_usd": round(sum(c[0] for c in known), 6) if known else None,
                         "input_tokens": sum(c[1] for c in known) if known else None,
                         "output_tokens": sum(c[2] for c in known) if known else None,
                         "unknown_usage_cases": [r["case"] for r, c in zip(rows, costs) if not c],
                         "tiers": {t: sum(1 for r in rows if r["turns"][0].get("tier") == t)
                                   for t in ("flash", "flagship")}}
    delta = round(100 * (metrics["auto"]["passed"] - metrics["strong"]["passed"]) / len(pairs), 2)
    critical = [s["case"] for s, a in pairs if s["group"] != "narrow" and s["passed"] and not a["passed"]]
    strong_cost, auto_cost = metrics["strong"]["cost_usd"], metrics["auto"]["cost_usd"]
    savings = None
    if strong_cost and auto_cost is not None:
        savings = round(100 * (strong_cost - auto_cost) / strong_cost, 1)
    return {"modes": metrics, "delta_pp": delta, "new_critical_failures": critical,
            "savings_pct": savings,
            "quality_gate_passed": delta >= -5 and not critical}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--execute", action="store_true", help="I authorized the upstream calls and configured a dedicated loopback gateway")
    parser.add_argument("--port", type=int)
    parser.add_argument("--out", type=Path, help="new JSONL output file (will not overwrite)")
    args = parser.parse_args()
    suite = list(cases())
    if not args.execute:
        print("DRY RUN: no HTTP requests")
        print(f"{len(suite)} paired cases, at most {2 * sum(len(c[4]) + 1 for c in suite)} model requests")
        print("\n".join(c[0] for c in suite))
        return 0
    token = os.environ.get("MODEL_ROUTER_EVAL_TOKEN")
    if not token or not args.port or not 1 <= args.port <= 65535 or not args.out:
        parser.error("--execute requires --port, --out and MODEL_ROUTER_EVAL_TOKEN")
    pairs = []
    with args.out.open("x", encoding="utf-8") as out:
        for index, case in enumerate(suite):
            order = ("strong", "auto") if index % 2 == 0 else ("auto", "strong")
            rows = {}
            for mode in order:
                row = run_case(args.port, token, case, mode)
                rows[mode] = row
                out.write(json.dumps(row, ensure_ascii=False) + "\n")
                out.flush()
            pairs.append((rows["strong"], rows["auto"]))
        summary = summarize(pairs)
        summary["groups"] = {group: summarize([p for p in pairs if p[0]["group"] == group])
                             for group in ("narrow", "complex", "tool_round")}
        out.write(json.dumps({"summary": summary}) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["quality_gate_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
