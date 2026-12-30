"""Benchmark the Rust and Python versions of lethyn side by side.

Both run in the same fake kitty (the Python test harness: a pty that answers kitty's queries and
receives graphics), on copies of the same vaults, with the same terminal size and input bytes.
Results and how to read them: benchmark.md. Run it with the Python checkout's venv (it imports the
harness from that checkout's tests/):

    cargo build --release                                 # on the rust branch
    cd <python checkout> && uv sync
    .venv/bin/python bench/compare.py <python checkout> <rust checkout>/target/release/lethyn out.json

It takes about 15 minutes and needs nothing else running. With --views as a fourth argument it only
measures typing in each view (about 5 minutes).
"""

from __future__ import annotations

import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

PY_ROOT = Path(sys.argv[1]).resolve()
RUST_BIN = Path(sys.argv[2]).resolve()
OUT = Path(sys.argv[3])
sys.path.insert(0, str(PY_ROOT / "tests"))

import harness  # noqa: E402

PY = str(PY_ROOT / ".venv/bin/python")
WORK = Path(tempfile.mkdtemp(prefix="lethyn-bench-"))
CONFIG = WORK / "config"  # default settings for both, never the user's
CONFIG.mkdir()

# --- launching either app in the harness -------------------------------------------------------

_real_popen = subprocess.Popen
TARGET: list[str] = []


def _popen(cmd, *a, **kw):
    """The harness execs `python -m lethyn` from a launcher; run TARGET instead."""
    if (
        isinstance(cmd, list)
        and len(cmd) > 2
        and cmd[1] == "-c"
        and "TIOCSCTTY" in cmd[2]
    ):
        launcher = (
            "import os, sys, fcntl, termios; os.setsid(); fcntl.ioctl(0, termios.TIOCSCTTY, 0); "
            f"os.execv({TARGET[0]!r}, [{TARGET[0]!r}, *{TARGET[1:]!r}, *sys.argv[1:]])"
        )
        cmd = [cmd[0], "-c", launcher, *cmd[3:]]
    return _real_popen(cmd, *a, **kw)


harness.subprocess.Popen = _popen

IMPLS = {
    "rust": [str(RUST_BIN)],
    "python": [PY, "-m", "lethyn"],
}
ENV = {"XDG_CONFIG_HOME": str(CONFIG), "PYTHONPATH": str(PY_ROOT)}


def start(
    impl: str, vault: Path, *args: str, **size: int
) -> tuple[harness.FakeKitty, float]:
    TARGET[:] = IMPLS[impl]
    t0 = time.perf_counter()
    k = harness.FakeKitty([str(vault), *args], env=ENV, **size)
    return k, t0


def wait(check, timeout: float = 60.0) -> float:
    end = time.perf_counter() + timeout
    while time.perf_counter() < end:
        if check():
            return time.perf_counter()
        time.sleep(0.0005)
    raise TimeoutError


def proc_stats(pid: int) -> tuple[float, int]:
    """CPU seconds used so far and resident memory in KB."""
    out = subprocess.run(
        ["ps", "-o", "time=,rss=", "-p", str(pid)],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.split()
    t, rss = out[0], int(out[1])
    parts = [float(x) for x in t.replace("-", ":").split(":")]
    secs = 0.0
    for p in parts:
        secs = secs * 60 + p
    return secs, rss


# --- vaults ---------------------------------------------------------------------------------


def make_vault(extra: int) -> Path:
    """The demo vault (with `extra` random notes), generated once by the Rust version."""
    cache = WORK / f"cache-{extra}"
    subprocess.run(
        [
            str(RUST_BIN),
            "--demo-extra",
            str(extra),
            "--snapshot",
            str(WORK / "x.png"),
            "--ticks",
            "1",
        ],
        env={**os.environ, "XDG_CACHE_HOME": str(cache)},
        capture_output=True,
        check=True,
    )
    return cache / "lethyn/demo-vault"


def fresh(vault: Path) -> Path:
    dst = WORK / f"run-{time.monotonic_ns()}"
    shutil.copytree(vault, dst)
    return dst


def notes_in(vault: Path) -> int:
    return sum(1 for _ in vault.rglob("*.md"))


# --- measurements ----------------------------------------------------------------------------


def startup(impl: str, vault: Path, runs: int) -> dict:
    editor, graph = [], []
    for _ in range(runs):
        v = fresh(vault)
        k, t0 = start(impl, v, "--open", "by-area")
        editor.append(wait(lambda k=k: "by-area" in k.lines()[0]) - t0)
        graph.append(wait(lambda k=k: k.frames > 0) - t0)
        k.close()
        shutil.rmtree(v)
    return {"editor_ms": ms(editor), "first_graph_frame_ms": ms(graph)}


def ms(xs: list[float]) -> dict:
    xs = sorted(x * 1000 for x in xs)
    return {
        "median": round(statistics.median(xs), 1),
        "min": round(xs[0], 1),
        "max": round(xs[-1], 1),
        "n": len(xs),
    }


def session(impl: str, vault: Path) -> dict:
    """One running app: typing latency, then idle cost and memory once the graph has settled."""
    v = fresh(vault)
    k, _ = start(impl, v, "--open", "by-area")
    wait(lambda: "by-area" in k.lines()[0])
    k.settle(quiet=1.0, timeout=120)
    settled_cpu, rss_settled = proc_stats(k.pid)

    # idle: nothing happens for 10 s
    time.sleep(10)
    cpu_after, _ = proc_stats(k.pid)
    idle_cpu_pct = (cpu_after - settled_cpu) / 10 * 100

    # typing: one character at a time, time until it is on screen
    typing = keystrokes(k)

    # a link typed out: the graph animates the new edge
    k.type(" [[")
    time.sleep(0.3)
    k.type("Movies")
    k.key("enter")
    t0 = time.perf_counter()
    frames0 = k.frames
    wait(lambda: k.frames > frames0, 10)
    link_first_frame = time.perf_counter() - t0
    # off the link: the link under the cursor pulses in the graph for as long as it is there
    k.key("enter")
    k.settle(quiet=1.0, timeout=120)
    _, rss_end = proc_stats(k.pid)
    k.close()
    shutil.rmtree(v)
    return {
        "keystroke_ms": {**typing, "n": 40},
        "link_first_frame_ms": round(link_first_frame * 1000, 1),
        "idle_cpu_percent": round(idle_cpu_pct, 2),
        "rss_mb_settled": round(rss_settled / 1024, 1),
        "rss_mb_after_editing": round(rss_end / 1024, 1),
    }


def frame_cost(impl: str, vault: Path) -> dict:
    """Per-frame physics and render cost, from --snapshot (2400x1500, settled after 300 ticks)."""
    out = subprocess.run(
        [*IMPLS[impl], str(vault), "--snapshot", str(WORK / "s.png")],
        env={**os.environ, **ENV},
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    # e.g. "141 nodes, 280 edges | step+anim 0.10 ms | render 3.2 ms @ 2400x1500 -> ..."
    parts = out.split("|")
    step = float(parts[1].split()[1])
    render = float(parts[2].split()[1])
    return {"step_ms": step, "render_ms": render, "line": out.strip().split(" -> ")[0]}


def huge_note(impl: str, runs: int) -> dict:
    v = WORK / f"huge-{impl}"
    v.mkdir(exist_ok=True)
    body = "\n".join(
        f"Line {i} with a [[Link {i % 500}]] and some **bold** text."
        for i in range(110_000)
    )
    (v / "Huge.md").write_text("# Huge\n\n" + body)
    size_mb = (v / "Huge.md").stat().st_size / 1e6
    times = []
    for _ in range(runs):
        k, t0 = start(impl, v, "--open", "Huge")
        times.append(wait(lambda k=k: "Huge" in k.lines()[0], 120) - t0)
        k.close()
    return {"size_mb": round(size_mb, 1), "open_ms": ms(times)}


def process_start(impl: str, runs: int) -> dict:
    times = []
    for _ in range(runs):
        t0 = time.perf_counter()
        subprocess.run(
            [*IMPLS[impl], "--version"],
            env={**os.environ, **ENV},
            capture_output=True,
            check=True,
        )
        times.append(time.perf_counter() - t0)
    return ms(times)


def keystrokes(k: harness.FakeKitty, n: int = 40) -> dict:
    """Type `n` characters one at a time at the end of the note: time from the key to it on screen."""
    k.key("ctrl+end")
    time.sleep(0.5)
    lat = []
    for _ in range(n):
        before = k.text().count("q")
        t0 = time.perf_counter()
        k.type("q")
        lat.append(wait(lambda b=before: k.text().count("q") > b, 10) - t0)
        time.sleep(0.05)
    lat_ms = sorted(x * 1000 for x in lat)
    return {
        "median": round(statistics.median(lat_ms), 2),
        "p95": round(lat_ms[int(len(lat_ms) * 0.95) - 1], 2),
    }


def view_typing(impl: str, vault: Path, view: str) -> dict:
    """Typing in one view (raw, live or split) in a 200x50 window, wide enough that side by side
    keeps the graph."""
    (CONFIG / "lethyn").mkdir(exist_ok=True)
    (CONFIG / "lethyn" / "lethyn.yml").write_text(f"editor: {{view: {view}}}\n")
    try:
        v = fresh(vault)
        k, _ = start(impl, v, "--open", "by-area", cols=200, rows=50)
        wait(lambda: "by-area" in k.lines()[0])
        k.settle(quiet=1.0, timeout=120)
        out = keystrokes(k)
        k.close()
        shutil.rmtree(v)
        return out
    finally:
        (CONFIG / "lethyn" / "lethyn.yml").unlink()


def views(sizes: dict[int, Path]) -> dict:
    res: dict = {}
    for extra in (800, 10000):
        n = notes_in(sizes[extra])
        for impl in IMPLS:
            row = res.setdefault(str(n), {}).setdefault(impl, {})
            for view in ("raw", "live", "split"):
                row[view] = view_typing(impl, sizes[extra], view)
            print(n, impl, "views", json.dumps(row), flush=True)
    return res


def main() -> None:
    if sys.argv[4:] == ["--views"]:
        res = {
            "machine": machine(),
            "views": views({800: make_vault(800), 10000: make_vault(10000)}),
        }
        OUT.write_text(json.dumps(res, indent=2))
        shutil.rmtree(WORK, ignore_errors=True)
        return
    sizes = {
        0: make_vault(0),
        800: make_vault(800),
        3000: make_vault(3000),
        10000: make_vault(10000),
    }
    res: dict = {
        "machine": machine(),
        "vaults": {},
        "huge_note": {},
        "process_start_ms": {},
    }
    for impl in IMPLS:
        res["process_start_ms"][impl] = process_start(impl, 20)
        res["huge_note"][impl] = huge_note(impl, 3)
        print(impl, "process start + huge note done", flush=True)
    for vault in sizes.values():
        n = notes_in(vault)
        row = res["vaults"][str(n)] = {}
        for impl in IMPLS:
            row[impl] = {
                "startup": startup(impl, vault, 5),
                "frame": frame_cost(impl, vault),
                **session(impl, vault),
            }
            print(n, impl, json.dumps(row[impl]), flush=True)
    res["views"] = views(sizes)
    OUT.write_text(json.dumps(res, indent=2))
    shutil.rmtree(WORK, ignore_errors=True)


def machine() -> dict:
    def sh(*cmd: str) -> str:
        return subprocess.run(
            cmd, capture_output=True, text=True, check=True
        ).stdout.strip()

    return {
        "cpu": sh("sysctl", "-n", "machdep.cpu.brand_string"),
        "cores": sh("sysctl", "-n", "hw.ncpu"),
        "memory_gb": round(int(sh("sysctl", "-n", "hw.memsize")) / 2**30),
        "os": sh("sw_vers", "-productVersion"),
        "rust_version": sh("rustc", "--version"),
        "python_version": sh(PY, "--version"),
    }


if __name__ == "__main__":
    main()
