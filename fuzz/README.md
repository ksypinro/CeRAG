# Fuzz targets

Run with a nightly toolchain and `cargo-fuzz`:

```bash
cargo +nightly fuzz run flag_name -- -max_total_time=60
```

The nightly CI workflow (`.github/workflows/fuzz.yml`) runs every target for a fixed time. Add a target
here whenever a phase introduces a parser, decoder or protocol layer.
