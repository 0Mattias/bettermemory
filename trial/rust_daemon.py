"""Makes the trial's Python client start the Rust daemon.

The shim and the hook client start their daemon as `python -m bettermemory
up --foreground`. Imported at start by the trial's own virtual environment, this
turns that one command into the Rust daemon, in the same process.
"""

import os
import sys

DAEMON = "/opt/bettermemory-trial/bettermemory-daemon"

if sys.orig_argv[1:5] == ["-m", "bettermemory", "up", "--foreground"]:
    os.execv(DAEMON, [DAEMON, *sys.orig_argv[5:]])
