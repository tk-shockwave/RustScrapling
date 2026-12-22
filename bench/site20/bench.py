#!/usr/bin/env python3
"""Fetch 20 public pages through the daemon of two or more binaries and compare them.

    systemd-run --user --scope -q -p MemoryMax=2G -p MemorySwapMax=0 \\
      python3 bench/site20/bench.py run --bin old=PATH --bin new=PATH \\
        --chrome PATH --lightpanda PATH --rounds 5 --out seq.jsonl
    ... run ... --rounds 3 --concurrency 4 --out par.jsonl
    python3 bench/site20/bench.py report seq.jsonl par.jsonl

Every binary gets its own daemon in a transient systemd unit with a memory
limit, an empty HOME and no display, so CPU time and peak memory are read from
its cgroup. Sites change by the minute: compare binaries only inside one run,
where they take turns, and never against numbers of another day.

"Other cores" is what the rest of the machine used meanwhile. When it is high
or differs between the binaries, the times and the CPU seconds do not compare.

To compare engines instead of versions, give the same binary several names and
set each one's environment. Without Lightpanda, for example:

    --bin chrome=PATH --bin obscura=PATH \\
      --env chrome:RUSTSCRAPLING_LIGHTPANDA_PATH= \\
      --env obscura:RUSTSCRAPLING_LIGHTPANDA_PATH= \\
      --env obscura:RUSTSCRAPLING_OBSCURA_PATH=PATH

A fetch counts as ok when it returns 120 characters or more. Two pages are
shorter by nature (nowsecure.nl, the Cloudflare challenge demo) and never count,
so the best possible score is 18 of 20.
"""
import argparse
import collections
import concurrent.futures
import json
import os
import pathlib
import random
import statistics
import subprocess
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
OK_CHARS = 120


def system_cpu():
    """CPU seconds the whole machine has spent on anything but idling."""
    fields = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
    idle, iowait = fields[3:5]
    return (sum(fields) - idle - iowait) / os.sysconf("SC_CLK_TCK")


class Daemon:
    def __init__(self, name, binary, args):
        self.name, self.binary = name, binary
        self.home = tempfile.TemporaryDirectory(prefix=f"site20-{name}-")
        self.unit = f"site20-{name}-{os.getpid()}"
        state = f"{self.home.name}/daemon.json"
        self.env = {
            "HOME": self.home.name, "XDG_CACHE_HOME": f"{self.home.name}/cache",
            "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8",
            "RUSTSCRAPLING_CHROME_PATH": args.chrome,
            "RUSTSCRAPLING_LIGHTPANDA_PATH": args.lightpanda,
            "RUSTSCRAPLING_PUBLIC_ONLY": "1",
            "RUSTSCRAPLING_LIMITBREAK": "1", "RUSTSCRAPLING_LIMITBREAK_PROFILE": "speed",
            "RUSTSCRAPLING_NO_AUTO_UPDATE": "1", "RUSTSCRAPLING_NO_AUTO_INSTALL": "1",
            "RUSTSCRAPLING_DAEMON_STATE_FILE": state,
        }
        for spec in args.env:
            target, assignment = spec.split(":", 1)
            if target == name:
                key, value = assignment.split("=", 1)
                self.env[key] = value
        self.env = {k: v for k, v in self.env.items() if v}
        limits = ["CPUQuota=400%", f"MemoryMax={args.memory_max}", "MemorySwapMax=0", "TasksMax=1024",
                  "OOMPolicy=continue", "UnsetEnvironment=DISPLAY WAYLAND_DISPLAY XAUTHORITY LD_PRELOAD"]
        subprocess.run(
            ["systemd-run", "--user", "-q", "--unit", self.unit]
            + [part for limit in limits for part in ("-p", limit)]
            + [f"--setenv={k}={v}" for k, v in self.env.items()]
            + [binary, "daemon", "--state-file", state, "serve"], check=True)
        deadline = time.time() + 20
        while not os.path.exists(state):
            if time.time() > deadline:
                raise SystemExit(f"{name}: the daemon did not start; see journalctl --user -u {self.unit}")
            time.sleep(0.05)
        group = subprocess.check_output(
            ["systemctl", "--user", "show", "-P", "ControlGroup", self.unit], text=True).strip()
        self.cgroup = pathlib.Path("/sys/fs/cgroup" + group)

    def stat(self, file, key):
        return next(int(line.split()[1]) for line in (self.cgroup / file).read_text().splitlines()
                    if line.split()[0] == key)

    def cpu(self):
        return self.stat("cpu.stat", "usage_usec") / 1e6

    def fetch(self, url):
        cpu, machine, start = self.cpu(), system_cpu(), time.time()
        row = {"ok": False, "chars": 0}
        try:
            done = subprocess.run([self.binary, "auto", url, "--format", "json"], env=self.env,
                                  capture_output=True, text=True, timeout=90)
        except subprocess.TimeoutExpired:
            return row | {"ms": 90_000, "err": "bench_timeout"}
        cpu, machine, seconds = self.cpu() - cpu, system_cpu() - machine, time.time() - start
        row |= {"ms": round(seconds * 1000), "cpu": round(cpu, 2), "other_cores": round((machine - cpu) / seconds, 1)}
        try:
            page = json.loads(done.stdout)
            text = page["content"]["text"]
            row |= {"ok": len(text) >= OK_CHARS, "chars": len(text), "tier": page["tier"],
                    "status": page.get("status"), "protocol": page.get("protocol"), "head": text[:80]}
        except (json.JSONDecodeError, KeyError, TypeError):
            try:
                error = json.loads(done.stderr.strip().splitlines()[-1])["error"]
                row |= {"err": error["kind"], "message": error["message"][:200], "attempts": error.get("attempts")}
            except (json.JSONDecodeError, KeyError, IndexError, TypeError):
                row |= {"err": "unreadable", "message": done.stderr[-200:]}
        return row

    def totals(self):
        return {"cpu_s": round(self.cpu(), 1),
                "peak_mib": round(int((self.cgroup / "memory.peak").read_text()) / 2**20),
                "oom_kill": self.stat("memory.events", "oom_kill")}

    def stop(self):
        subprocess.run(["systemctl", "--user", "stop", self.unit], capture_output=True)
        self.home.cleanup()


def run(args):
    urls = pathlib.Path(args.urls).read_text().split()
    order = random.Random(7)
    daemons = []
    with open(args.out, "x") as out:
        def one(daemon, number, url):
            row = {"bin": daemon.name, "round": number, "concurrency": args.concurrency, "url": url}
            out.write(json.dumps(row | daemon.fetch(url), ensure_ascii=False) + "\n")
            out.flush()

        try:
            for spec in args.bin:
                name, path = spec.split("=", 1)
                daemons.append(Daemon(name, os.path.abspath(path), args))
            for number in range(args.rounds):
                order.shuffle(urls)
                turn = daemons if number % 2 == 0 else daemons[::-1]
                if args.concurrency == 1:
                    for i, url in enumerate(urls):
                        for daemon in turn if i % 2 == 0 else turn[::-1]:
                            one(daemon, number, url)
                else:
                    for daemon in turn:
                        with concurrent.futures.ThreadPoolExecutor(args.concurrency) as pool:
                            list(pool.map(lambda url: one(daemon, number, url), urls))
                print("round", number, {d.name: d.totals() for d in daemons}, flush=True)
            for daemon in daemons:
                out.write(json.dumps({"bin": daemon.name, "concurrency": args.concurrency,
                                      "totals": daemon.totals()}) + "\n")
        finally:
            for daemon in daemons:
                daemon.stop()


def report(args):
    for path in args.files:
        rows = [json.loads(line) for line in open(path)]
        fetches = [r for r in rows if "url" in r]
        names = list(dict.fromkeys(r["bin"] for r in fetches))
        cell = collections.defaultdict(list)
        for r in fetches:
            cell[r["url"], r["bin"]].append(r)
        print(f"\n{path} (concurrency {fetches[0]['concurrency']})\n")
        print("| binary | ok | median ms | sum s | CPU s | peak MiB | OOM kills | other cores |\n|---|---:|---:|---:|---:|---:|---:|---:|")
        for name in names:
            mine = [r for r in fetches if r["bin"] == name]
            total = next((r["totals"] for r in rows if "totals" in r and r["bin"] == name), {})
            print(f"| {name} | {sum(r['ok'] for r in mine)}/{len(mine)} | {statistics.median(r['ms'] for r in mine):.0f} "
                  f"| {sum(r['ms'] for r in mine) / 1000:.0f} | {total.get('cpu_s')} | {total.get('peak_mib')} | {total.get('oom_kill')} "
                  f"| {statistics.mean(r.get('other_cores', 0) for r in mine):.1f} |")
        print("\n| url | " + " | ".join(names) + " |\n|---|" + "---|" * len(names))
        for url in dict.fromkeys(r["url"] for r in fetches):
            shown = []
            for name in names:
                got = cell[url, name]
                ends = "/".join(sorted({r.get("tier") or r["err"] for r in got}))
                shown.append(f"{sum(r['ok'] for r in got)}/{len(got)} {statistics.median(r['ms'] for r in got):.0f} ms "
                             f"{statistics.median(r['chars'] for r in got):.0f} chars {ends}")
            print(f"| {url.split('//')[1][:44]} | " + " | ".join(shown) + " |")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(required=True)
    p = commands.add_parser("run")
    p.add_argument("--bin", action="append", required=True, metavar="NAME=PATH")
    p.add_argument("--chrome", required=True)
    p.add_argument("--lightpanda", required=True)
    p.add_argument("--env", action="append", default=[], metavar="NAME:KEY=VALUE",
                   help="set a variable for one binary; an empty value removes it")
    p.add_argument("--urls", default=HERE / "urls.txt")
    p.add_argument("--rounds", type=int, default=5)
    p.add_argument("--concurrency", type=int, default=1)
    p.add_argument("--memory-max", default="3G", help="limit of each daemon")
    p.add_argument("--out", required=True)
    p.set_defaults(do=run)
    p = commands.add_parser("report")
    p.add_argument("files", nargs="+")
    p.set_defaults(do=report)
    args = parser.parse_args()
    args.do(args)


if __name__ == "__main__":
    main()
