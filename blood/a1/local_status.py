"""Pinned A1 status and camera reads. Project the raw status before display."""

import hashlib
import json
import math
import os
import re
import socket
import ssl
import struct
import subprocess
import time

import equipment

REFRESH = b'{"pushing":{"sequence_id":"0","command":"pushall"}}'
BASE_FIELDS = {
    "gcode_state",
    "print_error",
    "nozzle_temper",
    "bed_temper",
    "ams",
    "hms",
}
JOB_FIELDS = {"mc_percent", "mc_remaining_time", "layer_num", "total_layer_num"}


def topic_id(peer):
    subject = subprocess.run(
        [
            "/usr/bin/openssl",
            "x509",
            "-inform",
            "der",
            "-noout",
            "-subject",
            "-nameopt",
            "RFC2253",
        ],
        input=peer,
        capture_output=True,
        check=True,
        timeout=2,
    ).stdout
    matches = re.findall(rb"(?:^|[ ,=])CN=([a-zA-Z0-9]{8,32})(?=,|$)", subject.strip())
    if len(matches) != 1:
        raise ValueError()
    return matches[0]


def field(value):
    return struct.pack("!H", len(value)) + value


def packet(kind, body):
    size = len(body)
    if not 0 < size < 16384:
        raise ValueError()
    return (
        bytes([kind])
        + (bytes([size]) if size < 128 else bytes([(size & 127) | 128, size >> 7]))
        + body
    )


def read(sock, end):
    def exact(n):
        out = bytearray()
        while len(out) < n:
            left = end - time.monotonic()
            if left <= 0:
                raise TimeoutError()
            sock.settimeout(left)
            block = sock.recv(min(65536, n - len(out)))
            if not block:
                raise EOFError()
            out += block
        return bytes(out)

    h = exact(1)[0]
    size = 0
    for i in range(3):
        byte = exact(1)[0]
        size |= (byte & 127) << (7 * i)
        if not byte & 128:
            if size > 262144:
                raise ValueError()
            return h, exact(size)
    raise ValueError()


def subscribe(sock, unit, end):
    if not re.fullmatch(rb"[A-Za-z0-9]{8,32}", unit):
        raise ValueError()
    report = field(b"device/" + unit + b"/report")
    sock.sendall(packet(0x82, b"\0\1" + report + b"\0"))
    return refresh(sock, unit, end)


def refresh(sock, unit, end):
    if not re.fullmatch(rb"[A-Za-z0-9]{8,32}", unit):
        raise ValueError()
    report = field(b"device/" + unit + b"/report")
    sock.sendall(packet(0x30, field(b"device/" + unit + b"/request") + REFRESH))
    for _ in range(30):
        h, body = read(sock, end)
        if h == 0x90:
            if body != b"\0\1\0":
                raise ConnectionError()
            continue
        # Only a live, non-retained response for this printer, never a mix of separate partial updates.
        if h != 0x30 or not body.startswith(report):
            continue
        obj = json.loads(body[len(report) :])
        p = obj.get("print") if type(obj) is dict else None
        if type(p) is not dict or p.get("command") != "push_status":
            continue
        if not BASE_FIELDS.issubset(p):
            continue
        if p["gcode_state"] in ("RUNNING", "PAUSE") and not JOB_FIELDS.issubset(p):
            continue
        return p
    raise ValueError()


def connect(sock, expected):
    peer = sock.getpeercert(binary_form=True)
    if not peer or hashlib.sha256(peer).hexdigest() != expected:
        raise ConnectionError()
    unit = topic_id(peer)
    cfg = equipment.config()
    if expected != cfg["public_pin"] or unit.decode("ascii") != cfg["unit"]:
        raise ConnectionError()
    value = cfg["code"].encode("ascii")
    client = b"a1-view-" + str(os.getpid()).encode("ascii")
    sock.sendall(
        packet(
            0x10,
            field(b"MQTT")
            + b"\x04\xc2\x00\x1e"
            + field(client)
            + field(b"bblp")
            + field(value),
        )
    )
    del value
    end = time.monotonic() + 8
    if read(sock, end) != (0x20, b"\0\0"):
        raise ConnectionError()
    return subscribe(sock, unit, end)


def get():
    cfg = equipment.config()
    ip = cfg["address"]
    pin = cfg["public_pin"]
    # The private printer's exact certificate is the trust anchor for both camera and status.
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE
    with socket.create_connection((str(ip), 8883), timeout=5) as tcp:
        with ctx.wrap_socket(tcp) as sock:
            return connect(sock, pin)


def numbers(p, states, colors, observed):
    def numeric(k, limit, optional=False, decimal=False):
        v = p.get(k)
        if optional and v is None:
            return -1
        if isinstance(v, str) and re.fullmatch("[0-9]{1,10}", v):
            v = int(v)
        if type(v) not in (int, float) or not math.isfinite(v) or not 0 <= v <= limit:
            raise ValueError()
        if not decimal and int(v) != v:
            raise ValueError()
        return int(v + 0.5)

    state = p["gcode_state"]
    if state not in states or not isinstance(p["hms"], list) or len(p["hms"]) > 255:
        raise ValueError()
    slots = [0, 0, 0, 0]
    units = p["ams"]["ams"]
    if not isinstance(units, list):
        raise ValueError()
    for unit in units[:1]:
        if str(unit.get("id", "0")) != "0":
            continue
        for tray in unit.get("tray", []):
            pos = str(tray.get("id", ""))
            color = str(tray.get("tray_color", "")).upper()
            if re.fullmatch("[0-3]", pos) and re.fullmatch(
                "[0-9A-F]{6}(?:[0-9A-F]{2})?", color
            ):
                slots[int(pos)] = colors.get(color[:6], 0)
    optional = state not in ("RUNNING", "PAUSE")
    layer = numeric("layer_num", 99999, optional)
    total = numeric("total_layer_num", 99999, optional)
    if total < 0:
        layer = -1
    return [
        int(observed),
        states.index(state),
        numeric("mc_percent", 100, optional),
        layer,
        total,
        numeric("mc_remaining_time", 99999, optional) if state == "RUNNING" else -1,
        numeric("nozzle_temper", 500, decimal=True),
        numeric("bed_temper", 200, decimal=True),
        numeric("print_error", 4294967295),
        *slots,
        len(p["hms"]),
    ]


def photo():
    config = equipment.config()
    ip = config["address"]
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE
    with socket.create_connection((str(ip), 6000), timeout=7) as tcp:
        with ctx.wrap_socket(tcp) as sock:
            if (
                hashlib.sha256(sock.getpeercert(binary_form=True)).hexdigest()
                != config["public_pin"]
            ):
                raise ConnectionError()
            code = config["code"].encode("ascii")
            auth = (
                struct.pack("<IIII", 0x40, 0x3000, 0, 0)
                + b"bblp".ljust(32, b"\0")
                + code.ljust(32, b"\0")
            )
            sock.sendall(auth)
            stop = time.monotonic() + 12

            def exact(n):
                data = bytearray()
                while len(data) < n:
                    sock.settimeout(max(0.01, stop - time.monotonic()))
                    part = sock.recv(min(n - len(data), 65536))
                    if time.monotonic() > stop or not part:
                        raise TimeoutError()
                    data.extend(part)
                return bytes(data)

            size = struct.unpack("<I", exact(16)[:4])[0]
            if not 1024 <= size <= 393216:
                raise ValueError()
            jpeg = exact(size)
            if not (jpeg.startswith(b"\xff\xd8\xff") and jpeg.endswith(b"\xff\xd9")):
                raise ValueError()
            return jpeg
