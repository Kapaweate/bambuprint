"""A compact geometry-only handoff. Accept STL triangles, never project macros or G-code."""

import hashlib
import math
import struct

from plate import require

LIMIT = 12 * 1024 * 1024
COLORS = {
    "white": "FFFFFF",
    "red": "F72323",
    "green": "3F8E43",
    "brown": "6F5034",
    "black": "000000",
    "blue": "0000FF",
    "yellow": "FFFF00",
}
TRI = struct.Struct("<12fH")
HEAD = b"A1 geometry".ljust(80, b"\0")


def box(size=16, z=0, h=5):
    vertices = [
        (a * size, b * size, z + c * h) for c in (0, 1) for b in (0, 1) for a in (0, 1)
    ]
    faces = (
        (0, 2, 3, 1),
        (4, 5, 7, 6),
        (0, 1, 5, 4),
        (2, 6, 7, 3),
        (0, 4, 6, 2),
        (1, 3, 7, 5),
    )
    out = bytearray(HEAD + struct.pack("<I", 12))
    for a, b, c, d in faces:
        for ids in ((a, b, c), (a, c, d)):
            out.extend(triangle([v for i in ids for v in vertices[i]]))
    return bytes(out)


def triangle(values):
    require(
        len(values) == 9 and all(math.isfinite(x) and abs(x) <= 10000 for x in values),
        "Invalid STL coordinates.",
    )
    u = [values[i + 3] - values[i] for i in range(3)]
    v = [values[i + 6] - values[i] for i in range(3)]
    cross = [
        u[(i + 1) % 3] * v[(i + 2) % 3] - u[(i + 2) % 3] * v[(i + 1) % 3]
        for i in range(3)
    ]
    length = math.sqrt(sum(n * n for n in cross))
    normal = [n / length for n in cross] if length else [0.0] * 3
    return TRI.pack(*normal, *values, 0)


def normalized(blob):
    require(84 <= len(blob) <= LIMIT, "Use a nonempty STL up to 12 MiB.")
    n = struct.unpack_from("<I", blob, 80)[0]
    output = bytearray(HEAD + b"\0" * 4)
    if len(blob) == 84 + n * 50:
        for row in TRI.iter_unpack(memoryview(blob)[84:]):
            output.extend(triangle(row[3:12]))
    else:
        require(
            blob.lstrip().lower().startswith(b"solid") and blob.isascii(),
            "Expected binary or plain ASCII STL.",
        )
        lines = iter(
            line.strip().lower().split() for line in blob.splitlines() if line.strip()
        )
        for line in lines:
            if line[0] in (b"solid", b"endsolid"):
                continue
            require(
                len(line) == 5
                and line[:2] == [b"facet", b"normal"]
                and next(lines, None) == [b"outer", b"loop"],
                "Invalid STL facet.",
            )
            values = []
            for _ in range(3):
                p = next(lines, [])
                require(len(p) == 4 and p[0] == b"vertex", "Invalid STL vertex.")
                values.extend(float(x) for x in p[1:])
            require(
                next(lines, None) == [b"endloop"]
                and next(lines, None) == [b"endfacet"],
                "Invalid STL facet end.",
            )
            output.extend(triangle(values))
    n = (len(output) - 84) // 50
    require(n >= 4 and len(output) <= LIMIT, "Missing or oversized STL mesh.")
    struct.pack_into("<I", output, 80, n)
    return bytes(output)


def check_parts(parts):
    require(
        1 <= len(parts) <= 4 and sum(len(b) for b in parts) <= LIMIT,
        "Use one to four registered STLs up to 12 MiB combined.",
    )
    lo = [math.inf] * 3
    hi = [-math.inf] * 3
    for p in parts:
        require(normalized(p) == p, "Noncanonical geometry.")
        for row in TRI.iter_unpack(memoryview(p)[84:]):
            for a in range(3):
                coords = row[3 + a : 12 : 3]
                lo[a] = min(lo[a], *coords)
                hi[a] = max(hi[a], *coords)
    dims = [round(b - a, 4) for a, b in zip(lo, hi)]
    require(
        all(0 < d <= 256 for d in dims),
        "Check model dimensions against the A1 build volume.",
    )
    return dims


def digest(data):
    return hashlib.sha256(data).hexdigest()
