# Small-plate preparation and filament mapping

The [subsequent mapping benchmark](RUNTIME.md) isolates the runtime cost and measures the optimized tray selection.

On a synthetic 100-move plate, moving the rewrite decisions into Blood and avoiding repeated regex compilation cut the median time to prepare and inspect by **35.5%**. The new build was quicker in all 12 blocks and in 176 of 180 paired sample positions. The first preparation in a fresh process also improved in all 12 blocks.

| Time per operation | Earlier native release | Before XML change | After XML change |
| --- | ---: | ---: | ---: |
| Prepare and inspect, first call | — | 950.85 µs | 627.44 µs |
| Prepare and inspect, warmed | 625.13 µs | 568.48 µs | 366.81 µs |
| Inspect alone | 227.25 µs | 203.42 µs | 199.92 µs |
| Cloud mapping | 2.24 µs | 7.11 µs | 7.08 µs |

The middle half of warmed preparation samples spanned 550–617 µs before and 355–385 µs after. Inspection alone and cloud mapping each split the 12 blocks evenly between the two recent builds. Neither control shows a consistent change.

## Where the allocations went

| Median per operation | Rust requests before → after | Rust requested bytes before → after | Blood allocations before → after | Blood bytes before → after |
| --- | ---: | ---: | ---: | ---: |
| XML and geometry rewrite only | 3,659 → 339 | 1,594,887 → 47,424 | 0 → 0 | 0 → 0 |
| Prepare and inspect, including rewrite | 4,769 → 1,449 | 2,979,139 → 1,431,676 | 352 → 352 | 44,584 → 44,584 |
| Inspect alone | 958 → 958 | 581,797 → 581,797 | 352 → 352 | 44,584 → 44,584 |
| Cloud mapping | 5 → 5 | 714 → 714 | 13 → 13 | 1,624 → 1,624 |

The rewrite requested **97.0% fewer Rust bytes**. For the entire preparation and inspection, Rust requested 51.9% fewer bytes and made 69.6% fewer allocation requests. The first preparation in the allocation run had the same counts as the warmed median. Blood recorded no heap allocations during the rewrite on this fixture. Larger documents or longer metadata strings may allocate.

## Why mapping still trails Rust

The current mapper took about 4.84 µs longer than the original Rust implementation on this input. The host spent about 0.13 µs reading the trays, 0.05 µs encoding the request and 0.16 µs decoding, checking and releasing the result. The instrumented engine call took 6.70 µs. Within it, reading the request took 0.07 µs, nearest-tray selection 3.07 µs, building the plugin arrays 0.19 µs and writing the reply 0.16 µs. About 3.20 µs remained outside those four intervals.

A second, isolated test measured the native runtime calls directly. With the same two-filament request, the exported function took 3.53 µs and `blood_thread_leave` took 3.32 µs. Thread entry and the trap check each took about 0.007 µs. An empty operation with the same call boundary took about 0.037 µs in total. This locates the second cost in cleanup after real work. It does not identify which internal runtime operation causes it.

An experimental linear list for used trays returned the same bytes on this input and took 6.64 µs for the full native call versus 6.87 µs with the set. That small difference leaves most of the gap in place. The production mapper, thread lifecycle and trap checks are unchanged. This cloud mapping operation is separate from the A1 approval path, which still requires an exact, unique match.

## Implementation and safety

The [Blood rewrite](rewrite.blood) replaces the resources and build section with an empty pair directly from the model bytes. It chooses which settings children to remove, supplies the missing printer identifier when the value is empty and sets the first spool color on single-color plates. It leaves multicolor filament entries alone.

The [archive adapter](a1/src/archive.rs) still parses the settings and summary with xmltree, applies the bounded instructions to direct children and lets the XML serializer escape text. It retains the independent residual-object check, with a literal prefix test before compiling its Unicode pattern. The new code avoids compiling two regular expressions on each normal preparation. It validates all three results before replacing the archive entries. The original size limits, toolpath digest comparison, archive reopen, profile checks, warning checks and G-code inspection remain in place.

A separate test compared 128 generated archives against the previous rewrite. It compared parsed settings and summaries so attribute ordering would not affect the result, then compared the other archive entries byte for byte. Cases included escaped text, extra children, single and multiple colors, an existing printer ID and errors that must survive rewriting. Rejection tests also cover duplicate plate links, directives, malformed records, ambiguous geometry and remaining objects. A separate set of 512 cloud mapping cases compared selected slots, AMS mode and all three plugin arrays.

## Measurements

- All builds ran offline on the same Apple Silicon Mac in release mode. The earlier native reference at `93a825d` has a Rust mapper and already used Blood for some plate operations. The immediate baseline at `7969a07` already has the [optimized Blood mapper](MAPPING.md). The current build changes plate preparation, leaving the mapping code unchanged.
- The [plate fixture](a1/src/bench.rs) is a single-color, one-layer 3MF with 100 moves. Preparation includes repacking, reopening, verification and inspection. Inspection alone acts as a control. The first preparation in each process is timed separately for the immediate baseline and current build, after generating the input archive.
- Each workload has 180 warmed samples per version. Twelve blocks run all six build orders twice, with one warmup and 15 retained samples per workload in each process. Mapping samples average 1,000 operations on two filaments, four positions and four trays. All timings exclude network, printer, Studio launch and fixture generation.
- Instrumented binaries measure allocations separately. Rust counts allocation, zeroed allocation and reallocation requests on the calling thread, using the full requested size. Blood reports its own heap allocation and byte deltas. Counts exclude untracked library allocations and do not measure peak or retained memory. Warm allocation figures use the median of 15 plate samples or 10 mapping samples after dropping the first sample. Five stage totals are checked against each full preparation.
- A separate mapper trace uses 60 batches of 1,000 calls after warmup. Timers inside the Blood call measure request reading, nearest-tray matching, plugin array construction and response writing. Timers on the host include the call itself and the surrounding work. Instrumentation adds overhead and stage medians need not sum to the uninstrumented median.
- The runtime diagnostic called a separate instrumented static library from a native test harness. It rotated the original set, experimental list and empty operation through 60 measured batches of 1,000 calls each after warmup. Every call retained thread entry, trap checking and thread exit. The two real operations had to produce byte-identical replies. Diagnostic variants and timers are excluded from the release.
