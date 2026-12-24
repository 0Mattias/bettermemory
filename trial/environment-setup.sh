#!/bin/bash
# Builds the Rust bettermemory service and its Python client for the trial,
# when the trial's branch is checked out.
if [ -f bettermemory/trial/rust_daemon.py ]; then
  T=/opt/bettermemory-trial
  mkdir -p $T
  python3 -m venv $T/venv
  $T/venv/bin/pip install -q ./bettermemory
  cp bettermemory/trial/rust_daemon.py $T/venv/lib/python3*/site-packages/
  echo "import rust_daemon" > "$(echo $T/venv/lib/python3*/site-packages)/rust_daemon.pth"
  cd bettermemory/native
  export CARGO_INCREMENTAL=0
  cargo build --release --locked -p bettermemory-serve --bin bettermemory-daemon --target-dir $T/build
  cp $T/build/release/bettermemory-daemon $T/
  rm -rf $T/build
fi
