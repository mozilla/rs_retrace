# rs_retrace

A Rust library for deobfuscating JVM and Android stack traces with an R8 or
ProGuard `mapping.txt`. It runs in-process and requires no JVM.

```rust
use rs_retrace::Retracer;

let retracer = Retracer::from_path("mapping.txt")?;
let original = retracer.retrace_stack_trace(obfuscated_trace);
```

Reuse the same `Retracer` for multiple traces. The mapping is read through a
buffered reader and indexed in memory. Names and method signatures are stored
once, and line mappings share contiguous frame storage. Ordered line ranges
use binary search for larger methods.

To retrace a single trace with a large mapping, build a `ClassFilter` from
the trace and load the mapping with `Retracer::from_path_with_filter`. Only
the classes in the trace keep their method and field mappings, which uses much
less memory and time. Every class keeps its original name and source file.
Indented member lines of other classes are not checked for errors, but class
headers still are.

- `retrace_stack_trace` restores text traces, including inlined frames and
  ambiguous alternatives. `RetraceOptions` enables verbose method signatures.
- `retrace_frame` returns the alternatives as separate frame sequences. Use a
  fresh `RetraceContext` for each trace and call `retrace_exception` when you
  encounter an exception header. The context carries outline and rewrite
  information between frames. `retrace_line` handles headers for text input.
- Class, type, method, and field lookup APIs support programmatic symbolication.
  Descriptor-aware lookups use JVM descriptors such as `(I)Ljava/lang/String;`.

The text mapping reader supports source-file, synthesized-frame, outline,
frame-rewrite, and residual-signature metadata. R8 partitioned archives, map
hash verification, and the Java custom-regex API are outside the current crate
scope. For custom trace formats, callers can parse their own input and use the
structured frame API.

The mapping format is described in the [R8 Retrace documentation](https://r8.googlesource.com/r8/+/main/doc/retrace.md).

## Command-line tool

The `retrace-cli` workspace member builds a `retrace` binary with the same
interface as R8's `retrace`:

```sh
cargo run --release -p retrace-cli -- [options] <proguard-map> [stack-trace-file]
```

Without a stack-trace file, the trace is read from standard input. The output
matches R8's: one line per retraced line, `\n` line endings, and diagnostics
prefixed with `Warning:` or `Error:` on standard error. The `--verbose`,
`--quiet`, `--info`, `--version` (`-v`), and `--help` (`-h`) options are
supported, as are R8's single-dash spellings such as `-verbose`.
`--trace-classes-only` loads method and field mappings only for the classes in
the stack trace, which is much faster and lighter with a large mapping. The
`--regex`, `--partition-map`, and `--verify-mapping-file-hash` options are
rejected because the library does not implement them.

## Python bindings

The `retrace-py` workspace member builds the `rs-retrace` Python package with
[maturin](https://www.maturin.rs). Mappings and stack traces can be passed as
text, UTF-8 bytes, or paths. See [retrace-py/README.md](retrace-py/README.md).

## Performance benchmarks

Run `cargo bench --locked --offline --bench performance` to measure mapping
load and indexing, a load that keeps only one trace's classes, text retracing
with mixed frame types, and structured frame lookups in a large method. The harness warms up each workload and
reports the median of seven runs and throughput. It generates the same
inputs on every run, prepares them outside the timed sections, and uses no
timing thresholds. Compare results on the same machine and toolchain.

## Releasing

The three packages share one version. To release `X.Y.Z`, set it in
`Cargo.toml`, `retrace-cli/Cargo.toml`, and `retrace-py/Cargo.toml`, commit,
and push a `vX.Y.Z` tag. The [release workflow](.github/workflows/release.yml)
runs the Rust and Python tests, then publishes `rs_retrace` and `retrace-cli`
to crates.io and `rs-retrace` to PyPI. It checks that the tag matches the
versions and skips crates that are already published, so a failed release can
be run again.

Publishing uses trusted publishing from the `release` GitHub environment, so
no token is stored. crates.io requires an API token for the first version of a
new crate. For the first release, store a token with the `publish-new` scope
as the `CARGO_REGISTRY_TOKEN` secret of the `release` environment. Afterwards,
add a trusted publisher for this repository, `release.yml`, and `release` in
the settings of each crate on crates.io, then delete the secret.

## License

This project is licensed under the [Mozilla Public License 2.0](LICENSE).

The R8 test fixtures in `tests/upstream/`, and the tests in `tests/upstream.rs`
adapted from R8's test suite, are distributed under the R8 project's
BSD-3-Clause license in [tests/upstream/LICENSE](tests/upstream/LICENSE).
