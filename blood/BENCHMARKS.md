# Offline A1 benchmarks

For the next conversion and its independent Rust baseline, see the [native comparison](NATIVE.md).

Compared with [the previous companion](https://github.com/Kapaweate/bambuprint/commit/7b367069f710ca1e1568d38b8710b1630cbfa490) on one Apple Silicon Mac. Times are medians in milliseconds. Each pair used the same input. Ratios use unrounded medians. [Download the trials](benchmark-trials.csv).

| Operation | Pairs | Previous (ms) | Native (ms) | Previous / native |
| --- | ---: | ---: | ---: | ---: |
| Launch A1 and read capabilities | 31 | 52.8235 | 5.1098 | 10.34× |
| Format a simulated live report | 51 | 2.5332 | 0.0575 | 44.09× |
| Normalize STL and check dimensions, 12 triangles | 31 | 0.0395 | 0.0073 | 5.39× |
| Same, 16,384 triangles | 15 | 51.8305 | 0.6707 | 77.28× |
| Check commands and first-layer clearance, 100 moves | 31 | 0.2699 | 0.0215 | 12.55× |
| Same, 100,000 moves | 11 | 266.2920 | 10.7393 | 24.80× |
| Launch offline viewer for one snapshot | 51 | 2.6477 | 2.6274 | 1.01× |

The biggest gains came from processing geometry and toolpaths in Blood and calling the renderer in the same process. Both standalone viewers already ran Blood. Their launch times were effectively unchanged.

## Method

- Release builds used Blood 0.0.26 and Rust 1.99. The previous companion used CPython 3.12.14. The comparison harness warmed up each operation once, checked results, alternated which version ran first, and timed individual operations with a monotonic clock. Trials are paired by workload and zero-based trial number.
- CLI timings include launching a fresh process. Capabilities used an isolated home and compared permission, state, limits, camera configuration and unresolved status. Both viewers rendered the first example as JSON and produced identical bytes.
- The other rows isolate processing in memory. The harness called the same exported Blood functions through a shared library. The deployed A1 binary links them statically. The prior report path launched the Blood viewer as a child. The new path includes encoding the simulated report and decoding the returned JSON. Both produced the same readings and display.
- Meshes used repeated binary block triangles. The comparison checked canonical bytes and dimensions. The single-material programs repeated a pair of extrusion moves with heater setup, a first-layer marker and shutdown. Both versions accepted each benchmark program.
- Independent checks compared 622 command cases including boundaries and mutations, 54 report variants and four additional meshes. The tested decisions, projected reports and normalized meshes matched. These checks sample behavior and cannot establish equivalence for every input.

These results exclude device I/O, slicing, cloud submission and physical printing. They measure local computation on a single machine. They do not predict print duration or certify a live setup. See the [A1 guide](a1/README.md) for test and migration instructions.
