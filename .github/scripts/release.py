# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

"""Checks used by the release workflow.

    release.py check-tag v1.2.3
        Fails unless the tag is `v<version>` and every crate has that version.

    release.py unpublished rs_retrace retrace-cli
        Prints `-p <crate>` for each crate whose version is not on crates.io,
        so that a release can be retried after a partial failure.
"""

import json
import sys
import tomllib
import urllib.error
import urllib.request

MANIFESTS = {
    "rs_retrace": "Cargo.toml",
    "retrace-cli": "retrace-cli/Cargo.toml",
    "retrace-py": "retrace-py/Cargo.toml",
}


def version(crate: str) -> str:
    with open(MANIFESTS[crate], "rb") as manifest:
        return tomllib.load(manifest)["package"]["version"]


def fail(message: str) -> None:
    print(f"::error::{message}", file=sys.stderr)
    sys.exit(1)


def check_tag(tag: str) -> None:
    versions = {crate: version(crate) for crate in MANIFESTS}
    if len(set(versions.values())) != 1:
        fail(f"The crate versions differ: {versions}")
    expected = f"v{versions['rs_retrace']}"
    if tag != expected:
        fail(f"Tag {tag} does not match the crate version (expected {expected})")


def index_url(crate: str) -> str:
    # https://doc.rust-lang.org/cargo/reference/registry-index.html#index-files
    name = crate.lower()
    if len(name) <= 2:
        path = f"{len(name)}/{name}"
    elif len(name) == 3:
        path = f"3/{name[0]}/{name}"
    else:
        path = f"{name[:2]}/{name[2:4]}/{name}"
    return f"https://index.crates.io/{path}"


def published_versions(crate: str) -> set[str]:
    request = urllib.request.Request(
        index_url(crate), headers={"User-Agent": "rs_retrace release workflow"}
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return {json.loads(line)["vers"] for line in response.read().splitlines()}
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return set()
        raise


def unpublished(crates: list[str]) -> None:
    pending = [crate for crate in crates if version(crate) not in published_versions(crate)]
    print(" ".join(f"-p {crate}" for crate in pending))


def main() -> None:
    command, *arguments = sys.argv[1:]
    if command == "check-tag" and len(arguments) == 1:
        check_tag(arguments[0])
    elif command == "unpublished" and arguments:
        unpublished(arguments)
    else:
        fail(__doc__ or "usage: release.py check-tag TAG | unpublished CRATE...")


if __name__ == "__main__":
    main()
