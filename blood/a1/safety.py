"""Check the isolated A1 slicer and its PLA output independently of the agent."""

import hashlib
import io
import json
import math
import re
import zipfile

import plate

LIMIT_MINUTES = 8 * 60
LIMIT_GRAMS = 250
MAX_DAILY = 4
MIN_INTERVAL = 180
# Only hashes of standard Studio G-code templates. No printer data.
TEMPLATES = {
    "machine_start_gcode": "bd4564f6473fd7cc01a5d98a312d5eab6c46db9892027baac092dbb092521936",
    "machine_end_gcode": "b640d827a970f90d41aed910dfd7899b5d7cef0c71cd93ca18efb48a9397b4bd",
    "change_filament_gcode": "374cea912607c5e882a12fb6d6826b3c595e8628631eaadb5fedae452d082cd8",
    "filament_start_gcode": "6832b70c9bd4d053ab3bed1ccdca59fa988f855f4eb88ec0a5f657b5e054100b",
    "filament_end_gcode": "30e2dc4a56fdb77afb3987b02901f8b836c5ae2ae52e285c0dc5f371b750e03c",
    "layer_change_gcode": "137df44edc98f7192367ef747fa45b94e38f29286791277b8eccf64dc5af227e",
    "before_layer_change_gcode": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    "time_lapse_gcode": "d0bd945aa92d9b29d60e9549a1482fdc9fb430479e508092d813c836fe344ba6",
    "machine_pause_gcode": "3ba8fe3c593046dd6662a6befdebff2f4695dfa447462bc1e0414fadc3c5637c",
}
PROFILE = {
    "nozzle_temperature": "220",
    "nozzle_temperature_initial_layer": "220",
    "textured_plate_temp": "65",
    "textured_plate_temp_initial_layer": "65",
    "filament_type": "PLA",
    "filament_settings_id": "Bambu PLA Basic @BBL A1",
    "filament_max_volumetric_speed": "21",
    "nozzle_temperature_range_high": "240",
    "nozzle_temperature_range_low": "190",
}
COMMANDS = frozenset(
    b"""
G0 G1 G17 G2 G21 G28 G2814 G29 G29.1 G29.2 G29.4 G3 G380 G39 G39.3 G39.4 G392 G4 G90 G91 G92
M1002 M1003 M1004 M1006 M1007 M104 M106 M109 M140 M17 M18 M190 M201 M201.2 M203 M204 M205
M211 M220 M221 M400 M412 M500 M620 M620.1 M620.10 M620.11 M620.3 M621 M622 M622.1 M623
M628 M629 M630 M73 M73.2 M83 M900 M960 M970.2 M970.3 M971 M974 M975 M981 M982.2 M983
M9833 M9833.2 M984 M991 T0 T1 T1000 T2 T255 T3
""".split()
)
EXACT = {
    b"M104": {b"S0", b"S140", b"S170", b"S220"},
    b"M109": {b"S140", b"S170", b"S220", b"S220 H300", b"S240", b"S25 H140"},
    b"M140": {b"S0", b"S65"},
    b"M190": {b"S65"},
    b"M620.1": {b"E F523.843 T220", b"E F523.843 T240"},
    b"M620": {b"M", b"S0A", b"S1A", b"S2A", b"S3A", b"S255"},
    b"M621": {b"S0A", b"S1A", b"S2A", b"S3A", b"S255"},
    b"M220": {b"B", b"R", b"S100"},
    b"M221": {b"S100"},
    b"M211": {b"R", b"S", b"X0 Y0 Z0"},
    b"M412": {b"S1"},
    b"M17": {b"", b"D", b"E0.3", b"R", b"S", b"X0.65 Y1.2 Z0.6", b"Z0.3", b"Z0.4"},
    b"G28": {b"", b"X", b"Z P0 T140", b"Z P0 T300"},
    b"G4": {b"S0"},
    b"M500": {b""},
    b"M203": {b"X500 Y500 Z30 E30"},
    b"M201": {b"X6000 Y6000 Z1500 E5000"},
    b"G29.1": {b"Z-0.02"},
    b"G92": {b"E0"},
}
PARAMS = re.compile(
    rb"(?:[A-FHIJKLOPQRSTUVWXYZ](?:-?[0-9]{1,7}(?:\.[0-9]{1,10})?A?)?(?: |$))*"
)
ACTION = re.compile(
    rb"(?:gcode_claim_action : [0-9]{1,2}|judge_flag [a-z0-9_]{1,50}|judge_last_extrude_cali_success|set_filament_type:(?:PLA|UNKNOWN)|set_gcode_claim_speed_level : 0)"
)
AMS_HEAT = re.compile(
    rb"A0 F523\.843|A1 F523\.843 L[0-9]{1,3}(?:\.[0-9]{1,8})? H0\.6 T240"
)
MOTION = re.compile(rb"[XYZEFIJPR]-?(?:[0-9]{1,6}(?:\.[0-9]{1,10})?|\.[0-9]{1,10})")
BOUNDS = {
    b"X": (-49, 268),
    b"Y": (-1, 265),
    b"Z": (-6, 260),
    b"E": (-20, 120),
    b"F": (0, 42000),
    b"P": (0, 50),
}


class Rejected(Exception):
    pass


def check(condition, reason):
    if not condition:
        raise Rejected(reason)


def digest(p):
    with p.open("rb") as f:
        h = hashlib.sha256()
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def budget(job):
    check(
        0 < job["minutes"] <= LIMIT_MINUTES and 0 < job["grams"] <= LIMIT_GRAMS,
        "BUDGET",
    )


def profile(config, n):
    check(config["layer_height"] == "0.24" and 1 <= n <= 4, "PROFILE")
    for key, value in PROFILE.items():
        check(config[key] == [value] * n, "PROFILE")
    for key, value in TEMPLATES.items():
        items = config[key] if isinstance(config[key], list) else [config[key]]
        check(
            0 < len(items) <= 4
            and all(hashlib.sha256(s.encode()).hexdigest() == value for s in items),
            "TEMPLATE",
        )


def commands(g):
    # All bytes originate from the pinned local slicer. The second pass is a veto,
    # never a way to certify arbitrary G-code supplied by a caller.
    bed = nozzle = None
    saw_pla = saw_bed = False
    for raw in io.BytesIO(g):
        check(b"\r" not in raw.rstrip(b"\r\n") and b"\x00" not in raw, "CONTROL")
        raw = raw.partition(b";")[0].strip(b" \t\r\n")
        if not raw:
            continue
        check(len(raw) <= 192 and raw.isascii(), "LINE")
        fields = raw.split()
        op = fields[0]
        params = b" ".join(fields[1:])
        check(op in COMMANDS, "COMMAND")
        if op in EXACT:
            check(params in EXACT[op], "HEAT_OR_CONTROL")
        elif op == b"M1002":
            check(ACTION.fullmatch(params), "ACTION")
        elif op == b"M1006":
            check(
                re.fullmatch(
                    rb"(?:[A-FLMNSWP][0-9]{0,2}(?: |$)|[BLMN]100(?: |$))+", params
                ),
                "SIGNAL",
            )
        elif op == b"M620.10":
            check(AMS_HEAT.fullmatch(params), "HEAT_OR_CONTROL")
        elif op in (b"G0", b"G1", b"G2", b"G3"):
            seen = set()
            for val in fields[1:]:
                c = val[:1]
                check(MOTION.fullmatch(val) and c not in seen, "MOTION")
                seen.add(c)
                if c in BOUNDS:
                    lo, hi = BOUNDS[c]
                    check(lo <= float(val[1:]) <= hi, "TRAVEL")
        else:
            check(PARAMS.fullmatch(params), "PARAMS")
        if op in (b"M104", b"M109"):
            nozzle = fields[1]
            saw_pla |= nozzle == b"S220"
        if op in (b"M140", b"M190"):
            bed = fields[1]
            saw_bed |= bed == b"S65"
    check(bed == nozzle == b"S0" and saw_bed and saw_pla, "SHUTDOWN")


def verify_output(job, data):
    budget(job)
    check(hashlib.sha256(data).hexdigest() == job["sha256"], "PLATE")
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        config = json.loads(z.read(plate.PROFILE), object_pairs_hook=plate.unique)
        profile(config, len(job["filaments"]))
        commands(z.read(plate.GCODE))


def cool(p):
    for k, high in (("nozzle_temper", 60), ("bed_temper", 45)):
        v = p.get(k)
        check(type(v) in (int, float) and math.isfinite(v) and 0 < v <= high, "COOLING")


def camera_frame(blob):
    # Structural checks only. A person or the agent must inspect the actual picture.
    check(
        32768 <= len(blob) <= 393216
        and blob.startswith(b"\xff\xd8\xff")
        and blob.endswith(b"\xff\xd9"),
        "CAMERA",
    )
    check(
        blob.count(b"\xff\xd8")
        == blob.count(b"\xff\xd9")
        == blob.count(b"\xff\xda")
        == 1,
        "CAMERA",
    )
    index = 2
    found = False
    while index < len(blob) - 4:
        check(blob[index] == 255, "CAMERA")
        marker = blob[index + 1]
        size = int.from_bytes(blob[index + 2 : index + 4], "big")
        check(2 <= size <= len(blob) - index - 2, "CAMERA")
        if marker == 0xC0:
            check(
                not found
                and size == 17
                and blob[index + 4 : index + 10] == b"\x08\x04\x38\x06\x00\x03",
                "CAMERA",
            )
            found = True
        if marker == 0xDA:
            check(found and len(blob) - (index + 2 + size) >= 30000, "CAMERA")
            return
        index += size + 2
    raise Rejected("CAMERA")
