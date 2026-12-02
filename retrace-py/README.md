# rs-retrace

Python bindings for [rs_retrace](../README.md), which retraces JVM and Android
stack traces obfuscated by R8 or ProGuard. No JVM is needed, and the output
matches R8's `retrace`.

```python
from pathlib import Path
import rs_retrace

retracer = rs_retrace.Retracer(Path("mapping.txt"))
print(retracer.retrace(Path("stacktrace.txt")))
print(retracer.retrace("java.lang.NullPointerException\n\tat a.b(SourceFile:1)\n"))
```

Mappings and stack traces can be given as text (`str`), UTF-8 data (`bytes`
or `bytearray`), or a path (`os.PathLike`, such as `pathlib.Path`). A `str` is
always content. Use `Retracer.from_path("mapping.txt")` to pass a path as a
string. `rs_retrace.retrace(mapping, trace)` retraces a single trace.

Parse a mapping once and reuse the `Retracer`. File reads and work on large
inputs (16 KiB or more) release the GIL, and a `Retracer` can be shared
between threads.

- `retrace(trace, verbose=False)` returns the retraced text. `verbose=True`
  adds return and parameter types, like R8's `--verbose`.
- `retrace_class`, `retrace_type`, `retrace_method`, and `retrace_field` look
  up original names. The method and field lookups return `Method` and `Field`
  objects and accept an optional obfuscated JVM descriptor.
- `warnings` lists non-fatal mapping problems as `(line, message)` pairs.

To retrace a single trace with a large mapping, load only the classes the
trace uses. Only these classes keep their method and field mappings. This uses
much less memory and time. Indented member lines of other classes are not
checked for errors, but class headers still are:

```python
classes = rs_retrace.trace_classes(trace)
retracer = rs_retrace.Retracer(Path("mapping.txt"), classes=classes)
# Or, in one call:
rs_retrace.retrace(Path("mapping.txt"), trace, trace_classes_only=True)
```

Parse errors raise `rs_retrace.MappingError`, a `ValueError`. Missing or
unreadable files raise `OSError` subclasses such as `FileNotFoundError`.
Invalid UTF-8 raises `UnicodeDecodeError`.

## Development

Build into a virtual environment with [maturin](https://www.maturin.rs) and
run the tests:

```sh
maturin develop --release
pytest tests
```

## Releasing

The [release workflow](../.github/workflows/release.yml) builds abi3
wheels for Linux (glibc and musl), Windows, and macOS on x86_64 and arm64,
plus an sdist. It tests each wheel on Python 3.10 to 3.15.

To publish version `X.Y.Z`:

1. Set `version = "X.Y.Z"` in `retrace-py/Cargo.toml` and commit.
2. Push a `vX.Y.Z` tag. The workflow checks that the tag matches the
   version, then publishes to PyPI.

Running the workflow manually from the Actions tab publishes to TestPyPI
instead. Publishing uses [trusted publishing](https://docs.pypi.org/trusted-publishers/),
so no API token is needed. The trusted publisher for `rs-retrace` names this
repository, the workflow file `release.yml`, and the GitHub environment
`release`. Publishing to TestPyPI needs the same trusted publisher on
TestPyPI. Requiring a reviewer on the `release` environment adds a manual
approval before each upload.

