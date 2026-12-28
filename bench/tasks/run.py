#!/usr/bin/env python3
"""Real multi-step tasks, end to end, on a TEST desktop (it clicks and types for real).

usage: run.py PLANNER [--times N] [--open CMD]   PLANNER: vendor:model, or "default"
CMD opens a URL in the browser in front (default xdg-open). Needs the browser started with
--force-renderer-accessibility, and `paraglide` built with --release."""
import argparse, json, pathlib, subprocess, sys, threading, time, wave

HERE = pathlib.Path(__file__).resolve().parent
EXE = HERE.parents[1] / "target/release/paraglide"
# --routines: do it once, save it, replay it with other words, then on a page whose button was renamed.
ROUTINE = [
    ("form", "Book a trip to Lisbon in Business class with a vegetarian meal", "Booked Lisbon in Business with meal"),
    ("form", "save this as Trip", ""),
    ("form", "Book a trip to San Jose in Economy class with a vegetarian meal", "Booked San Jose in Economy with meal"),
    ("form-changed", "Book a trip to Porto in Business class with a vegetarian meal", "Booked Porto in Business with meal"),
    ("form-changed", "Book a trip to Rome in Economy class with a vegetarian meal", "Booked Rome in Economy with meal"),
]
TASKS = [
    ("form", "Book a trip to Lisbon in Business class with a vegetarian meal", "Booked Lisbon in Business with meal"),
    ("shop", "Put the cheapest laptop that has at least 16 GB of memory and is in stock in the cart", "cart: Falcon 15"),
    ("wizard", "Sign up Dana Cole with a team of 7, in the smallest room that fits everyone, and finish", "Dana Cole/7/Birch"),
    # Changed on the way: typed 2 s after the start, as if you interrupted.
    ("wizard", "Sign up Dana Cole with a team of 7, in the smallest room that fits everyone, and finish", "Dana Cole/12/Cedar", "actually make it 12 people"),
]

def rpc(p, i, method, **params):
    p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": i, "method": method, "params": params}) + "\n"); p.stdin.flush()
    return json.loads(p.stdout.readline())["result"]

def main():
    a = argparse.ArgumentParser(); a.add_argument("planner"); a.add_argument("--times", type=int, default=1); a.add_argument("--open", default="xdg-open"); a.add_argument("--task"); a.add_argument("--routines", action="store_true")
    a = a.parse_args()
    quiet = pathlib.Path(subprocess.os.environ.get("TMPDIR", "/tmp")) / "paraglide-quiet.wav"
    with wave.open(str(quiet), "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000); w.writeframes(b"\0\0" * 16000)
    log = open(f"{quiet}.log", "w")
    args = [] if a.planner == "default" else ["--planner", a.planner]
    app = subprocess.Popen([EXE, "run", "--live", *args], cwd=HERE.parents[1], stdin=subprocess.PIPE, stdout=log, stderr=log, text=True, env={**subprocess.os.environ, "PARAGLIDE_MIC_WAV": str(quiet)})
    mcp = None
    try:
        for _ in range(120):
            if "listening:" in open(log.name).read(): break
            if app.poll() is not None: sys.exit(open(log.name).read())
            time.sleep(.25)
        mcp = subprocess.Popen([EXE, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        asked = [0]
        def yes():  # these pages are ours: say yes when it asks, and count it
            while app.poll() is None:
                if (k := open(log.name).read().count("Do it? Say")) > asked[0]: asked[0] = k; app.stdin.write("y\n"); app.stdin.flush()
                time.sleep(.2)
        threading.Thread(target=yes, daemon=True).start()
        rpc(mcp, 0, "initialize", protocolVersion="2025-06-18"); won = n = 0
        for i in range(a.times):
            for name, say, want, *change in ROUTINE if a.routines else TASKS:
                if a.task and a.task != name: continue
                subprocess.run([*a.open.split(), f"file://{HERE}/{name}.html"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL); time.sleep(2)
                if change: threading.Timer(2, lambda: (app.stdin.write(change[0] + "\n"), app.stdin.flush())).start()
                t = time.time(); before = asked[0]; r = rpc(mcp, 1, "tools/call", name="run_task", arguments={"task": say}); t = time.time() - t
                seen = subprocess.run([EXE, "elements"], capture_output=True, text=True).stdout
                ok = want in seen; won += ok; n += 1
                o = json.loads(r["content"][0]["text"]) if r["content"][0]["text"].startswith("{") else r
                print(f"{'PASS' if ok else 'FAIL'} {name + ('*' if change else ''):7} {t:5.1f}s {o.get('route')}/{o.get('how')} steps={len(o.get('steps', []))}{' asked first' if asked[0] > before else ''} {o.get('summary', o)!r}", flush=True)
        print(f"{won}/{n} {a.planner}")
    finally:
        if mcp: mcp.kill()
        app.kill()

main()
