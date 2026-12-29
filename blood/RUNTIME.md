# Filament mapping performance

The optimized Blood mapper took **62% less time than the original Rust mapper** on the two-filament fixture and **61% less** on the eight-filament fixture. Its median was lower in every one of 24 interleaved blocks on both workloads. These are comparisons of the implementations in this project, including their different report handling and encoding strategies. They do not establish a general language speed ranking.

| Select trays and encode the plugin mapping | Rust | Previous Blood | Optimized Blood | Speedup over Rust |
| --- | ---: | ---: | ---: | ---: |
| Two filaments, four trays | 2.216 µs | 6.016 µs | 0.833 µs | 2.66× |
| Eight filaments, sixteen trays | 7.143 µs | 9.894 µs | 2.752 µs | 2.60× |

The middle half of optimized samples spanned 0.819–0.851 µs and 2.714–2.790 µs respectively. The corresponding Rust ranges were 2.185–2.265 µs and 7.064–7.224 µs. Both builds produced the same plugin arrays and AMS flag on both fixtures.

## Tray selection and cleanup

| Separately measured stage | Previous Blood | Optimized Blood |
| --- | ---: | ---: |
| Tray selection, two filaments | 2,860 ns | 66 ns |
| Tray selection, eight filaments | 4,616 ns | 916 ns |
| Thread exit after automatic mapping, two filaments | 2,558 ns | 114 ns |
| Thread exit after suggestions, two filaments | 2,489 ns | 74 ns |
| Thread exit after manual mapping, two filaments | 2,483 ns | 109 ns |

On the two-filament input, the previous mapper's direct native call took 5.721 µs with default settings and 0.792 µs with the allocator cache disabled for diagnosis. The updated mapper took 0.578 µs with default settings and 0.516 µs in that control. The result points to the cost of setting up and releasing small allocations on each call.

For diagnosis only, a separate process repeated the direct native test with `BLOOD_RT_NOCACHE=1`. This affects more than one allocator operation, so the control cannot attribute every nanosecond to a particular system call. The default and control replies had to agree byte for byte. The published application uses the standard runtime settings.

## Why it happened

The [mapper](mapping.blood) used a hash set for used tray IDs and a separate short vector for each filament and slot pair. This interacted poorly with the way Blood 0.0.26 handles small buffers on a thread that enters and leaves the runtime for each request. Replacing the set alone left other small allocations in place.

Blood's standard library uses thread-local slabs for 32- and 64-byte buffer classes. Releasing those slabs can cost more than the actual matching on a short call. The relevant code in the pinned toolchain can be inspected with `blood show std.rt.SLAB_CLASSES std.rt.block_new std.rt.slab_abandon_all std.rt.slab_release`.

The revised mapper stores pairs together, marks normal tray IDs in four 64-bit words and reserves at least 80 bytes for the short output buffers. It reads the source RGB once per filament, compares material types without allocating lowercase strings and stops at the first exact match. Nonstandard IDs retain the old fallback and still go through validation. The original JSON operations retain their nested array format, including rejection of malformed manual rows.

The [host bridge](bridge.rs) still enters the runtime, calls Blood, checks the trap record and leaves on every call. No worker or long-lived session is needed. This change applies to the mapper. The Blood compiler, runtime, process environment and printer approval rules remain unchanged.

## Allocation profile

| Workload | Blood heap allocations before → after | Blood heap bytes before → after | Host requests before → after | Host bytes before → after |
| --- | ---: | ---: | ---: | ---: |
| Two filaments | 13 → 6 | 1,624 → 1,264 | 5 → 5 | 714 → 714 |
| Eight filaments | 20 → 6 | 4,032 → 3,088 | 7 → 7 | 2,765 → 2,765 |

The original Rust mapper requested 7,578 bytes in 79 allocations and 19,404 bytes in 224 allocations respectively.

## Compatibility

All 73 offline tests passed. The two Blood implementations agreed on 4,096 generated mapping cases, including 662 rejections. Another 1,152 calls checked the older JSON interface for identical replies and rejections. The tests cover all four words of the slot mask, duplicate IDs, external spools, tie order and malformed manual pairs.

## What the comparison measures

All builds ran offline on the same Apple Silicon Mac with release optimizations. Rust refers to the cloud mapping implementation at `93a825d`, using the same workload and the platform C++ runtime for the offline build. Previous Blood refers to `aaa0543`. Both Blood builds used version 0.0.26 of the same compiler and runtime.

- The original workload maps two filaments to four loaded trays across four project positions. The larger workload maps eight PLA filaments to sixteen PLA trays across four units. It uses different source and target RGB values to exercise the nearest-color search.
- Each build ran 24 blocks per workload. The six possible build orders each ran four times. Each process discarded a warmup, then measured 15 batches of 1,000 mappings, for 360 measured samples per build and workload. Each iteration checked the plugin arrays and AMS mode. The test also checked the reference output across builds.
- A separate instrumented host measured time spent reading the request, matching trays, building the arrays and writing the reply. A direct native harness separately timed thread entry, the exported engine call, the trap check and thread exit. Each used 60 batches of 1,000 calls after warmup. The native harness compared the complete replies for automatic, suggestion and manual operations across versions. Timers add overhead, so these figures give a breakdown independent of the end-to-end timings.
- A third build measured allocation requests. The host counter includes allocations, zeroed allocations and the full new size for reallocations on the calling thread. Blood reports its own heap counts and bytes. The medians exclude the first of 16 calls. These counters do not measure peak memory, thread-local arena reservations or every native allocation.
- Output comparisons against the prior Blood implementation included explicit slot choices, external spools, sparse positions, identical colors, repeated slot IDs, mixed case, malformed colors, Unicode and escaped labels. The tests compared the complete chosen pairs and serialized arrays on success, and rejection messages on failure.

No timing includes printer operations, network access, cloud transfer or slicing. The A1 approval path is separate and still requires a unique exact match.

To run the original two-filament workload from the repository root, use `cargo test --release --locked mapping_benchmark -- --ignored --nocapture`. The standard test prints five warmed batches. The comparison above used additional repetitions, the larger fixture and separate test-only instrumentation.
