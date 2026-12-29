"""One local handoff to the explicitly enabled bambuprint binary."""

import json
import os
import stat
import subprocess
import tempfile
from pathlib import Path

import equipment
import geometry
import protocol
import safety
import slicing


def plugins():
    return (
        Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local/share"))
        / "bambuprint/plugins"
    )


def manifest(sender):
    programs = [sender, *sorted(plugins().glob("*.so*"))]
    if plugins() / "libbambu_networking.so" not in programs or not os.access(
        sender, os.X_OK
    ):
        raise PermissionError()
    hashes = {}
    for path in programs:
        info = path.stat()
        if (
            not path.is_absolute()
            or not stat.S_ISREG(info.st_mode)
            or info.st_uid not in (0, os.getuid())
            or info.st_mode & 0o022
        ):
            raise PermissionError()
        hashes[str(path)] = safety.digest(path)
    return dict(
        sender=str(sender),
        hashes=hashes,
        image=slicing.image(),
        pin=equipment.config()["public_pin"],
    )


def sender_path():
    saved = json.loads(equipment.private(equipment.TOOLS))
    sender = Path(saved["sender"])
    if manifest(sender) != saved:
        raise PermissionError()
    return sender


def verify():
    try:
        return bool(sender_path())
    except Exception:
        return False


def send_once(body, ref, job, mapping):
    if not (
        protocol.short(ref)
        and protocol.label(job["name"])
        and geometry.digest(body) == job["sha256"]
    ):
        return "UNCERTAIN"
    spec = ",".join(f"{index}:{slot - 1}" for index, slot in mapping)
    env = {k: v for k, v in os.environ.items() if not k.startswith("BAMBUPRINT_")}
    env["BAMBUPRINT_PRINTER"] = equipment.config()["unit"]
    with tempfile.TemporaryDirectory(prefix="send-", dir=equipment.ROOT) as d:
        path = Path(d) / ("plate_" + ref[:10] + ".gcode.3mf")
        with path.open("xb") as f:
            f.write(body)
            f.flush()
            os.fsync(f.fileno())
        path.chmod(0o400)
        if safety.digest(path) != job["sha256"]:
            return "UNCERTAIN"
        r = subprocess.run(
            [
                str(sender_path()),
                "print",
                "--require-exact-device",
                "--ams",
                spec,
                str(path),
            ],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            timeout=180,
        )
        if r.returncode == 0 and any(
            x.strip().startswith(b"Print started on ") for x in r.stdout.splitlines()
        ):
            return "ACCEPTED"
        return "UNCERTAIN"
