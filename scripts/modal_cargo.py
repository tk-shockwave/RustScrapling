#!/usr/bin/env python3
"""Run cargo on Modal instead of this PC.

    scripts/modal_cargo.py [--src DIR] [--fetch release/rustscrapling --out FILE] -- <cargo args>

    scripts/modal_cargo.py -- test -p rustscrapling-extract --locked
    scripts/modal_cargo.py --fetch release/rustscrapling --out /tmp/rs -- build --release --locked -p rustscrapling-cli

The worktree (without target/, .git and _workspace/) is uploaded, built in an
Arch Linux container (same glibc and libxml2.so.16 as this PC, so a fetched
binary runs here) with 16 CPUs and 32 GiB, and the cargo exit code is
returned. Like the CI `linux` job, the container has the pinned Obscura
(`RUSTSCRAPLING_OBSCURA_PATH`), a system Chrome (Arch's Chromium), an IPv6
loopback address and `CI=true`.
Registry and target directories live on the Modal volume
`rustscrapling-cargo`, one target directory per worktree name, so repeated
runs are incremental. Requires the `modal` CLI to be logged in.

Run it with the Python that has `modal` installed, for example
`~/.local/share/uv/tools/modal/bin/python scripts/modal_cargo.py ...`.
"""
import argparse
import pathlib
import re
import subprocess
import sys

import modal

if modal.is_local():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--src", help="worktree to build (default: git top level of the current directory)")
    p.add_argument("--name", help="target directory name on the volume (default: worktree directory name)")
    p.add_argument("--fetch", help="file under the target directory to download, e.g. release/rustscrapling")
    p.add_argument("--out", help="local path for --fetch")
    p.add_argument("--timeout", type=int, default=3600)
    p.add_argument("cargo", nargs=argparse.REMAINDER)
    args = p.parse_args()
    cargo_args = args.cargo[1:] if args.cargo[:1] == ["--"] else args.cargo
    if not cargo_args:
        p.error("give cargo arguments after --")
    if args.fetch and not args.out:
        p.error("--fetch needs --out")
    src = pathlib.Path(args.src or subprocess.check_output(["git", "rev-parse", "--show-toplevel"], text=True).strip()).resolve()
    name = args.name or src.name
    timeout = args.timeout
    # The pin the CLI installs, so a version bump reaches this image too.
    pin = (src / "crates/rustscrapling-cli/src/install/obscura.rs").read_text()
    obscura = re.search(r'asset: "(obscura-x86_64-linux[^"]*)",\s*sha256: "([0-9a-f]{64})"', pin)
    obscura_version = re.search(r'const VERSION: &str = "([^"]+)"', pin)
    if not obscura or not obscura_version:
        sys.exit("modal_cargo: no Obscura pin found in install/obscura.rs")
    asset, sha256 = obscura.groups()
    version = obscura_version.group(1)
else:  # inside the container: the image below is already built
    src, name, timeout = pathlib.Path("/src"), "", 3600
    asset = sha256 = version = ""

image = (
    modal.Image.from_registry("archlinux:latest")
    .run_commands(
        "pacman -Syu --noconfirm --needed base-devel clang cmake nasm pkgconf libxml2 mold git rustup python iproute2 chromium",
        "rustup default stable && rustup component add clippy rustfmt",
        "pacman -Scc --noconfirm",
    )
    .run_commands(
        "mkdir -p /opt/obscura",
        f"curl -fsSL -o /tmp/obscura.tar.gz https://github.com/h4ckf0r0day/obscura/releases/download/v{version}/{asset}",
        f"echo '{sha256}  /tmp/obscura.tar.gz' | sha256sum -c -",
        "tar -xzf /tmp/obscura.tar.gz -C /opt/obscura && rm /tmp/obscura.tar.gz",
        # Outside PATH, as in CI: tests that unset the variable expect no Obscura.
        "ln -sf \"$(find /opt/obscura -type f -name obscura -perm -u+x | head -n1)\" /opt/obscura.bin && /opt/obscura.bin --version",
        # GitHub's runners have google-chrome, which the CLI tries before Obscura.
        # Chrome refuses to run as root with its sandbox on.
        "printf '#!/bin/sh\\nexec /usr/bin/chromium --no-sandbox \"$@\"\\n' > /usr/bin/google-chrome && chmod 755 /usr/bin/google-chrome",
        "google-chrome --version",
    )
    .env({"PATH": "/root/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/bin", "CARGO_HOME": "/cache/cargo",
          "RUSTUP_HOME": "/root/.rustup", "RUSTSCRAPLING_OBSCURA_PATH": "/opt/obscura.bin",
          "CI": "true"})  # as on GitHub Actions: tests that unset the path must not auto-install
    .add_local_dir(src, "/src", ignore=["target", "**/target", ".git", "**/.git", "_workspace", "node_modules"])
)
vol = modal.Volume.from_name("rustscrapling-cargo", create_if_missing=True)
app = modal.App("rustscrapling-cargo")


@app.function(image=image, volumes={"/cache": vol}, cpu=16, memory=32768, timeout=timeout)
def run(cargo_args, name, fetch, color):
    import os
    import shutil

    # `lo` has only 127.0.0.1 here; the IPv6 failover tests bind ::1.
    subprocess.run(["ip", "-6", "addr", "add", "::1/128", "dev", "lo"], check=True)

    target = f"/cache/target/{name}"
    os.makedirs(target, exist_ok=True)
    shutil.copytree("/src", "/work", symlinks=True)
    env = dict(os.environ, CARGO_TARGET_DIR=target, CARGO_TERM_COLOR=color,
               CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold")
    code = subprocess.call(["cargo", *cargo_args], cwd="/work", env=env)
    data = None
    if fetch and code == 0:
        path = pathlib.Path(target) / fetch
        data = path.read_bytes() if path.is_file() else None
    vol.commit()
    return code, data


if __name__ == "__main__":
    with modal.enable_output(), app.run():
        code, data = run.remote(cargo_args, name, args.fetch, "always" if sys.stdout.isatty() else "never")
    if args.fetch:
        if data is None:
            print(f"modal_cargo: {args.fetch} was not produced", file=sys.stderr)
            code = code or 1
        else:
            out = pathlib.Path(args.out)
            out.write_bytes(data)
            out.chmod(0o755)
            print(f"modal_cargo: wrote {out} ({len(data)} bytes)", file=sys.stderr)
    sys.exit(code)
