"""Run the Studio CLI inside a local, digest-pinned, networkless worker."""

import os
import re
import shutil
import subprocess
from pathlib import Path

import equipment


def image():
    value = equipment.private(equipment.IMAGE).decode("ascii")
    if not re.fullmatch("sha256:[0-9a-f]{64}", value):
        raise ValueError()
    return value


def configured():
    try:
        return bool(image())
    except Exception:
        return False


def run(root, fil, files):
    # Only normalized meshes and these two helper scripts enter the container.
    for script in ("slice.py", "two_colour.py"):
        shutil.copyfile(Path(__file__).parent / "worker" / script, root / script)
    args = (
        ["slice.py", fil, "job.3mf", files[0]]
        if len(files) == 1
        else ["two_colour.py", "job.3mf", fil, *files]
    )
    if os.getuid() == 0 or "," in str(root):
        return False
    cmd = [
        "docker",
        "--context",
        "default",
        "run",
        "--pull=never",
        "--rm",
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--user",
        f"{os.getuid()}:{os.getgid()}",
        "--pids-limit=256",
        "--cpus=1.5",
        "--memory=1536m",
        "--tmpfs",
        "/tmp:rw,nosuid,nodev,size=512m,mode=1777",
        "--env",
        "HOME=/tmp",
        "--mount",
        f"type=bind,source={root},target=/job",
        "--workdir",
        "/job",
        "--entrypoint",
        "/usr/bin/timeout",
        image(),
        "-k",
        "10s",
        "600s",
        "xvfb-run",
        "-a",
        "python3",
        "-B",
        *args,
    ]
    try:
        return (
            subprocess.run(
                cmd,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=650,
            ).returncode
            == 0
        )
    except (OSError, subprocess.TimeoutExpired):
        return False
