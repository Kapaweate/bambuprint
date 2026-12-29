"""Conservative first-layer bounds, including single-axis and curved extrusion moves."""

import math
import re

from plate import require


def verify(g, multi):
    try:
        layer = (
            g.split(b"; CHANGE_LAYER", 2)[1]
            .split(b"; MACHINE_END_GCODE_START")[0]
            .decode("utf8")
        )
    except Exception:
        raise ValueError()
    points = {"part": [], "tower": []}
    x = y = feat = None
    for line in layer.splitlines():
        if line.startswith("; FEATURE:"):
            feat = line[10:].strip()
        if not line.startswith(("G0 ", "G1 ", "G2 ", "G3 ")):
            continue
        vals = {
            a: float(b)
            for a, b in re.findall(r"([XYEIJ])(-?[0-9.]+)", line.split(";")[0])
        }
        nx, ny = vals.get("X", x), vals.get("Y", y)
        if feat and feat != "Custom" and vals.get("E", 0) > 0 and (x, y) != (nx, ny):
            require(None not in (x, y, nx, ny), "Incomplete extrusion coordinates.")
            ps = points["tower" if feat == "Prime tower" else "part"]
            ps.extend([(x, y), (nx, ny)])
            if line.startswith(("G2 ", "G3 ")):
                require("I" in vals or "J" in vals, "Unsupported arc.")
                cx = x + vals.get("I", 0)
                cy = y + vals.get("J", 0)
                a, b = math.atan2(y - cy, x - cx), math.atan2(ny - cy, nx - cx)
                radius = max(math.hypot(x - cx, y - cy), math.hypot(nx - cx, ny - cy))
                sign = 1 if line.startswith("G3 ") else -1
                for i in range(4):
                    theta = i * math.pi / 2
                    if (sign * (theta - a)) % math.tau <= (
                        sign * (b - a)
                    ) % math.tau + 1e-8:
                        ps.append(
                            (
                                cx + radius * math.cos(theta),
                                cy + radius * math.sin(theta),
                            )
                        )
        x, y = nx, ny
    width = max(
        [1.0] + [float(w) for w in re.findall(r"^; LINE_WIDTH: ([0-9.]+)", layer, re.M)]
    )
    require(
        points["part"] and (points["tower"] or not multi),
        "Missing part or prime tower.",
    )
    require(
        all(
            width / 2 <= c <= 256 - width / 2
            for group in points.values()
            for pair in group
            for c in pair
        ),
        "Check toolpath at bed edge.",
    )
    if points["tower"]:
        gap = (
            math.hypot(
                *(
                    max(0, min(a) - max(b), min(b) - max(a))
                    for a, b in zip(zip(*points["tower"]), zip(*points["part"]))
                )
            )
            - width
        )
        require(gap > 0, "Check prime tower separation.")
