"""Offline integration tests. All device and sender data are synthetic."""

import contextlib
import hashlib
import io
import json
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

root = Path(__file__).resolve().parent
sys.path.insert(0, str(root))
import a1
import client
import dispatch
import equipment
import local_status as lan
import orders
import slicing
import status as s

node = b"example123"
report = dict(
    command="push_status",
    gcode_state="RUNNING",
    mc_percent=42,
    mc_remaining_time=33,
    layer_num=25,
    total_layer_num=60,
    nozzle_temper=217.4,
    bed_temper=59.6,
    print_error=0,
    hms=[],
    ams={
        "ams": [
            {
                "id": "0",
                "tray": [
                    {"id": "0", "tray_color": "FFFFFFFF"},
                    {"id": "3", "tray_color": "F72323FF"},
                ],
            }
        ]
    },
    subtask_name="not-public-example",
)


def push(p, unit=node, header=0x30):
    return lan.packet(
        header,
        lan.field(b"device/" + unit + b"/report") + json.dumps({"print": p}).encode(),
    )


ack = b"\x20\x02\0\0\x90\x03\0\1\0"
expected = b"1234-fake"
pin = hashlib.sha256(b"public example").hexdigest()


class Peer:
    def __init__(self, reply=ack + push(report)):
        self.ch = io.BytesIO(reply)
        self.sent = []

    def sendall(self, b):
        self.sent.append(b)

    def getpeercert(self, **kwargs):
        return b"public example"

    def recv(self, n):
        return self.ch.read(min(n, 7))

    def settimeout(self, n):
        assert 0 < n <= 12


class Live(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        for module, key, value in [
            (equipment, "ROOT", self.home),
            (equipment, "CONFIG", self.home / "example.json"),
            (equipment, "IMAGE", self.home / "image"),
            (equipment, "TOOLS", self.home / "tools"),
            (orders, "ROOT", self.home),
            (orders, "FLAG", self.home / "enabled"),
            (client, "PHOTO", self.home / "review.jpg"),
            (client, "REPLY", self.home / "current.json"),
            (lan, "topic_id", lambda peer: node),
        ]:
            p = patch.object(module, key, value)
            p.start()
            self.addCleanup(p.stop)
        self.cfg = dict(
            address="10.0.0.1",
            public_pin=pin,
            unit=node.decode(),
            code=expected.decode(),
        )
        orders.writefile(equipment.CONFIG, json.dumps(self.cfg).encode())

    def test_pin_before_login(self):
        sock = Peer()
        with self.assertRaises(ConnectionError):
            lan.connect(sock, "different")
        equipment.CONFIG.chmod(0o644)
        with self.assertRaises(PermissionError):
            lan.connect(sock, pin)
        equipment.CONFIG.chmod(0o600)
        with (
            patch.object(lan, "topic_id", return_value=b"other123"),
            self.assertRaises(ConnectionError),
        ):
            lan.connect(sock, pin)
        self.assertFalse(sock.sent)
        data = lan.connect(sock, pin)
        self.assertEqual(data["mc_percent"], 42)
        self.assertEqual([b[0] for b in sock.sent], [16, 130, 48])
        self.assertTrue(sock.sent[-1].endswith(lan.REFRESH))
        self.assertTrue(all(expected not in b for b in sock.sent[1:]))

    def test_reject_partial_wrong_or_retained(self):
        for bad in (
            b"",
            ack + push(report, b"other123"),
            ack + push(report, header=0x31),
            ack + push(dict(report, command="unknown")),
            ack + push({"command": "push_status"}),
        ):
            with self.assertRaises((EOFError, ValueError)):
                lan.connect(Peer(bad), pin)

    def test_camera(self):
        frame = b"\xff\xd8\xff" + b"synthetic" * 200 + b"\xff\xd9"
        peer = Peer(struct.pack("<IIII", len(frame), 0, 0, 0) + frame)
        with (
            patch.object(lan.socket, "create_connection"),
            patch.object(lan.ssl, "SSLContext") as ctx,
        ):
            ctx.return_value.wrap_socket.return_value.__enter__.return_value = peer
            with (
                patch.object(peer, "getpeercert", return_value=b"another"),
                self.assertRaises(ConnectionError),
            ):
                lan.photo()
            self.assertFalse(peer.sent)
            self.assertEqual(lan.photo(), frame)

    @unittest.skipUnless(
        s.PANEL.is_file(), "build the Blood panel for integration tests"
    )
    def test_blood(self):
        for state in s.STATES:
            for err in (0, 20):
                for alerts in (0, 1, 2):
                    frame = dict(
                        report, gcode_state=state, print_error=err, hms=[{}] * alerts
                    )
                    nums = lan.numbers(frame, s.STATES, s.CODES, 1000)
                    view, panel = s.project(nums, 1000)
                    self.assertFalse(view["can_start"])
                    self.assertEqual(view["hms_count"], alerts)
                    self.assertNotIn(report["subtask_name"], str(view) + panel)
                    self.assertEqual(
                        view["minutes_left"], 33 if state == "RUNNING" else None
                    )
        self.assertFalse(s.project(nums, 1031)[0]["current"])

    def test_bad_numbers(self):
        for change in (
            dict(hms=""),
            dict(layer_num=-2),
            dict(bed_temper=400),
            dict(nozzle_temper=float("nan")),
            dict(print_error=False),
        ):
            with self.assertRaises(ValueError):
                lan.numbers(dict(report, **change), s.STATES, s.CODES, 1000)

    def test_sender_pins_and_slot(self):
        path = self.home / "bambuprint"
        path.write_text("fake")
        path.chmod(0o700)
        plugin = self.home / "libbambu_networking.so"
        plugin.write_text("fake")
        plugin.chmod(0o600)
        orders.writefile(equipment.IMAGE, ("sha256:" + "a" * 64).encode())
        body = b"non-printable test"
        job = dict(name="example", sha256=hashlib.sha256(body).hexdigest())

        def fake(argv, **kw):
            self.assertEqual(
                argv[1:-1], ["print", "--require-exact-device", "--ams", "1:2"]
            )
            self.assertEqual(kw["env"]["BAMBUPRINT_PRINTER"], node.decode())
            self.assertNotIn("BAMBUPRINT_DEBUG", kw["env"])
            self.assertNotIn(expected.decode(), " ".join(argv))
            self.assertEqual(Path(argv[-1]).read_bytes(), body)
            return SimpleNamespace(returncode=0, stdout=b"Print started on example.\n")

        with (
            patch.object(dispatch, "plugins", return_value=self.home),
            patch.dict(os.environ, {"BAMBUPRINT_DEBUG": "1"}),
            patch.object(dispatch.subprocess, "run", side_effect=fake) as run,
        ):
            orders.writefile(
                equipment.TOOLS, json.dumps(dispatch.manifest(path)).encode()
            )
            self.assertTrue(dispatch.verify())
            self.assertEqual(
                dispatch.send_once(b"changed", "a" * 32, job, [[1, 3]]), "UNCERTAIN"
            )
            self.assertEqual(
                dispatch.send_once(body, "a" * 32, job, [[1, 3]]), "ACCEPTED"
            )
            run.assert_called_once()
            plugin.write_text("changed")
            self.assertFalse(dispatch.verify())

    def test_isolation(self):
        orders.writefile(equipment.IMAGE, ("sha256:" + "a" * 64).encode())
        folder = self.home / "isolated"
        folder.mkdir()
        with (
            patch.object(os, "getuid", return_value=1000),
            patch.object(slicing, "image", return_value="sha256:" + "a" * 64),
            patch.object(
                slicing.subprocess, "run", return_value=SimpleNamespace(returncode=0)
            ) as run,
        ):
            self.assertTrue(slicing.run(folder, "preset", ["part0.stl"]))
            args = run.call_args.args[0]
            for flag in (
                "--network=none",
                "--read-only",
                "--cap-drop=ALL",
                "--pull=never",
                "--rm",
            ):
                self.assertIn(flag, args)
            self.assertEqual(args.count("--mount"), 1)
            self.assertEqual(
                sorted(p.name for p in folder.iterdir()), ["slice.py", "two_colour.py"]
            )

    def test_default_and_revocation(self):
        self.assertFalse(orders.enabled())
        orders.writefile(orders.FLAG, orders.POLICY)
        self.assertTrue(orders.enabled())
        with contextlib.redirect_stdout(io.StringIO()):
            a1.configure(["disable"])
        self.assertFalse(orders.enabled())
