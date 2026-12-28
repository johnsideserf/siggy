#!/usr/bin/env python3
"""Runs the end-to-end scenarios: `python3 scripts/e2e/run.py [NAME ...]`.

Builds siggy, then runs every scenario (or those whose name contains a NAME) in
parallel. See docs/src/dev-guide/e2e-testing.md.
"""

import sys

sys.dont_write_bytecode = True  # leave no __pycache__ in the repo

import argparse
import json
import os
import signal
import subprocess
import time
import traceback
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass

import scenarios
from harness import HERE, CheckFailed, Session, Workspace

PASS, XFAIL, XPASS, FAIL = "pass", "xfail", "XPASS", "FAIL"


@dataclass
class Result:
    name: str
    outcome: str
    seconds: float
    reason: str = ""
    report: str = ""


def run_scenario(workspace, name, scenario):
    started = time.monotonic()
    session = Session(workspace, name)
    outcome, reason, report = PASS, "", ""
    try:
        try:
            scenario(session)
            if session.known_bug:
                outcome = XPASS
                reason = f"#{session.known_bug} looks fixed: remove the t.xfail(...) line of this scenario"
        except CheckFailed as failure:
            if not session.known_bug:
                raise
            outcome, reason = XFAIL, f"#{session.known_bug}: {failure}"
        if session.running:
            session.pane()  # raises if siggy died, which is never expected
        session.check_requests()
    except CheckFailed as failure:
        outcome, reason = FAIL, str(failure)
    except Exception:
        outcome, reason = FAIL, traceback.format_exc()
    if outcome == FAIL:
        report = session.report()
    try:
        session.stop()
    except Exception as error:
        outcome, reason = FAIL, f"{reason}\ncleanup: {error}".strip()
    return Result(name, outcome, time.monotonic() - started, reason, report)


def build_siggy():
    """`cargo build`, returning the path of the binary it made."""
    command = ["cargo", "build", "--locked", "--bin", "siggy", "--message-format=json-render-diagnostics"]
    done = subprocess.run(command, cwd=os.path.join(HERE, "..", ".."), stdout=subprocess.PIPE, text=True)
    if done.returncode != 0:
        sys.exit("cargo build failed")
    messages = [json.loads(line) for line in done.stdout.splitlines() if line.startswith("{")]
    return next(m["executable"] for m in messages if m.get("executable"))


def show(result):
    print(f"{result.outcome:<5} {result.seconds:5.1f}s  {result.name}", flush=True)
    if result.outcome != PASS:
        # An xfail needs one line; the others need everything.
        reason = result.reason.splitlines()[:1] if result.outcome == XFAIL else result.reason.splitlines()
        for line in [*reason, *result.report.splitlines()]:
            print(f"      | {line}")
        sys.stdout.flush()


def run_all(workspace, selected, jobs):
    results = []
    pool = ThreadPoolExecutor(jobs)
    try:
        futures = [pool.submit(run_scenario, workspace, *item) for item in selected.items()]
        for future in as_completed(futures):
            results.append(future.result())
            show(results[-1])
    finally:
        pool.shutdown(wait=False, cancel_futures=True)
    return results


def main():
    parser = argparse.ArgumentParser(description="Run siggy's end-to-end scenarios.")
    parser.add_argument("names", nargs="*", help="run only scenarios whose name contains one of these")
    parser.add_argument("--siggy", help="use this binary instead of building one")
    parser.add_argument("--jobs", type=int, default=8, help="scenarios at a time (default: 8)")
    parser.add_argument("--keep", action="store_true", help="keep the temp dir (homes, databases, RPC logs)")
    parser.add_argument("--list", action="store_true", help="list the scenarios and exit")
    options = parser.parse_args()

    selected = {
        name: scenario
        for name, scenario in scenarios.collect().items()
        if not options.names or any(part in name for part in options.names)
    }
    if not selected:
        sys.exit("no scenario matches")
    if options.list:
        for name, scenario in selected.items():
            print(f"{name}: {scenario.__doc__.splitlines()[0]}")
        return

    siggy = os.path.abspath(options.siggy) if options.siggy else build_siggy()
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("terminated"))  # so `finally` runs
    started = time.monotonic()
    workspace = Workspace(siggy)
    try:
        results = run_all(workspace, selected, options.jobs)
    finally:
        stuck = workspace.close(keep=options.keep)

    counts = {kind: sum(r.outcome == kind for r in results) for kind in (PASS, XFAIL, XPASS, FAIL)}
    summary = ", ".join(f"{count} {kind}" for kind, count in counts.items())
    print(f"\n{summary} in {time.monotonic() - started:.1f}s")
    if options.keep:
        print(f"kept: {workspace.root}")
    for pid, command in stuck.items():
        print(f"left running, killed: {pid} {command}")
    if counts[FAIL] or counts[XPASS] or stuck:
        sys.exit(1)


if __name__ == "__main__":
    main()
