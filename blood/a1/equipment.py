"""Local configuration. Nothing is read from the current project or from chat."""

import ipaddress
import json
import os
import re
import stat
from pathlib import Path

ROOT = Path.home() / ".local/share/bambuprint-panel"
CONFIG = ROOT / "device.json"
IMAGE = ROOT / "studio-image"
TOOLS = ROOT / "tools.json"


def protect():
    ROOT.mkdir(parents=True, mode=0o700, exist_ok=True)
    info = ROOT.lstat()
    if (
        not stat.S_ISDIR(info.st_mode)
        or info.st_uid != os.getuid()
        or info.st_mode & 0o077
    ):
        raise PermissionError()


def private(path):
    with os.fdopen(
        os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb"
    ) as f:
        s = os.fstat(f.fileno())
        if (
            not stat.S_ISREG(s.st_mode)
            or s.st_uid != os.getuid()
            or s.st_mode & 0o077
            or s.st_size > 16384
        ):
            raise PermissionError()
        return f.read()


def validate(cfg):
    ip = ipaddress.IPv4Address(cfg["address"])
    if not any(
        ip in ipaddress.ip_network(r)
        for r in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")
    ):
        raise ValueError()
    if not re.fullmatch("[0-9a-f]{64}", cfg["public_pin"]) or not re.fullmatch(
        "[A-Za-z0-9]{8,32}", cfg["unit"]
    ):
        raise ValueError()
    if not re.fullmatch("[!-~]{4,32}", cfg["code"]):
        raise ValueError()
    return cfg


def config():
    return validate(json.loads(private(CONFIG)))
