# Filament mapping and small-plate preparation

See the [follow-up XML benchmark and mapper trace](XML.md) for the next release.

The optimized Blood mapper took **38.8% less time** than the initial Blood port on this fixture. It won all 12 blocks against that version. The original Rust mapper was still quicker by about 4 µs per operation.

| Median time per operation | Earlier native release | Initial Blood port | Optimized Blood |
| --- | ---: | ---: | ---: |
| Select trays and encode mapping | 2.240 µs | 10.188 µs | 6.235 µs |
| Prepare and inspect a 100-move plate | 633.13 µs | 562.71 µs | 559.46 µs |
| Inspect the plate alone | 223.60 µs | 196.06 µs | 197.29 µs |

The small-plate slowdown in the original 30-sample run did not recur. Preparation took 11.6% less time than the earlier native release and was quicker in all 12 blocks. The two Blood versions share the same plate code. Preparation differed by just 0.6% between them, with the optimized build quicker in 8 of 12 blocks. The middle half of samples spanned 534–625 µs and 543–633 µs respectively. There is no clear plate speedup attributable to the new interface.

## Allocation profile

Median requests and bytes per operation after warmup. Rust and Blood use separate counters.

| Operation and build | Rust requests | Rust bytes | Blood allocations | Blood bytes | Blood buffer copies |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mapping, earlier native | 79 | 7,578 | 0 | 0 | 0 |
| Mapping, initial Blood | 30 | 1,052,008 | 27 | 3,985 | 3 |
| Mapping, optimized Blood | 5 | 714 | 13 | 1,624 | 0 |
| Prepare and inspect, earlier native | 5,438 | 3,445,457 | 341 | 43,448 | 0 |
| Prepare and inspect, initial Blood | 4,769 | 2,979,139 | 352 | 44,584 | 4 |
| Prepare and inspect, optimized Blood | 4,769 | 2,979,145 | 352 | 44,584 | 4 |
| Inspect, earlier native | 1,571 | 680,810 | 341 | 43,448 | 0 |
| Inspect, either Blood port | 958 | 581,797 | 352 | 44,584 | 4 |

The first optimized mapping used seven Rust requests totaling 3,018 bytes, including the two reusable buffers. Subsequent calls requested 714 bytes on the Rust side. Blood heap bytes dropped 59% and its buffer-copy counter fell from three to zero. The interface still copies fields into and out of the buffers.

During small-plate preparation, the XML and model rewrite accounted for 3,659 of 4,769 Rust requests (77%) and 1,594,887 bytes (54%). This identifies where allocations occur. These counters do not measure time spent in each stage.

## What changed

Blood still chooses the trays and produces all three JSON arrays for the plugin. The new in-process interface passes length-prefixed fields and reuses thread-local request and response buffers. This removes the outer JSON conversion and a fresh 1 MiB response allocation per call. The host borrows tray strings. Blood compares material types without allocating lowercase copies, preallocates the arrays and JSON-escapes variable text. The old JSON operations remain available.

The response starts with a 2 KiB buffer. A larger result requires an explicit size, a 1 MiB limit and an identical length on the second call. Errors and runtime traps stop the call. Manual selections must round-trip unchanged. Automatic mapping still requires a complete match. The A1 approval workflow is separate and still requires a unique exact match.

## How to read the measurements

- The first build is the native release at `93a825d` with Rust cloud mapping. Its plate workflow already used Blood. The second is the initial Blood port at `6f0ed85`. The third uses the optimized interface. All three ran offline on the same Apple Silicon Mac in release mode.
- Each workload has 180 samples per build, six times the [original comparison](NATIVE.md). Twelve blocks use all six build orders twice. Each block discards one warmup per workload per build and keeps 15 samples. The table reports medians. Block wins compare medians within the same block.
- Each [mapping](../src/print.rs) sample averages 1,000 selections and encodings for two filaments, four trays and four project positions. Each [plate](a1/src/bench.rs) sample times one operation on a synthetic single-color, single-layer 3MF with 100 moves. Preparation includes inspection. Inspection alone is a separate control. Fixture creation is outside the timer.
- Allocation counts come from separate instrumented builds. The Rust counter tracks allocations, zeroed allocations and reallocations on the calling thread, counting each new requested size in full. Blood reports heap allocation and byte deltas around engine calls. The figures exclude untracked native library activity and do not measure peak or retained memory. The profile uses the median after the first call, leaving 10 mapping and 15 plate samples per build per workload.
- The mapping fixture outputs and plate summary fields agreed across all three builds. A separate comparison checked selected slots, AMS mode and all three serialized arrays for 512 inputs against the previous Blood port. Cases include manual choices, the external spool, sparse positions, escaped text, Unicode and malformed colors.
- The offline suite includes malformed messages, truncated replies, buffer growth and reuse, slot selection and A1 safety checks. No printer, cloud transfer or physical print time is included.
