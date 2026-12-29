"""Local command line for the Blood A1 panel and reviewed print workflow."""

import fcntl
import getpass
import json
import os
import resource
import sys
import time
import warnings
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import client
import dispatch
import equipment
import local_status
import orders
import status

HELP = (
    """python3 -IB a1.py COMMAND

setup                     Enter local device details at a private terminal
status [--json]           Read live LAN status through the Blood panel
camera [--json]           Save one private still
check [--json]            Request both observations
slicer IMAGE_ID           Pin a trusted local Studio worker by image ID
enable /path/to/bambuprint    Pin and enable the sender at a local terminal
disable                   Revoke future submissions

"""
    + client.HELP
)


def revoke():
    orders.FLAG.unlink(missing_ok=True)
    orders.expire_photos()
    client.PHOTO.unlink(missing_ok=True)
    client.REPLY.unlink(missing_ok=True)
    (equipment.ROOT / "frame.jpg").unlink(missing_ok=True)


def configure(args):
    if args == ["disable"]:
        revoke()
        print("Future starts disabled. Check any previous submission on the printer.")
        return
    if not sys.stdin.isatty() or not sys.stdout.isatty():
        raise PermissionError()
    if args == ["setup"]:
        warnings.simplefilter("error", getpass.GetPassWarning)
        cfg = equipment.validate(
            dict(
                address=getpass.getpass("Printer LAN IPv4 address: "),
                unit=getpass.getpass("Exact printer serial: "),
                public_pin=getpass.getpass("Verified SHA-256 certificate fingerprint: ")
                .replace(":", "")
                .lower(),
                code=getpass.getpass("Printer LAN access code: "),
            )
        )
        revoke()
        orders.writefile(equipment.CONFIG, json.dumps(cfg).encode())
        print("Saved locally. Run check to verify the device. Starts disabled.")
    elif len(args) == 2 and args[0] == "slicer":
        import re

        if not re.fullmatch("sha256:[0-9a-f]{64}", args[1]):
            raise ValueError()
        revoke()
        orders.writefile(equipment.IMAGE, args[1].encode())
        print("Local image selected. Run demo to test slicing. Starts disabled.")
    elif len(args) == 2 and args[0] == "enable" and Path(args[1]).is_absolute():
        tools = dispatch.manifest(Path(args[1]).resolve(strict=True))
        if (equipment.ROOT / "unresolved.json").exists():
            raise PermissionError()
        print(
            "This account will be able to submit reviewed plates through Bambu Cloud."
        )
        if input("Type ENABLE to allow future submissions: ") != "ENABLE":
            raise PermissionError()
        revoke()
        orders.writefile(equipment.TOOLS, json.dumps(tools).encode())
        orders.writefile(orders.FLAG, orders.POLICY)
        print("Enabled. Prepare a new plan before review.")
    else:
        raise ValueError()


def observe(op, js):
    result = dict(can_start=False, plate_clear=None)
    success = True
    if op != "camera":
        try:
            started = int(time.time())
            nums = local_status.numbers(
                local_status.get(), status.STATES, status.CODES, started
            )
            report, display = status.project(nums, int(time.time()))
            result["status"] = report
            success = report["current"]
            if not js:
                print(display)
        except Exception:
            success = False
            result["status"] = {"current": False, "state": "UNAVAILABLE"}
            if not js:
                print("Status unavailable. Check setup and the compiled Blood panel.")
    if op != "status":
        path = equipment.ROOT / "frame.jpg"
        path.unlink(missing_ok=True)
        try:
            when = int(time.time())
            photo = local_status.photo()
            if not 0 <= time.time() - when <= 15:
                raise TimeoutError()
            orders.writefile(path, photo)
            result["camera"] = dict(captured=when, current=True, path=str(path))
            if not js:
                print("Current image:", path)
        except Exception:
            success = False
            result["camera"] = {"current": False, "state": "UNAVAILABLE"}
            if not js:
                print("Camera unavailable.")
    if js:
        print(json.dumps(result))
    return 0 if success else 1


def main(args):
    if not args or args in (["-h"], ["--help"]):
        print(HELP)
        return 0
    equipment.protect()
    with (equipment.ROOT / "lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args[0] in ("setup", "enable", "disable", "slicer"):
            configure(args)
            return 0
        if args[0] in ("check", "camera", "status") and args[1:] in ([], ["--json"]):
            return observe(args[0], len(args) == 2)
        return client.main(args)


if __name__ == "__main__":
    os.umask(0o077)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    try:
        sys.exit(main(sys.argv[1:]))
    except (Exception, KeyboardInterrupt):
        if sys.argv[-1:] == ["--json"]:
            print(
                json.dumps(dict(state="UNAVAILABLE", can_start=False, plate_clear=None))
            )
        print(
            "Could not complete request. Check setup, permissions and active requests. Verify any submission before proceeding.",
            file=sys.stderr,
        )
        sys.exit(1)
