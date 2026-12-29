# Printer Panel

**Have an A1?** [Connect your printer and prepare a plate](a1/README.md) with the optional local companion. It feeds live readings into the same Blood renderer. Camera, planning, approval and cloud submission run separately. No device is needed for the examples below.

## Offline viewer

A read-only Blood viewer for 3D printer snapshots. People get a terminal dashboard. Agents get one JSON object per input line, including the same display text. Both views come from the same Blood function.

The viewer reads standard input and exits. It has no printer commands, background process, account access or network client. It does not invoke any other tool in this repository.

```text
  PRINTER                                      SNAPSHOT
  ─────────────────────────────────────────────────────
  Demo cube                       ● RUNNING
  ████████████░░░░░░░░░░░░░░░░░░░░░░░░   36%

  Layer   36 / 100              Left    0h 49m
  Nozzle  208°C                 Bed     58°C
  Slots   Cyan  ·  Orange  ·  Black  ·  Gray
  ─────────────────────────────────────────────────────
  Printing   /   Monitor only
  Report age  1s    Fault code  0    View only
```

## Run

Use [Blood 0.0.26](https://github.com/anomalyco/blood/tree/v0.0.26) with its native compiler prerequisites. Run the following from this directory.

```sh
blood check --offline
blood test --offline --engine vm
blood build --offline --release -o panel
./panel < examples/snapshots.jsonl
./panel --json < examples/snapshots.jsonl
```

For an interactive tour of the seven synthetic cases, run `./Panel.command` in a UTF-8 terminal with zsh. Use the arrow keys or digits to change cases, **j** for JSON and **q** to exit. Set `NO_COLOR=1` for plain text. The browser reads only the bundled examples. The compiled viewer also accepts `--color` when used directly.

## Input

Provide normalized UTF-8 JSON Lines on standard input and close the stream. The viewer processes a finite batch up to 1 MiB. Keep each record at or below 1,024 bytes. A record must supply every field below. All examples are fictional.

```json
{"state":"RUNNING","job":"Demo cube","progress":36,"layer":36,"layers":100,"minutes_left":49,"nozzle_c":208,"bed_c":58,"fault":0,"age_s":1,"slots":["Cyan","Orange","Black","Gray"]}
```

- `state` accepts up to 16 characters. Recognized values are RUNNING, PREPARE, SLICING, PAUSE, FAILED, FINISH, IDLE and OFFLINE.
- `job` is a display label up to 28 characters. `slots` contains zero to four labels of up to nine characters each.
- Labels must be nonempty and contain only ASCII letters, numbers, periods, underscores, hyphens and interior spaces. Use neutral labels for shared output.
- Numeric fields are unsigned integers. `progress` is a percentage up to 100. `layer` cannot exceed `layers`. The layer count and remaining minutes are capped at 99,999. Nozzle and bed temperatures are in whole degrees Celsius, capped at 500 and 200 respectively. `fault` and `age_s` must fit in 32 bits. These are parsing bounds, not operating guidance.

This format is specific to the viewer. A caller must normalize telemetry before use and supply its actual age at capture. Keep raw device reports, identifiers, logs and credentials out of the input. Output includes the supplied labels. Never commit real snapshots.

## Agent contract

- `source` is always `snapshot`. `can_start` is always false. The viewer cannot authorize a print.
- `current` means the supplied state is recognized and online and the reported age is at most 30 seconds. The program cannot independently verify age or identify a replay. A fault can be current.
- `state` is the display classification. STALE takes precedence, followed by OFFLINE, UNKNOWN, FAULT and the recognized state. FAILED or a nonzero fault code triggers FAULT for recognized online states. Inspect the original fault field even for stale or offline samples.
- `snapshot` retains the normalized fields for valid rows. When `current` is false, treat all readings as historical. The terminal hides the progress and temperature readings in that case.
- `display` contains the plain terminal text. JSON output contains no terminal formatting.
- Invalid records yield INVALID, `current=false` and a null snapshot. Empty input yields one invalid record. Per-record errors do not abort a batch. Check each state as well as the process exit status. Invalid UTF-8, oversized batches and unsupported options fail the entire command.

## Verify

The [native test suite](a1/README.md#try-the-panel) builds a temporary viewer and tests the executable. Run it from this directory.

```sh
cargo test --locked --release --manifest-path a1/Cargo.toml --test panel
```

The suite checks the three output modes, reported age boundaries, faults, unsupported states, malformed data, record limits, invalid flags and terminal control characters. It uses deterministic synthetic fixtures and needs no device.
