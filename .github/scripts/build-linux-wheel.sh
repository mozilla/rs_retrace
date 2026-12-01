#!/bin/sh
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Builds the rs-retrace wheel inside a PyPA manylinux or musllinux image,
# from the repository root:
#
#     docker run --rm -v "$PWD:/io" -w /io -e MATURIN_VERSION \
#         quay.io/pypa/manylinux_2_28_x86_64 \
#         sh .github/scripts/build-linux-wheel.sh manylinux_2_28
#
# maturin fails if the wheel does not meet the given compatibility policy.

set -eu

compatibility=$1

curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
    sh -s -- -y --profile minimal --no-modify-path
. "$HOME/.cargo/env"

python3.13 -m pip install --root-user-action=ignore "maturin==$MATURIN_VERSION"
python3.13 -m maturin build --release --locked \
    --manifest-path retrace-py/Cargo.toml \
    --compatibility "$compatibility" --out dist
