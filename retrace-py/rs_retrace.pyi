# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

"""Retrace R8 and ProGuard obfuscated JVM and Android stack traces."""

import os
from typing import TypeAlias, final

__version__: str

# Text, UTF-8 data, or a path. A `str` is always content, not a path.
_Source: TypeAlias = str | bytes | bytearray | os.PathLike[str]

class MappingError(ValueError):
    """Raised when a mapping cannot be parsed."""

@final
class Method:
    """An original Java method signature."""

    @property
    def class_name(self) -> str: ...
    @property
    def name(self) -> str: ...
    @property
    def return_type(self) -> str: ...
    @property
    def parameters(self) -> list[str]: ...
    def __eq__(self, value: object, /) -> bool: ...
    def __hash__(self) -> int: ...

@final
class Field:
    """An original Java field."""

    @property
    def class_name(self) -> str: ...
    @property
    def name(self) -> str: ...
    @property
    def field_type(self) -> str: ...
    def __eq__(self, value: object, /) -> bool: ...
    def __hash__(self) -> int: ...

@final
class Retracer:
    """An index of an R8 or ProGuard mapping. Reuse it for many stack traces.

    ``mapping`` is the mapping content as ``str``, UTF-8 ``bytes``, or
    ``bytearray``, or a path as ``os.PathLike``. Use ``Retracer.from_path`` to
    pass a path as ``str``.
    """

    def __new__(cls, mapping: _Source) -> Retracer: ...
    @staticmethod
    def from_path(path: str | os.PathLike[str]) -> Retracer:
        """Parses the mapping file at ``path``."""
    @property
    def warnings(self) -> list[tuple[int, str]]:
        """Non-fatal problems found in the mapping, as ``(line, message)`` pairs."""
    def retrace(self, trace: _Source, *, verbose: bool = False) -> str:
        """Retraces a stack trace and returns the retraced text."""
    def retrace_class(self, name: str) -> str:
        """Returns the original name of an obfuscated class, or ``name`` itself."""
    def retrace_type(self, name: str) -> str:
        """Returns the original Java type, such as ``com.example.Main[]``."""
    def source_file(self, original_class: str) -> str | None:
        """Returns the source file recorded for an original class name."""
    def retrace_method(
        self, class_name: str, name: str, descriptor: str | None = None
    ) -> list[Method]:
        """Returns the original methods for an obfuscated class and method name."""
    def retrace_field(
        self, class_name: str, name: str, descriptor: str | None = None
    ) -> list[Field]:
        """Returns the original fields for an obfuscated class and field name."""

def retrace(mapping: _Source, trace: _Source, *, verbose: bool = False) -> str:
    """Retraces ``trace`` with ``mapping`` once."""
