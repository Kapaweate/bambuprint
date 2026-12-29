# Moving native printer logic to Blood

The previous [native release](https://github.com/Kapaweate/bambuprint/commit/93a825d0387d5b7f0f81f2e26960f9134e2486b5) already ran geometry processing and most command safety rules in Blood. This comparison measures the additional change from Rust to Blood. Both builds are native and use the same compression and XML libraries.

## Original results

See the [follow-up with 180 samples and allocation profiles](MAPPING.md) for the optimized interface. The figures below describe the initial port.

Median elapsed time on one Apple Silicon Mac, release mode, Blood 0.0.26 and Rust 1.99. Each row uses 30 paired samples. [Download all 300 measurements](native-trials.csv).

| Offline operation | Previous | Initial port | Change in time |
| --- | ---: | ---: | ---: |
| Inspect a 100-move plate | 0.241 ms | 0.237 ms | 1.5% less |
| Prepare and inspect a 100-move plate | 0.626 ms | 0.645 ms | 3.0% more |
| Inspect a 100,000-move plate | 15.71 ms | 14.19 ms | 9.6% less |
| Prepare and inspect a 100,000-move plate | 18.34 ms | 16.70 ms | 8.9% less |
| Match two filaments and encode the cloud mapping | 2.76 µs | 11.02 µs | 8.26 µs more |

The larger plates benefited from reading G-code metadata and checking motion, temperatures and first-layer clearance together. Preparation also reuses the verified contents of the repacked archive. Confirmation still rereads the saved file and runs all checks again.

The smaller archive timings differ by just a few microseconds. Crossing the language boundary and encoding data makes the small cloud mapping operation roughly four times slower. Combining automatic selection and encoding in one call reduced this overhead. The A1 approval path continues to require exact, unique matches. Only the general cloud CLI offers closest-color matching.

## Method and scope

- The [archive comparison](a1/src/bench.rs) constructs a synthetic single-color Studio archive with a valid stock profile, embedded checksum, one layer and repeated moves. Inspection includes archive decoding, settings validation, integrity checks, program validation and job summary. The combined row also includes rewriting and compressing the plate. Fixture generation happens before timing.
- The [mapping comparison](../src/print.rs) uses two filaments, four loaded trays and a four-position project. It checks the chosen mapping, both plugin arrays, material details and AMS mode. The comparison harness checked the serialized results against the previous implementation. Each trial averages 1,000 operations.
- The previous build used the same fixtures and the previous separate preparation and inspection calls. The Mac baseline linked the platform C++ runtime for offline tests. Six rounds alternated which build ran first. Each round discarded one warmup per workload and kept five trials. The CSV records elapsed nanoseconds per operation.
- These are synthetic local timings. They exclude physical printing, network requests, cloud transfer, Studio execution and any private relay. Performance on another machine or project file may differ. The [earlier Python comparison](BENCHMARKS.md) covers different operations.

## Running the current workloads

Set `BBL_PROFILES` to the local Studio `profiles/BBL` directory. From the repository root, use the following commands. Each invocation prints five measured trials after warmup.

```sh
cargo test --locked --release --manifest-path blood/a1/Cargo.toml inspect_plates -- --ignored --nocapture
cargo test --locked --release mapping_benchmark -- --ignored --nocapture
```

For the full offline suite, run both Cargo commands without a test filter and use `-- --include-ignored`. Run `blood test --offline --release` in `blood/`. None of these tests requires a printer or signed-in account.
