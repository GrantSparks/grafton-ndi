#!/usr/bin/env bash
# Run inside the pinned manylinux2014 image with no network or SDK access.
set -euo pipefail

getconf GNU_LIBC_VERSION
test "$(getconf GNU_LIBC_VERSION)" = 'glibc 2.17'
for python in /opt/python/cp311-cp311 /opt/python/cp315-cp315; do
  target="/tmp/${python##*/}"
  "$python/bin/python" --version
  "$python/bin/python" -I -m venv --without-pip "$target"
  "$python/bin/python" -I -m pip --python "$target/bin/python" install \
    --no-index --no-deps --only-binary=:all: /wheels/*.whl
  "$target/bin/python" -I -B -m unittest discover -s /tests -p 'test_[bo]*.py'
done
