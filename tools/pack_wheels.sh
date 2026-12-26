#!/usr/bin/env bash
# One wheel for each native program in FOLDER/native-<platform>/, beside the
# sdist and the pure wheel that `uv build` left in dist/.
#
#     tools/pack_wheels.sh FOLDER
set -euo pipefail
for dir in "$1"/native-*; do
  program=$(ls "$PWD/$dir"/bettermemory-native*)
  # An artifact loses the executable bit; hatch_build.py refuses a program
  # without it.
  chmod 755 "$program"
  BETTERMEMORY_NATIVE_BINARY="$program" \
  BETTERMEMORY_NATIVE_PLATFORM="${dir##*/native-}" \
  uv build --wheel --build-constraint tools/build-requirements.txt --require-hashes
done
ls -l dist
# The sdist, the pure wheel and one wheel to each program.
test "$(ls dist/*.whl | wc -l)" -eq "$(($(ls -d "$1"/native-* | wc -l) + 1))"
test -f dist/*-py3-none-any.whl
