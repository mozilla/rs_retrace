# Upstream R8 Retrace tests

The stack traces, mappings, and expected output in `stack_traces.json` come
from the R8 project's self-contained Java fixtures. The fixture keys match
the Java class names. Each fixture records its original copyright year.
The original license is included in this directory.

The source is pinned to commit `967c0e4887d80a951842750788df62322ebeac87`.
[Upstream fixtures](https://r8.googlesource.com/r8/+/967c0e4887d80a951842750788df62322ebeac87/src/test/java8/retrace/com/android/tools/r8/retrace/stacktraces/)

The Rust tests check both ordinary and verbose output through the batch and
line-by-line APIs. Mapping-version diagnostics follow the assertions in
`RetraceTests.java`. The Java test harness, R8 compiler builds, and historical
bot mappings are external to this fixture set.
[Upstream test harness](https://r8.googlesource.com/r8/+/967c0e4887d80a951842750788df62322ebeac87/src/test/java8/retrace/com/android/tools/r8/retrace/RetraceTests.java)

The structured regressions in `tests/upstream.rs` adapt additional upstream
assertions for numeric identifiers, legacy range parsing, ambiguous original
positions, residual descriptors, and fields that share their obfuscated name
with a method. Each test names its Java source.
