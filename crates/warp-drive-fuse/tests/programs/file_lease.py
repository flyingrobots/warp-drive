# SPDX-License-Identifier: Apache-2.0
# © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>
"""What a file lease does on the filesystem that holds FILE.

Usage: file_lease.py FILE

Takes leases on FILE and has a second process open it. Prints one line for
each thing found, as "name: value". Run by staging_programs.rs and
speculation_scope.rs, because the workspace forbids unsafe Rust and no
dependency wraps F_SETLEASE.

Linux only. It ends itself after ten seconds.
"""

import errno
import fcntl
import os
import signal
import subprocess
import sys
import time

# Opens the file as a competitor would, without waiting for a lease to break.
COMPETITOR = """
import errno, os, sys
try:
    os.close(os.open(sys.argv[1], os.O_RDWR | os.O_NONBLOCK))
    print("granted")
except OSError as error:
    print(errno.errorcode[error.errno])
"""


def take_lease(descriptor, kind):
    """Ask for a lease and say "granted" or the name of the error."""
    try:
        fcntl.fcntl(descriptor, fcntl.F_SETLEASE, kind)
        return "granted"
    except OSError as error:
        return errno.errorcode[error.errno]


def main(path):
    """Print what a write lease and a read lease on `path` do."""
    signal.alarm(10)
    breaks = []
    signal.signal(signal.SIGIO, lambda *_: breaks.append(True))

    holder = os.open(path, os.O_RDWR)
    asked = take_lease(holder, fcntl.F_WRLCK)
    print("write lease:", asked)
    competitor = subprocess.run(
        [sys.executable, "-c", COMPETITOR, path],
        capture_output=True,
        check=True,
        text=True,
        timeout=5,
    )
    print("competing open:", competitor.stdout.strip())
    deadline = time.monotonic() + 1
    while not breaks and time.monotonic() < deadline:
        time.sleep(0.01)
    print("holder told:", "yes" if breaks else "no")
    if asked == "granted":
        fcntl.fcntl(holder, fcntl.F_SETLEASE, fcntl.F_UNLCK)
    os.close(holder)

    writer = os.open(path, os.O_RDWR)
    reader = os.open(path, os.O_RDONLY)
    print("read lease beside a writer:", take_lease(reader, fcntl.F_RDLCK))
    os.close(reader)
    os.close(writer)


if __name__ == "__main__":
    main(sys.argv[1])
