"""Measure native OXC, native SWC and two SWC/OXC round trips in one release binary."""

import argparse
import json
import subprocess
from collections import defaultdict
from statistics import median


def measure(binary, samples, infer):
    # The Rust driver balances order in cycles of four. Discard one warmup cycle.
    command = [binary, str(samples + 4)]
    if infer:
        command.append("--infer")
    result = subprocess.run(command, text=True, capture_output=True)
    if result.returncode:
        raise RuntimeError(result.stderr)
    rows = defaultdict(list)
    for line in result.stdout.splitlines():
        name, data = line.split(" ", 1)
        rows[name].append(json.loads(data))
    if len(rows) != 8 or any(len(values) != samples + 4 for values in rows.values()):
        raise RuntimeError("missing benchmark samples")
    return result.stderr, {name: values[4:] for name, values in rows.items()}


def reduction(native, baseline):
    changes = sorted(100 * (1 - a / b) for a, b in zip(native, baseline))
    q = len(changes) // 4
    return f"{median(changes):6.2f}% [{changes[q]:6.2f}, {changes[-q - 1]:6.2f}]"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", default="target/release/bench_frontends")
    parser.add_argument("--runs", type=int, default=4)
    parser.add_argument("--samples", type=int, default=16)
    parser.add_argument("--infer", action="store_true", help="infer components and hooks in the compiler corpus")
    args = parser.parse_args()
    if args.runs < 1 or args.samples < 4 or args.samples % 4:
        parser.error("use at least one run and a positive multiple of four samples")

    metadata = None
    batches = defaultdict(list)
    for _ in range(args.runs):
        current, rows = measure(args.binary, args.samples, args.infer)
        if metadata is None:
            metadata = current
            print(metadata, flush=True)
        elif current != metadata:
            raise RuntimeError("inputs, outcomes or output hashes changed between runs")
        for name, values in rows.items():
            batches[name].extend(values)

    # Sum corresponding samples before computing any medians or ratios.
    for a, b in zip(batches["rewritten"], batches["unchanged"]):
        batches["corpus"].append([[x + y for x, y in zip(u, v)] for u, v in zip(a, b)])
    print(f"{args.runs * args.samples} paired samples. Median ms and paired time saved by SWC [middle 50%].")
    for stage, label in enumerate(["End-to-end", "Compiler integration"]):
        print(f"\n{label:21} OXC      SWC   Bridge Deferred    vs Bridge               vs Deferred")
        for name, values in batches.items():
            columns = list(zip(*[[path[stage] for path in row] for row in values]))
            times = " ".join(f"{median(series) / 1e6:8.3f}" for series in columns)
            _, native, bridge, deferred = columns
            print(f"{name:17} {times} {reduction(native, bridge)} {reduction(native, deferred)}")


if __name__ == "__main__":
    main()
