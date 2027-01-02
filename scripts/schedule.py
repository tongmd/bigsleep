#!/usr/bin/env python3
"""Manage the current user's macOS BigSleep schedule."""

import argparse
import fcntl
import json
import os
from pathlib import Path
import plistlib
import re
import stat
import subprocess
import sys
import tempfile
import time


LABEL = "local.bigsleep.daily"
DOMAIN = f"gui/{os.getuid()}"
SERVICE = f"{DOMAIN}/{LABEL}"
PLIST = Path.home() / "Library" / "LaunchAgents" / f"{LABEL}.plist"


def schedule(binary, clock):
    hour, minute = map(int, clock.split(":"))
    return {
        "Label": LABEL,
        "ProgramArguments": [str(binary), "run", "--scheduled"],
        # launchd coalesces missed calendar events when the Mac wakes up.
        "StartCalendarInterval": {"Hour": hour, "Minute": minute},
        "EnvironmentVariables": {
            "BIGSLEEP_AGENT": LABEL,
            "PATH": f"{Path.home()}/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        },
        "ProcessType": "Background",
        "Umask": 0o077,
        "StandardOutPath": os.devnull,
        "StandardErrorPath": os.devnull,
    }


def launchctl(*args):
    # Never echo launchctl output: even the inventory can contain credentials.
    result = subprocess.run(
        ["/bin/launchctl", *args], stdin=subprocess.DEVNULL,
        capture_output=True, text=True, errors="replace", timeout=20,
    )
    if args[0] == "print" and result.returncode == 113 and "Could not find service" in result.stderr:
        return None
    if result.returncode:
        raise RuntimeError(f"launchctl {args[0]} failed ({result.returncode})")
    return result.stdout


def inspect():
    try:
        info = PLIST.lstat()
    except FileNotFoundError:
        config = None
    else:
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_size > 65536:
            raise RuntimeError("Unsafe LaunchAgent file")
        try:
            config = plistlib.loads(PLIST.read_bytes())
            calendar = config["StartCalendarInterval"]
            clock = f'{calendar["Hour"]:02d}:{calendar["Minute"]:02d}'
            binary = config["ProgramArguments"][0]
            if config != schedule(binary, clock):
                raise ValueError
        except (ValueError, TypeError, KeyError, IndexError, plistlib.InvalidFileException):
            raise RuntimeError("Refusing to manage an unrecognized LaunchAgent file") from None

    details = launchctl("print", SERVICE)
    status = {"label": LABEL, "installed": config is not None, "loaded": details is not None}
    if config:
        status.update(binary=binary, time=clock)
    if details is not None:
        lines = {line.strip() for line in details.splitlines()}
        if not config or not {f"path = {PLIST}", f"program = {binary}", f"BIGSLEEP_AGENT => {LABEL}"} <= lines:
            raise RuntimeError("Refusing to manage a different job under this label")
        for field in ("state", "runs", "last exit code"):
            match = re.search(rf"^\s*{field} = ([-a-z0-9 ]+)$", details, re.M)
            if match:
                status[field.replace(" ", "_")] = match[1]
    return config, status


def write_config(config, replace):
    with tempfile.NamedTemporaryFile(dir=PLIST.parent, delete=False) as tmp:
        path = Path(tmp.name)
        try:
            plistlib.dump(config, tmp)
            tmp.flush()
            os.fsync(tmp.fileno())
            if replace:
                os.replace(path, PLIST)
            else:
                os.link(path, PLIST)  # Never overwrite an existing unmanaged file.
        finally:
            path.unlink(missing_ok=True)


def manage(args):
    old, status = inspect()
    new = None
    if args.command == "install":
        binary = args.binary.expanduser().absolute()
        if not binary.is_file() or not os.access(binary, os.X_OK):
            raise RuntimeError("BigSleep binary is missing or not executable")
        new = schedule(binary, args.time)
    if new == old and status["loaded"] == bool(new):
        return status
    if status["loaded"]:
        if status.get("state") == "running":
            raise RuntimeError("A scheduled run is active. Retry when it finishes")
        launchctl("bootout", SERVICE)
        # bootout may return while the service is still being removed.
        for _ in range(40):
            if launchctl("print", SERVICE) is None:
                break
            time.sleep(0.05)
        else:
            raise RuntimeError("LaunchAgent is still unloading. Retry shortly")
    try:
        if new is None:
            PLIST.unlink()
        else:
            if new != old:
                write_config(new, old is not None)
            launchctl("bootstrap", DOMAIN, str(PLIST))
    except (OSError, RuntimeError, subprocess.TimeoutExpired):
        # Restore our previous schedule only if the failed change did not load.
        current, after = inspect()
        if not after["loaded"]:
            if current != old:
                if old:
                    write_config(old, current is not None)
                else:
                    PLIST.unlink()
            if status["loaded"]:
                launchctl("bootstrap", DOMAIN, str(PLIST))
        raise
    return inspect()[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    install = commands.add_parser("install")
    install.add_argument("--binary", "--bin", type=Path, default=Path.home() / ".local/bin/bigsleep")
    install.add_argument("--time", default="03:30", help="local HH:MM (default 03:30)")
    commands.add_parser("status")
    commands.add_parser("remove")
    args = parser.parse_args()
    if args.command == "install" and not re.fullmatch(r"(?:[01][0-9]|2[0-3]):[0-5][0-9]", args.time):
        parser.error("Use a local time between 00:00 and 23:59")
    if sys.platform != "darwin":
        parser.error("This schedule requires macOS")
    if args.command == "install":
        PLIST.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    if args.command == "status" or not PLIST.parent.exists():
        return inspect()[1]
    lock = os.open(PLIST.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX)
        return manage(args)
    finally:
        os.close(lock)


if __name__ == "__main__":
    try:
        print(json.dumps(main()))
    except (RuntimeError, OSError, subprocess.TimeoutExpired) as exc:
        sys.exit(str(exc))
