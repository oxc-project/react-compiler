"""Compare two release builds of the bench_frontend example on identical inputs."""

import argparse
import json
from contextlib import ExitStack
from statistics import median
from subprocess import PIPE, Popen


def sample(process):
    process.stdin.write("run\n")
    process.stdin.flush()
    return json.loads(process.stdout.readline())


def measure(paths, count, fbt):
    flags = ["--server", "--fbt"] if fbt else ["--server"]
    sizes = (4,) if fbt else (4, 6, 8, 10, 14)
    with ExitStack() as stack:
        processes = [
            stack.enter_context(Popen([path, *flags], stdin=PIPE, stdout=PIPE, text=True))
            for path in paths
        ]
        for i in range(count + 2):
            order = processes if i % 2 == 0 else processes[::-1]
            a, b = map(sample, order)
            if len(a) not in sizes or len(b) != len(a) or any(x[2:] != y[2:] for x, y in zip(a, b)):
                raise RuntimeError(f"file, rewrite or diagnostic counts differ: {a} vs {b}")
            if i >= 2:
                yield (a, b) if i % 2 == 0 else (b, a)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline")
    parser.add_argument("candidate")
    parser.add_argument("--pairs", type=int, default=30)
    parser.add_argument("--runs", type=int, default=1, help="fresh process pairs, alternating launch order")
    parser.add_argument("--fbt", action="store_true", help="measure fbt fixtures and 200 generated translations")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("at least one run required")
    if args.pairs < 4:
        parser.error("at least four pairs required")

    pairs = []
    paths = [args.baseline, args.candidate]
    for run in range(args.runs):
        reverse = run % 2 != 0
        for a, b in measure(paths[::-1] if reverse else paths, args.pairs, args.fbt):
            pairs.append((b, a) if reverse else (a, b))

    print("Median ms per batch and paired change [middle 50%]")
    names = ["fixtures compile", "fixtures lint", "rows compile", "rows lint",
             "callbacks compile", "callbacks lint", "flow compile", "flow lint",
             "data compile", "data lint", "TS files compile", "TS files lint",
             "typed JSX compile", "typed JSX lint"]
    if args.fbt:
        names = ["fbt files compile", "fbt files lint", "fbt JSX compile", "fbt JSX lint"]
    for index, name in enumerate(names[:len(pairs[0][0])]):
        for col, stage in enumerate(["total", "pass"]):
            base, candidate = zip(*[(a[index][col], b[index][col]) for a, b in pairs])
            delta = sorted((y / x - 1) * 100 for x, y in zip(base, candidate))
            q = len(delta) // 4
            print(f"{name:17} {stage:5} {median(base)/1e6:8.2f} -> {median(candidate)/1e6:8.2f}"
                  f"  {median(delta):+6.2f}% [{delta[q]:+5.2f}%, {delta[-q-1]:+5.2f}%]")


if __name__ == "__main__":
    main()
