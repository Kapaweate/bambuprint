"""Render a reduced LAN report with the Blood panel."""

import datetime
import json
import subprocess
from pathlib import Path

PANEL = Path(__file__).resolve().parents[1] / "panel"
STATES = (
    "UNKNOWN",
    "IDLE",
    "PREPARE",
    "SLICING",
    "RUNNING",
    "PAUSE",
    "FINISH",
    "FAILED",
    "OFFLINE",
)
COLORS = ("Unknown", "White", "Green", "Brown", "Red", "Black", "Blue", "Yellow")
CODES = {
    "FFFFFF": 1,
    "3F8E43": 2,
    "6F5034": 3,
    "F72323": 4,
    "FF0000": 4,
    "000000": 5,
    "0000FF": 6,
    "FFFF00": 7,
}


def project(nums, now):
    if (
        type(nums) is not list
        or len(nums) != 14
        or not all(type(n) is int for n in nums)
    ):
        raise ValueError()
    ts, code, pct, layer, total, left, nozzle, bed, err, *slots = nums[:13]
    hms = nums[13] if len(nums) == 14 else None
    if hms is not None and not (0 <= hms <= 255 and err >= 0):
        raise ValueError()
    age = now - ts
    if not (
        0 <= age <= 45
        and 0 <= code < len(STATES)
        and -1 <= pct <= 100
        and -1 <= layer <= total <= 99999
        and -1 <= left <= 99999
        and 0 <= nozzle <= 500
        and 0 <= bed <= 200
        and -1 <= err <= 4294967295
        and all(0 <= n < len(COLORS) for n in slots)
    ):
        raise ValueError()
    state = STATES[code]
    if state != "RUNNING":
        left = -1
    snapshot = dict(
        state=state,
        job="A1",
        progress=max(pct, 0),
        layer=max(layer, 0),
        layers=max(total, 0),
        minutes_left=max(left, 0),
        nozzle_c=nozzle,
        bed_c=bed,
        fault=max(err, 0),
        age_s=age,
        slots=[COLORS[n] for n in slots],
    )
    r = subprocess.run(
        [str(PANEL), "--json"],
        input=json.dumps(snapshot).encode(),
        capture_output=True,
        check=True,
        timeout=4,
    )
    view = json.loads(r.stdout)
    if view["snapshot"] != snapshot or view["can_start"] is not False:
        raise ValueError()
    if view["state"] == "INVALID":
        raise ValueError()
    dt = datetime.datetime.fromtimestamp(ts, datetime.timezone.utc).isoformat(
        timespec="seconds"
    )

    # Some job fields are optional. Never turn absent data into a reading.
    def opt(n):
        return n if n >= 0 else None

    info = dict(
        observed_at=dt,
        age_s=age,
        state=view["state"],
        reported_state=state,
        current=view["current"],
        can_start=False,
        progress=opt(pct),
        layer=opt(layer),
        layers=opt(total),
        minutes_left=opt(left),
        nozzle_c=nozzle,
        bed_c=bed,
        slots=snapshot["slots"],
        reported_error=opt(err),
        hms_count=hms,
        source="LAN",
    )
    lines = view["display"].splitlines()
    lines[0] = "  BAMBU A1  /  BLOOD               " + dt[11:19] + " UTC"
    for i, line in enumerate(lines):
        if pct < 0 and ("░" in line or "█" in line):
            lines[i] = "  Progress unavailable"
        if line.startswith("  Layer"):
            val = "—" if layer < 0 else str(layer) + " / " + str(total)
            eta = "—" if left < 0 else f"{left // 60}h {left % 60:02d}m"
            lines[i] = f"  Layer   {val:<22}Left    {eta}"
    fault = (
        "Fault unknown"
        if err < 0
        else ("No fault code" if not err else "Fault " + str(err))
    )
    alerts = "HMS unknown" if hms is None else "Alerts " + str(hms)
    lines[-1] = f"  {info['source']}   ·   {age}s ago   ·   {fault}   ·   {alerts}"
    return info, "\n".join(lines)
