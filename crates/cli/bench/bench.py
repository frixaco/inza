#!/usr/bin/env python3
"""Benchmark of the `inza` CLI on a large generated collection.

    cargo build --release -p inza-cli
    python3 crates/cli/bench/bench.py --bin OLD/inza --bin target/release/inza \
        --server http://127.0.0.1:18200 --out results.json
    python3 crates/cli/bench/bench.py --compare results.json

The collection is generated from a fixed seed, so each run uses the same
content: by default one deck of 10 000 notes and 39 decks of 1 000 notes
(49 000 notes, about 73 000 cards), hierarchical tags, and 2 000 media
files. Standard output is read through a pipe, as an agent reads it.

Each command runs `--runs` times; the result is the median and the lowest
wall time, and the highest peak memory. With several `--bin`, the binaries
take turns for each run of each command, so machine load affects them the
same way; the load average is in the results.

With `--server` (a server with DEV_ISSUER=1; default $INZA_TEST_SERVER), it
also times a full push with media, a full pull into an empty profile, and a
sync with nothing to do, each on a new account. crates/cli/tests/server.sh
starts one:

    crates/cli/tests/server.sh --run python3 crates/cli/bench/bench.py --bin ...

A row times only a command that did its work: the collection and the
results of the timed reads are checked once per binary.
"""

import argparse
import json
import os
import pty
import random
import select
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import zlib

WORDS = (
    "water fire earth stone river cloud light shadow window garden bridge "
    "market letter number answer question morning evening winter summer "
    "mountain forest island ocean desert valley street village castle tower "
    "teacher student doctor farmer singer writer painter driver baker sailor "
    "red blue green yellow purple orange gray quick slow bright quiet loud "
    "open close begin finish carry follow listen remember forget travel"
).split()


# ---- the collection ----


def png(w, h, rnd):
    """A valid PNG with noisy pixels (does not compress much)."""

    def chunk(kind, data):
        c = kind + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c))

    rows = b"".join(b"\x00" + rnd.randbytes(w * 3) for _ in range(h))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(rows, 1))
        + chunk(b"IEND", b"")
    )


def phrase(rnd, n):
    return " ".join(rnd.choice(WORDS) for _ in range(n))


def q(s):
    return json.dumps(s, ensure_ascii=False)


def note_yaml(rnd, deck_no, i, media):
    nid = f"n{deck_no:02}-{i:05}"
    tags = [f"level/l{rnd.randint(1, 5)}", f"topic/{rnd.choice(WORDS)}"]
    if i % 97 == 0:
        tags.append("marker")
    kind = i % 10
    lines = [f"  - id: {nid}", f"    tags: [{', '.join(tags)}]"]
    if kind < 6:
        lines += [
            "    type: prompt_response",
            f"    prompt: {q(phrase(rnd, 6) + ' <b>' + rnd.choice(WORDS) + '</b>?')}",
            f"    answer: {q(phrase(rnd, 12))}",
        ]
        if kind < 3:
            lines.append(f"    reverse: {q(phrase(rnd, 5))}")
        if kind == 5:
            lines.append(f"    hint: {q(phrase(rnd, 2))}")
    else:
        text = " ".join(
            f'<span data-cloze="c{c}">{phrase(rnd, 2)}</span> {phrase(rnd, 4)}'
            for c in range(1, 1 + (kind - 5))
        )
        lines += ["    type: cloze", f"    text: {q(phrase(rnd, 3) + ' ' + text)}"]
        lines.append(f"    extra: {q(phrase(rnd, 8))}")
    if media is not None:
        lines += [
            "    media:",
            "      - kind: image",
            f"        src: assets/images/{media}",
            f"        alt: {q(phrase(rnd, 3))}",
        ]
    return "\n".join(lines)


def generate(root, big, decks, small, media):
    """Writes the deck packages under `root`; returns their paths."""
    rnd = random.Random(4)
    paths = []
    media_left = media
    for d in range(decks):
        n = big if d == 0 else small
        deck_dir = os.path.join(root, f"deck{d:02}")
        os.makedirs(os.path.join(deck_dir, "notes"))
        with open(os.path.join(deck_dir, "deck.yaml"), "w") as f:
            title = "Big deck" if d == 0 else f"Deck {d:02}"
            f.write(f"format: open-deck\nid: bench/d{d:02}\ntitle: {title}\nlanguage: en\n")
        # Media: half in the big deck, the rest spread over the others.
        want = media // 2 if d == 0 else (media - media // 2) // max(1, decks - 1)
        want = min(want, media_left, n)
        media_left -= want
        every = max(1, n // want) if want else 0
        if want:
            os.makedirs(os.path.join(deck_dir, "assets", "images"))
        files = 0
        per_file = 500
        for start in range(0, n, per_file):
            out = ["notes:"]
            for i in range(start, min(n, start + per_file)):
                m = None
                if want and i % every == 0 and files < want:
                    m = f"img{i:05}.png"
                    side = rnd.randint(24, 72)
                    with open(os.path.join(deck_dir, "assets", "images", m), "wb") as f:
                        f.write(png(side, side, rnd))
                    files += 1
                out.append(note_yaml(rnd, d, i, m))
            with open(os.path.join(deck_dir, "notes", f"{start:05}.yaml"), "w") as f:
                f.write("\n".join(out) + "\n")
        paths.append(deck_dir)
    return paths


# ---- running ----


class Runner:
    def __init__(self, binary, work):
        self.bin = os.path.abspath(binary)
        self.work = work

    def env(self, profile):
        e = dict(os.environ)
        for k in ("INZA_SERVER", "INZA_PROFILE", "INZA_CLIENT_ID", "NO_COLOR"):
            e.pop(k, None)
        e["INZA_DATA_DIR"] = os.path.join(self.work, profile)
        return e

    def run(self, profile, args, check=True):
        """Runs once; returns (seconds, peak RSS in MiB, stdout bytes)."""
        err = tempfile.TemporaryFile()
        t0 = time.perf_counter()
        p = subprocess.Popen(
            [self.bin, *args],
            env=self.env(profile),
            cwd=self.work,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=err,
        )
        out = p.stdout.read()
        _, status, ru = os.wait4(p.pid, 0)
        dt = time.perf_counter() - t0
        p.returncode = os.waitstatus_to_exitcode(status)
        if check and p.returncode != 0:
            err.seek(0)
            raise SystemExit(
                f"inza {' '.join(args)} failed ({p.returncode}):\n"
                f"{out.decode(errors='replace')[:2000]}{err.read().decode(errors='replace')[:2000]}"
            )
        rss = ru.ru_maxrss / (1 << 20 if sys.platform == "darwin" else 1 << 10)
        return dt, rss, out

    def json(self, profile, args):
        return json.loads(self.run(profile, [*args, "--json"])[2])


def stat(samples):
    ts = [s[0] for s in samples]
    return {
        "median_ms": round(statistics.median(ts) * 1000, 1),
        "min_ms": round(min(ts) * 1000, 1),
        "rss_mib": round(max(s[1] for s in samples), 1),
        "out_kib": round(len(samples[-1][2]) / 1024, 1),
        "runs": len(ts),
    }


def copy_profile(r, src, dst):
    shutil.rmtree(os.path.join(r.work, dst), ignore_errors=True)
    shutil.copytree(os.path.join(r.work, src), os.path.join(r.work, dst))


def interactive_study(r, profile, deck, cards):
    """Seconds per card in the terminal loop: reveal with Enter, grade Good."""
    pid, fd = pty.fork()
    if pid == 0:
        env = r.env(profile)
        env["TERM"] = "xterm"
        os.execve(r.bin, [r.bin, "study", "--deck", deck], env)
    buf = b""
    done = 0
    t0 = time.perf_counter()
    deadline = t0 + 600
    while done < cards and time.perf_counter() < deadline:
        ready, _, _ = select.select([fd], [], [], 10)
        if not ready:
            break
        try:
            chunk = os.read(fd, 65536)
        except OSError:
            break
        if not chunk:
            break
        buf += chunk
        while True:
            if b"Type the answer" in buf:
                buf = buf.split(b"Type the answer", 1)[1]
                os.write(fd, b"x\n")
            elif b"show the answer" in buf:
                buf = buf.split(b"show the answer", 1)[1]
                os.write(fd, b"\n")
            elif b"q quit:" in buf:
                buf = buf.split(b"q quit:", 1)[1]
                os.write(fd, b"3\n")
                done += 1
            else:
                break
    dt = time.perf_counter() - t0
    try:
        os.write(fd, b"q\n")
    except OSError:
        pass
    os.waitpid(pid, 0)
    os.close(fd)
    if done < cards:
        raise SystemExit(f"interactive study answered {done} of {cards} cards")
    return dt / cards


def check_collection(r, profile, decks, args):
    """Fails unless the profile has the whole collection and the filtered
    reads find something, so no row times a command that did nothing."""
    rows = r.json(profile, ["deck", "list"])
    notes = sum(d["notes"] for d in rows)
    want = args.big + args.small * (len(decks) - 1)
    if len(rows) != len(decks) or notes != want:
        raise SystemExit(f"{r.bin}: {len(rows)} decks, {notes} notes; want {len(decks)}, {want}")
    for cmd in (
        ["card", "list", "--text", "castle tower", "--limit", "1"],
        ["card", "list", "--tag", "marker", "--limit", "1"],
        ["note", "list", "bench/d00", "--tag", "marker", "--limit", "1"],
    ):
        if not r.json(profile, cmd):
            raise SystemExit(f"{r.bin}: inza {' '.join(cmd)} found nothing")
    if r.json(profile, ["study", "--show-back"]).get("card_id") is None:
        raise SystemExit(f"{r.bin}: nothing is due")


def bench(args):
    work = os.path.abspath(args.work)
    os.makedirs(work, exist_ok=True)
    pkg_root = os.path.join(work, "packages")
    spec = f"{args.big}/{args.decks}/{args.small}/{args.media}"
    stamp = os.path.join(pkg_root, "SPEC")
    if not (os.path.exists(stamp) and open(stamp).read() == spec):
        shutil.rmtree(pkg_root, ignore_errors=True)
        print(f"Generating the collection ({spec}) …", file=sys.stderr)
        generate(pkg_root, args.big, args.decks, args.small, args.media)
        with open(stamp, "w") as f:
            f.write(spec)
    decks = sorted(
        os.path.join(pkg_root, d) for d in os.listdir(pkg_root) if d.startswith("deck")
    )
    big = decks[0]
    runners = []
    for i, b in enumerate(args.bin):
        r = Runner(b, os.path.join(work, f"run{i}"))
        shutil.rmtree(r.work, ignore_errors=True)
        os.makedirs(os.path.join(r.work, "empty"))
        r.res = {}
        runners.append(r)
        print(f"bin {i}: {r.bin}", file=sys.stderr)
    n = args.runs

    def show(name):
        ms = "  ".join(f"{r.res[name]['median_ms']:>9.1f}" for r in runners)
        print(f"  {name:<36} {ms} ms", file=sys.stderr)

    def t(name, profile, cmd, runs=n, fresh_from=None, after=None):
        """Runs `cmd` `runs` times on each binary, in turns."""
        samples = [[] for _ in runners]
        for _ in range(runs):
            for r, out in zip(runners, samples):
                if fresh_from is not None:
                    copy_profile(r, fresh_from, profile)
                out.append(r.run(profile, cmd))
                if after:
                    after(r)
        for r, out in zip(runners, samples):
            r.res[name] = stat(out)
        show(name)

    def each(name, fn, runs=1):
        """Times `fn(r)` (seconds) on each binary, in turns."""
        got = [[] for _ in runners]
        for _ in range(runs):
            for r, out in zip(runners, got):
                out.append(fn(r))
        for r, out in zip(runners, got):
            r.res[name] = {
                "median_ms": round(statistics.median(out) * 1000, 1),
                "min_ms": round(min(out) * 1000, 1),
                "runs": len(out),
            }
        show(name)

    # Startup: no store.
    t("startup: --version", "none", ["--version"], runs=n * 4)
    t("help (topics)", "none", ["help"], runs=n * 4)
    t("deck check 10k", "none", ["deck", "check", big, "--json"])

    # Import: the big deck into an empty store, then every other deck.
    t("deck import 10k (empty store)", "imp", ["deck", "import", big, "--yes", "--json"],
      runs=max(1, n // 2), fresh_from="empty")

    def import_rest(r):
        t0 = time.perf_counter()
        for d in decks[1:]:
            r.run("imp", ["deck", "import", d, "--yes", "--json"])
        return time.perf_counter() - t0

    each(f"deck import {len(decks) - 1} × 1k (total)", import_rest)
    for r in runners:
        copy_profile(r, "imp", "full")
    t("deck import 10k --preview (unchanged)", "full",
      ["deck", "import", big, "--preview", "--json"], runs=max(1, n // 2))

    # Review history: answers through the agent path.
    t("study --grade (next card)", "full",
      ["study", "--deck", "bench/d00", "--grade", "good", "--json"], runs=args.answers)
    card = runners[0].json("full", ["study", "--deck", "bench/d01", "--show-back"])["card_id"]
    t("study --card ID --grade", "full", ["study", "--card", card, "--grade", "good", "--json"])
    for r in runners:
        copy_profile(r, "full", "read")
        check_collection(r, "read", decks, args)

    note = card.rsplit(":", 1)[0]
    reads = [
        ("status", ["status"]),
        ("status --json", ["status", "--json"]),
        ("deck list", ["deck", "list"]),
        ("deck list --json", ["deck", "list", "--json"]),
        ("note list 10k", ["note", "list", "bench/d00"]),
        ("note list 10k --json", ["note", "list", "bench/d00", "--json"]),
        ("note list --tag marker", ["note", "list", "bench/d00", "--tag", "marker"]),
        ("note show", ["note", "show", note]),
        ("note show --json", ["note", "show", note, "--json"]),
        ("card list", ["card", "list"]),
        ("card list --limit 0 (all)", ["card", "list", "--limit", "0"]),
        ("card list (all) --json", ["card", "list", "--json"]),
        ("card list --deck 10k", ["card", "list", "--deck", "bench/d00"]),
        ("card list --text", ["card", "list", "--text", "castle tower"]),
        ("card list --tag marker", ["card", "list", "--tag", "marker"]),
        ("card list --state due --json", ["card", "list", "--state", "due", "--json"]),
        ("card list --limit 20", ["card", "list", "--limit", "20"]),
        ("card show --back", ["card", "show", card, "--back"]),
        ("card show --json", ["card", "show", card, "--json"]),
        ("card history", ["card", "history", card]),
        ("tags", ["tags"]),
        ("tags --json", ["tags", "--json"]),
        ("stats", ["stats"]),
        ("stats --json", ["stats", "--json"]),
        ("stats --deck", ["stats", "--deck", "bench/d00"]),
        ("study --json --show-back", ["study", "--json", "--show-back"]),
        ("study --deck --json", ["study", "--deck", "bench/d01", "--json"]),
        ("conflicts", ["conflicts"]),
        ("settings show", ["settings", "show"]),
    ]
    for name, cmd in reads:
        t(name, "read", cmd)

    # Export: a folder and a ZIP of the big deck.
    for name, out in (("deck export 10k (folder)", "export"), ("deck export 10k (zip)", "export.zip")):
        def gone(r, out=out):
            p = os.path.join(r.work, out)
            shutil.rmtree(p) if os.path.isdir(p) else os.remove(p)
        t(name, "read", ["deck", "export", "bench/d00", out, "--json"], after=gone)

    # The terminal loop, per card.
    def tty(r):
        copy_profile(r, "read", "tty")
        return interactive_study(r, "tty", "bench/d02", args.tty_cards)

    each("study (terminal), per card", tty, runs=max(1, n // 2))

    if args.server:
        sync_bench(runners, args, t)

    load = [round(x, 2) for x in os.getloadavg()]
    return {
        "collection": spec,
        "load_before": args.load_before,
        "load_after": load,
        "cpus": os.cpu_count(),
        "bins": [
            {"bin": r.bin, "binary_bytes": os.path.getsize(r.bin), "results": r.res}
            for r in runners
        ],
    }


def sync_bench(runners, args, t):
    """A full push with media from the read store, a full pull into an
    empty profile, then a sync with nothing to do; a new account each run."""
    k = iter(range(1 << 30))
    stamp = f"{int(time.time())}-{os.getpid()}"

    def login(r):
        acc = f"bench-{stamp}-{next(k)}"
        copy_profile(r, "read", "push")
        shutil.rmtree(os.path.join(r.work, "pull"), ignore_errors=True)
        for p in ("push", "pull"):
            r.run(p, ["login", "--server", args.server, "--account", acc, "--json"])

    runs = max(1, args.runs // 2)
    # Each binary's runs need their own accounts: run the three steps
    # together per account.
    samples = {name: [[] for _ in runners] for name in ("push", "pull", "noop")}
    for _ in range(runs):
        for i, r in enumerate(runners):
            login(r)
            samples["push"][i].append(r.run("push", ["sync", "--media", "none", "--json"]))
            samples["pull"][i].append(r.run("pull", ["sync", "--media", "all", "--json"]))
            samples["noop"][i].append(r.run("pull", ["sync", "--media", "none", "--json"]))
            v = json.loads(samples["push"][i][-1][2])
            if not v["up_to_date"] or v["unsent_changes"] or v["media"]["uploaded"] == 0:
                raise SystemExit(f"the push did not finish: {v}")
            v = json.loads(samples["pull"][i][-1][2])
            if not v["up_to_date"] or v["media"]["downloaded"] == 0:
                raise SystemExit(f"the pull did not finish: {v}")
    for key, name in (
        ("push", "sync: push all, upload media"),
        ("pull", "sync: pull all, download media"),
        ("noop", "sync: nothing to do"),
    ):
        for r, s in zip(runners, samples[key]):
            r.res[name] = stat(s)
        ms = "  ".join(f"{r.res[name]['median_ms']:>9.1f}" for r in runners)
        print(f"  {name:<36} {ms} ms", file=sys.stderr)


def compare(paths):
    """Before/after table: the first and last binary of one result file,
    or the first binary of each of two files."""
    files = [json.load(open(p)) for p in paths]
    bins = files[0]["bins"] if len(files) == 1 else [f["bins"][0] for f in files]
    a, b = bins[0], bins[-1]
    for f in files:
        print(f"collection {f['collection']}, {f['cpus']} CPUs, "
              f"load {f['load_before']} → {f['load_after']}")
    print(f"before: {a['bin']}\nafter:  {b['bin']}")
    print(f"binary: {a['binary_bytes'] / 1e6:.1f} MB → {b['binary_bytes'] / 1e6:.1f} MB\n")
    print(f"| {'command':<38} | {'before ms':>10} | {'after ms':>10} | {'change':>7} | {'peak RSS MiB':>13} |")
    print(f"|{'-' * 40}|{'-' * 12}|{'-' * 12}|{'-' * 9}|{'-' * 15}|")
    for k, va in a["results"].items():
        vb = b["results"].get(k)
        if not vb:
            continue
        x, y = va["median_ms"], vb["median_ms"]
        ch = f"{(y - x) / x * 100:+.0f}%" if x else "-"
        rss = ""
        if "rss_mib" in va and "rss_mib" in vb:
            rss = f"{va['rss_mib']:.0f} → {vb['rss_mib']:.0f}"
        print(f"| {k:<38} | {x:>10.1f} | {y:>10.1f} | {ch:>7} | {rss:>13} |")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", action="append", default=[],
                    help="an inza binary; repeat to run several in turns, under the same load")
    ap.add_argument("--work", default=os.path.join(tempfile.gettempdir(), "inza-cli-bench"))
    ap.add_argument("--out", help="write the results as JSON here")
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--big", type=int, default=10_000, help="notes in the big deck")
    ap.add_argument("--decks", type=int, default=40)
    ap.add_argument("--small", type=int, default=1_000, help="notes in each other deck")
    ap.add_argument("--media", type=int, default=2_000)
    ap.add_argument("--answers", type=int, default=30, help="`study --grade` runs")
    ap.add_argument("--tty-cards", type=int, default=15)
    ap.add_argument("--server", default=os.environ.get("INZA_TEST_SERVER"),
                    help="a server with DEV_ISSUER=1, for the sync rows (default: $INZA_TEST_SERVER)")
    ap.add_argument("--compare", nargs="+", metavar="RESULTS",
                    help="print a before/after table from result files")
    args = ap.parse_args()
    if args.compare:
        compare(args.compare)
        return
    if not args.bin:
        ap.error("--bin is required")
    args.load_before = [round(x, 2) for x in os.getloadavg()]
    out = bench(args)
    text = json.dumps(out, indent=2)
    if args.out:
        with open(args.out, "w") as f:
            f.write(text + "\n")
    else:
        print(text)


if __name__ == "__main__":
    main()
