#!/usr/bin/env python3
"""Compare builds of the Mac app with no window, on made-up mail.

  perf-mac.py trip  PROFILE BINARY [BINARY...]   a scripted 23 s visit, by scenario
  perf-mac.py read  PROFILE BINARY [BINARY...]   ten conversations of designed mail, each opened,
                                                 scrolled to the end and closed (22 s)
  perf-mac.py mail  PROFILE                      puts this repository's HTML mail corpus in the 200
                                                 newest conversations of a made-up mailbox
  perf-mac.py start PROFILE BINARY [BINARY...]   launch to the first list painted
  perf-mac.py open  PROFILE BINARY [BINARY...]   the same with the background service already
                                                 running, as the installed app starts
  perf-mac.py serve PROFILE BINARY [BINARY...]   the background service at rest

PROFILE is a folder made by `inboxctl --profile DIR scale-build ...` (each run gets its own
copy), or "demo". `trip` needs a build with `--features rune/tooling,rune/frame-profile`.

PERF_NO_SEARCH=1 leaves out the search, for builds from before search stopped crashing on accented
subjects.

Builds take turns (A B A B), and every number is the median over the rounds with its range.
Instructions retired and frame counts hardly move with the machine's load; milliseconds do, so
trust those only when the ranges don't overlap. The load average is printed with every run.
"""
import argparse, collections, ctypes, json, os, re, shutil, statistics, subprocess, sys, tempfile, time

FPS = 120
# (scenario, start, end) in the script's seconds.
SCENES = [
    ("settle", 0.1, 2.0), ("open all mail", 2.0, 3.0), ("scroll list", 3.0, 5.5), ("scroll back", 5.5, 7.5),
    ("move down", 7.5, 9.5), ("open and close", 9.5, 12.5), ("switch tabs", 12.5, 14.8), ("sidebar", 14.8, 17.0),
    ("resize", 17.0, 18.8), ("search", 18.8, 21.5), ("rest", 21.5, 23.0),
]


READ = [("settle", 0.1, 2.0)] + [(f"message {i + 1}", 2.8 + i * 1.9, 2.8 + (i + 1) * 1.9) for i in range(10)]


def read_script():
    ev = [{"t": 2.0, "type": "tap", "key": "nav-all-mail"}]
    for i in range(10):
        t = 2.8 + i * 1.9
        ev.append({"t": t, "type": "key", "name": "j"})
        ev.append({"t": t + 0.15, "type": "key", "name": "Enter"})
        for n in range(66):
            ev.append({"t": round(t + 0.5 + n / 60, 4), "type": "wheel", "x": 700, "y": 450, "dx": 0, "dy": -110})
        ev.append({"t": t + 1.7, "type": "key", "name": "Escape"})
    return {"events": ev}


def made_up(profile):
    """Never the person's own mail: `mail` writes into the profile, and every other run opens a copy of it."""
    at = os.path.realpath(os.path.expanduser(profile))
    if profile != "demo" and ("/Library/" in at or "me.kainoa.aplos" in at or "ly.anoma.inbox" in at):
        sys.exit(f"{profile} looks like somebody's own mailbox. Make one with `inboxctl --profile DIR scale-build`.")
    return profile


def fill(profile):
    """The corpus as cached bodies, by turns, on a mailbox made by `scale-build`."""
    import glob, html, sqlite3
    corpus = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../crates/inbox-html/corpus")
    mails = [open(f, "rb").read() for f in sorted(glob.glob(f"{corpus}/[0-9]*.html"))]
    db = sqlite3.connect(f"{profile}/inbox.sqlite")
    newest = db.execute("SELECT a,id FROM conversations ORDER BY last_ms DESC LIMIT 200").fetchall()
    n = 0
    for a, c in newest:
        for (entry,) in db.execute("SELECT id FROM entries WHERE a=? AND conversation=? ORDER BY date_ms", (a, c)).fetchall():
            body = mails[n % len(mails)]
            text = html.unescape(re.sub(r"\s+", " ", re.sub(r"(?s)<(style|script|head).*?</\1>|<[^>]+>", " ", body.decode("utf-8", "replace"))))
            db.execute("INSERT OR REPLACE INTO parts VALUES(?,?,'1','text/html',NULL,?,1,?,?)", (a, entry, len(body), body, text))
            n += 1
    db.commit()
    print(f"{n} messages of {len(newest)} conversations are designed mail now, {len(mails)} kinds")


def trip_script(search):
    ev = []
    def add(t, **e): ev.append({"t": round(t, 4), **e})
    def key(t, name, **mods): add(t, type="key", name=name, **mods)
    add(2.0, type="tap", key="nav-all-mail")
    for i in range(130):
        add(3.0 + i / 60, type="wheel", x=700, y=450, dx=0, dy=-90)
    for i in range(100):
        add(5.5 + i / 60, type="wheel", x=700, y=450, dx=0, dy=130)
    for i in range(16):
        key(7.5 + i * 0.12, "j")
    for i in range(3):
        key(9.5 + i, "Enter"); key(10.1 + i, "Escape"); key(10.3 + i, "j")
    add(12.5, type="tap", key="nav-0")
    for i, tab in enumerate("2341"):
        key(13.0 + i * 0.45, tab)
    for i in range(4):
        add(14.8 + i * 0.55, type="tap", key="open-folders")
    add(17.0, type="resize", dw=-320, dh=-160, dur=0.7)
    add(17.9, type="resize", dw=320, dh=160, dur=0.7)
    if search:
        key(18.8, "/")
        for i, c in enumerate("budget"):
            add(19.1 + i * 0.12, type="type", text=c)
        key(21.0, "Escape")
    return {"events": ev}


class Rusage(ctypes.Structure):
    """rusage_info_v4 (sys/resource.h)."""
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [(n, ctypes.c_uint64) for n in (
        "user_time system_time pkg_idle_wkups interrupt_wkups pageins wired_size resident_size phys_footprint "
        "proc_start_abstime proc_exit_abstime child_user_time child_system_time child_pkg_idle_wkups "
        "child_interrupt_wkups child_pageins child_elapsed_abstime diskio_bytesread diskio_byteswritten "
        "cpu_time_qos_default cpu_time_qos_maintenance cpu_time_qos_background cpu_time_qos_utility "
        "cpu_time_qos_legacy cpu_time_qos_user_initiated cpu_time_qos_user_interactive billed_system_time "
        "serviced_system_time logical_writes lifetime_max_phys_footprint instructions cycles billed_energy "
        "serviced_energy interval_max_phys_footprint runnable_time").split()]


LIB = ctypes.CDLL("/usr/lib/libproc.dylib")


def usage(pid):
    r = Rusage()
    if LIB.proc_pid_rusage(pid, 4, ctypes.byref(r)) != 0:
        raise OSError(f"no usage for process {pid}")
    return r


def environment(profile, copy):
    # As the installed app runs (Info.plist), and never the person's own folders.
    env = {k: v for k, v in os.environ.items() if not k.startswith(("INBOX_", "RUNE_"))}
    env.update(MallocLargeCache="0", INBOX_METRICS="1", INBOX_TEST_SERVICE_PORT="47391")
    # Settings of its own too: with a profile alone, the app reads and writes the person's.
    env["RUNE_DIRS_ROOT"] = os.path.join(os.path.dirname(copy), "dirs")
    if profile == "demo":
        env["INBOX_DEMO"] = "1"
    else:
        subprocess.run(["cp", "-c", "-R", profile, copy], check=True)
        env["INBOX_PROFILE"] = copy
    return env


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(len(xs) * p))] if xs else 0.0


def timed(cmd, env, log):
    """Runs to the end under time -l: its instructions, peak footprint and output."""
    with open(log, "w") as f:
        code = subprocess.run(["/usr/bin/time", "-l", *cmd], env=env, stdout=f, stderr=subprocess.STDOUT).returncode
    text = open(log, errors="replace").read()
    if code != 0:
        sys.exit(f"{cmd[0]} exited with {code}:\n{text[-1500:]}")
    def number(words):
        m = re.search(r"(\d+)\s+" + words, text)
        return int(m.group(1)) if m else 0
    return text, {"instructions (M)": number("instructions retired") / 1e6, "peak footprint (MB)": number("peak memory footprint") / 1e6}


def read(binary, profile, work):
    return trip(binary, profile, work, read_script(), READ)


def trip(binary, profile, work, events=None, scenes=SCENES):
    script, frames = f"{work}/trip.json", f"{work}/frames.jsonl"
    json.dump(events or trip_script(not os.environ.get("PERF_NO_SEARCH")), open(script, "w"))
    env = environment(profile, f"{work}/profile") | {"RUNE_FRAME_LOG": frames}
    _, out = timed([binary, "--script", script, "--realtime", "--fps", str(FPS), "--scale", "2", "--size", "1180x760",
                    "--theme", "dark", "--at", "23", "--snap", f"{work}/end.png"], env, f"{work}/log")
    rows = [json.loads(l) for l in open(frames)]
    end, rows = rows[-1], rows[:-1]
    out["resident at end (MB)"] = (end.get("resident") or 0) / 1e6
    for name, a, b in scenes:
        part = [r for r in rows if a <= r["k"] / FPS < b]
        cpu = [r["cpu_ms"] for r in part]
        live = [r for r in part if r["commits"] or r["animating"]]
        out[f"{name}: total ms"] = sum(r["cpu_ms"] for r in live)
        out[f"{name}: p95 ms"] = pct([r["cpu_ms"] for r in live], 0.95)
        out[f"{name}: worst ms"] = max(cpu, default=0)
        out[f"{name}: live frames"] = len(live)
        out[f"{name}: rebuilds"] = sum(r["commits"] for r in part)
        out[f"{name}: texts shaped"] = sum(r["shaped"] for r in part)
    return out


def opened(binary, profile, work):
    env = environment(profile, f"{work}/profile")
    with open(f"{work}/service.log", "w") as f:
        p = subprocess.Popen([binary, "--serve"], env=env | {"INBOX_TEST_NO_KEEPER": "1"}, stdout=f, stderr=subprocess.STDOUT)
    try:
        # Listening, and past the work it does as it starts.
        time.sleep(4)
        return start(binary, profile, work, env | {"INBOX_SERVICE": "1"})
    finally:
        p.terminate(); p.wait(10)


def start(binary, profile, work, env=None):
    env = (env or environment(profile, f"{work}/profile")) | {"INBOX_EXIT_AFTER_PAINT": "1"}
    text, out = timed([binary, "--realtime", "--fps", str(FPS), "--scale", "2", "--size", "1180x760", "--theme", "dark",
                       "--at", "20", "--snap", f"{work}/end.png"], env, f"{work}/log")
    m = re.search(r"first list landed ([\d.]+) ms after launch, painted by ([\d.]+) ms", text)
    out["list landed (ms)"], out["list painted (ms)"] = float(m.group(1)), float(m.group(2))
    return out


def serve(binary, profile, work, settle=8, rest=12):
    env = environment(profile, f"{work}/profile")
    with open(f"{work}/log", "w") as f:
        p = subprocess.Popen([binary, "--serve"], env=env | {"INBOX_TEST_NO_KEEPER": "1"}, stdout=f, stderr=subprocess.STDOUT)
    try:
        time.sleep(settle)
        a = usage(p.pid); time.sleep(rest); b = usage(p.pid)
    finally:
        p.terminate(); p.wait(10)
    return {"start: instructions (M)": a.instructions / 1e6, "rest: instructions/s (K)": (b.instructions - a.instructions) / rest / 1e3,
            "rest: interrupt wakeups/s": (b.interrupt_wkups - a.interrupt_wkups) / rest,
            "rest: idle wakeups/s": (b.pkg_idle_wkups - a.pkg_idle_wkups) / rest, "footprint (MB)": b.phys_footprint / 1e6}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("what", choices=["trip", "read", "mail", "start", "open", "serve"])
    p.add_argument("profile"); p.add_argument("binary", nargs="*")
    p.add_argument("--rounds", type=int, help="default: 1 trip, 8 starts, 4 opens, 1 rest")
    p.add_argument("--keep", help="folder to keep each run's log, frames and last picture in")
    a = p.parse_args()
    made_up(a.profile)
    if a.what == "mail":
        return fill(a.profile)
    if not a.binary:
        p.error("name at least one build")
    run = {"trip": trip, "read": read, "start": start, "open": opened, "serve": serve}[a.what]
    rounds = a.rounds or {"trip": 1, "read": 1, "start": 8, "open": 4, "serve": 1}[a.what]
    seen = [collections.defaultdict(list) for _ in a.binary]
    for r in range(rounds):
        # Each round starts with the other build, so neither always runs first.
        order = list(range(len(a.binary)))
        for i in order if r % 2 == 0 else order[::-1]:
            work = tempfile.mkdtemp(prefix="aplos-perf-")
            try:
                for k, v in run(os.path.abspath(a.binary[i]), a.profile, work).items():
                    seen[i][k].append(v)
                if a.keep:
                    shutil.rmtree(f"{work}/profile", ignore_errors=True)
                    shutil.copytree(work, f"{a.keep}/{a.what}-{i}-{r}", dirs_exist_ok=True)
            finally:
                shutil.rmtree(work, ignore_errors=True)
            print(f"round {r + 1}: {os.path.basename(a.binary[i])}, load {os.getloadavg()[0]:.1f}", file=sys.stderr)
    print(f"{'':32}" + "".join(f"{os.path.basename(b)[:26]:>28}" for b in a.binary))
    for k in seen[0]:
        cells = []
        for s in seen:
            lo, hi = min(s[k]), max(s[k])
            cells.append(f"{statistics.median(s[k]):.2f}" + (f" ({lo:.1f}-{hi:.1f})" if len(s[k]) > 1 else ""))
        print(f"{k:32}" + "".join(f"{c:>28}" for c in cells))


main()
