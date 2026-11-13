# Fuzz targets

Run with a nightly toolchain and `cargo-fuzz`:

```bash
cargo +nightly fuzz run flag_name -- -max_total_time=60
```

The nightly CI workflow (`.github/workflows/fuzz.yml`) runs every target for a fixed time. Add a target
here whenever a phase introduces a parser, decoder or protocol layer.

Crashes the fuzzer finds are kept in `regressions/<target>/` under their artefact names, with a unit test
that replays them. Replay one with:

```bash
cargo +nightly fuzz run classify_path regressions/classify_path/crash-1b9f5c1cf8ce8046d855d252b3b8db0efb5cdb39
```
