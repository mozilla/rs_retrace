# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

from concurrent.futures import ThreadPoolExecutor
from importlib.metadata import version
from pathlib import Path

import pytest

import rs_retrace

MAPPING = """\
# {"id":"com.android.tools.r8.mapping","version":"2.2"}
com.example.Failure -> e:
com.example.Main -> a:
    int count -> f
    1:1:void run():42:42 -> b
    void run(int) -> c
    void run(java.lang.String) -> c
"""
MAPPING_WITH_INVALID_MEMBER = MAPPING + "x.Y -> z:\n    not a valid member -> b\n"

TRACE = "e: boom\n\tat a.b(SourceFile:1)\n\tat a.c(Unknown Source)\n"
RETRACED = (
    "com.example.Failure: boom\n"
    "\tat com.example.Main.run(Main.java:42)\n"
    "\tat com.example.Main.run(Main.java)\n"
)


@pytest.fixture
def mapping_path(tmp_path: Path) -> Path:
    path = tmp_path / "mapping.txt"
    # Without newline="", Windows would write "\r\n" line endings.
    path.write_text(MAPPING, newline="")
    return path


@pytest.fixture
def retracer() -> rs_retrace.Retracer:
    return rs_retrace.Retracer(MAPPING)


def test_accepts_mapping_text_bytes_and_paths(mapping_path: Path) -> None:
    sources: list[str | bytes | bytearray | Path] = [
        MAPPING,
        MAPPING.encode(),
        bytearray(MAPPING.encode()),
        mapping_path,
    ]
    for source in sources:
        assert rs_retrace.Retracer(source).retrace(TRACE) == RETRACED
    assert rs_retrace.Retracer.from_path(str(mapping_path)).retrace(TRACE) == RETRACED
    assert rs_retrace.Retracer.from_path(mapping_path).retrace(TRACE) == RETRACED


def test_accepts_trace_text_bytes_and_paths(
    retracer: rs_retrace.Retracer, tmp_path: Path
) -> None:
    trace_path = tmp_path / "trace.txt"
    trace_path.write_text(TRACE, newline="")
    traces: list[str | bytes | bytearray | Path] = [
        TRACE,
        TRACE.encode(),
        bytearray(TRACE.encode()),
        trace_path,
    ]
    for trace in traces:
        assert retracer.retrace(trace) == RETRACED


def test_retraces_once_with_the_module_function(mapping_path: Path) -> None:
    assert rs_retrace.retrace(mapping_path, TRACE) == RETRACED
    assert rs_retrace.retrace(MAPPING.encode(), TRACE.encode()) == RETRACED


def test_preserves_line_endings_and_renders_verbose_signatures(
    retracer: rs_retrace.Retracer,
) -> None:
    assert retracer.retrace("\tat a.b(SourceFile:1)\r\n") == (
        "\tat com.example.Main.run(Main.java:42)\r\n"
    )
    assert retracer.retrace("\tat a.c(Unknown Source)", verbose=True) == (
        "\tat com.example.Main.void run(int)(Main.java)\n"
        "\t<OR> at com.example.Main.void run(java.lang.String)(Main.java)"
    )
    with pytest.raises(TypeError):
        retracer.retrace(TRACE, True)  # type: ignore[call-arg]


def test_looks_up_classes_methods_and_fields(retracer: rs_retrace.Retracer) -> None:
    assert retracer.retrace_class("a") == "com.example.Main"
    assert retracer.retrace_class("unknown") == "unknown"
    assert retracer.retrace_type("a[][]") == "com.example.Main[][]"
    assert retracer.source_file("com.example.Main") is None

    methods = retracer.retrace_method("a", "c")
    assert [method.parameters for method in methods] == [["int"], ["java.lang.String"]]
    assert str(methods[0]) == "void com.example.Main.run(int)"
    assert repr(methods[0]) == "<Method void com.example.Main.run(int)>"
    assert retracer.retrace_method("a", "c", "(Ljava/lang/String;)V") == [methods[1]]
    assert len({*methods, *retracer.retrace_method("a", "c")}) == 2

    (field,) = retracer.retrace_field("a", "f")
    assert (field.class_name, field.name, field.field_type) == ("com.example.Main", "count", "int")
    assert retracer.retrace_field("a", "f", "J") == []


def test_reports_errors_and_warnings(tmp_path: Path) -> None:
    with pytest.raises(rs_retrace.MappingError, match="mapping line 2: expected a mapping arrow"):
        rs_retrace.Retracer("a.B -> c:\n    broken\n")
    assert issubclass(rs_retrace.MappingError, ValueError)

    missing = tmp_path / "missing.txt"
    with pytest.raises(FileNotFoundError) as error:
        rs_retrace.Retracer(missing)
    assert error.value.filename == str(missing)
    with pytest.raises(FileNotFoundError):
        rs_retrace.Retracer(MAPPING).retrace(missing)

    with pytest.raises(UnicodeDecodeError):
        rs_retrace.Retracer(b"a.B -> c:\n\xff\n")
    with pytest.raises(TypeError, match="expected str, bytes, bytearray, or os.PathLike, not int"):
        rs_retrace.Retracer(42)  # type: ignore[arg-type]

    future = rs_retrace.Retracer("# {id: 'com.android.tools.r8.mapping', version: '9.0'}\n")
    assert future.warnings == [(1, 'unrecognized mapping version "9.0"')]


def test_shares_a_retracer_between_threads(retracer: rs_retrace.Retracer) -> None:
    with ThreadPoolExecutor(max_workers=8) as pool:
        results = list(pool.map(retracer.retrace, [TRACE] * 64))
    assert results == [RETRACED] * 64


def test_loads_only_the_requested_classes(mapping_path: Path) -> None:
    classes = rs_retrace.trace_classes(TRACE)
    assert classes == {"a"}
    retracer = rs_retrace.Retracer(MAPPING_WITH_INVALID_MEMBER, classes=classes)
    assert retracer.retrace(TRACE) == RETRACED
    assert retracer.retrace_class("z") == "x.Y"
    assert retracer.retrace_field("a", "f")

    retracer = rs_retrace.Retracer.from_path(mapping_path, classes=iter(["e"]))
    assert retracer.retrace_class("a") == "com.example.Main"
    assert retracer.retrace_method("a", "b") == []
    assert rs_retrace.Retracer(mapping_path, classes=()).retrace_field("a", "f") == []

    with pytest.raises(TypeError, match="not str"):
        rs_retrace.Retracer(MAPPING, classes="a")
    with pytest.raises(TypeError):
        rs_retrace.Retracer(MAPPING, classes=[1])  # type: ignore[list-item]


def test_filters_a_single_trace_on_request(tmp_path: Path) -> None:
    mapping = MAPPING_WITH_INVALID_MEMBER
    assert rs_retrace.retrace(mapping, TRACE, trace_classes_only=True) == RETRACED

    missing = tmp_path / "missing.txt"
    with pytest.raises(rs_retrace.MappingError):
        rs_retrace.retrace(mapping, missing)
    with pytest.raises(FileNotFoundError):
        rs_retrace.retrace(mapping, missing, trace_classes_only=True)


def test_exposes_the_installed_version() -> None:
    assert rs_retrace.__version__ == version("rs-retrace")
