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
