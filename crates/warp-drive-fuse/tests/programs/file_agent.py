# SPDX-License-Identifier: Apache-2.0
# © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>
"""A process that uses files as it is told to, one line at a time.

Reads a command from each line of standard input and prints one line for it:
what it found, "ok", or the name of the error. speculation_scope.rs starts
several and has them use one file, because leases, locks and mappings are
about more than one process, because the workspace forbids unsafe Rust, and
because reading a mapping past the end of its file ends the process.

Descriptors and mappings are named by the first word after the command.
Linux only. It ends itself after ninety seconds.
"""

import errno
import fcntl
import mmap
import os
import shlex
import signal
import sys
import threading
import time

FLAGS = {
    "read": os.O_RDONLY,
    "write": os.O_RDWR,
    "append": os.O_RDWR | os.O_APPEND,
    "truncate": os.O_RDWR | os.O_TRUNC,
}
LEASES = {"read": fcntl.F_RDLCK, "write": fcntl.F_WRLCK, "none": fcntl.F_UNLCK}
LEASE_NAMES = {number: name for name, number in LEASES.items()}
LOCKS = {"exclusive": fcntl.LOCK_EX, "shared": fcntl.LOCK_SH, "none": fcntl.LOCK_UN}

# Python 3.11 has no name for it. It is F_LINUX_SPECIFIC_BASE + 16.
F_SETDELEG = 1024 + 16

descriptors = {}
mappings = {}
breaks = []


def shown(data):
    """Bytes as one word that can be compared."""
    return data.decode("ascii", "backslashreplace").replace("\0", "\\0").replace("\n", "\\n")


def lock_wanted(rest):
    """The lock operation asked for. It does not wait unless told to."""
    if rest[0] == "none" or "wait" in rest:
        return LOCKS[rest[0]]
    return LOCKS[rest[0]] | fcntl.LOCK_NB


def let_go_when_asked(descriptor):
    """Give up a lease as soon as the kernel says that it is being broken."""
    while fcntl.fcntl(descriptor, fcntl.F_GETLEASE) != fcntl.F_UNLCK:
        time.sleep(0.01)
    fcntl.fcntl(descriptor, fcntl.F_SETLEASE, fcntl.F_UNLCK)


def run(command, name, *rest):
    """Do one thing and return what to say about it."""
    if command == "open":
        path, kind, *how = rest
        flags = FLAGS[kind] | (os.O_NONBLOCK if "nonblock" in how else 0)
        descriptors[name] = os.open(path, flags)
        return "ok"
    if command == "breaks":
        # How often the kernel has said that a lease is being broken, after
        # waiting at most `name` seconds for the first.
        deadline = time.monotonic() + float(name)
        while not breaks and time.monotonic() < deadline:
            time.sleep(0.01)
        return str(len(breaks))
    if command == "peek":
        offset, length = map(int, rest)
        return shown(mappings[name][offset : offset + length])
    if command == "poke":
        offset = int(rest[0])
        data = rest[1].encode()
        mappings[name][offset : offset + len(data)] = data
        return "ok"

    descriptor = descriptors[name]
    if command == "close":
        os.close(descriptors.pop(name))
    elif command == "lease":
        fcntl.fcntl(descriptor, fcntl.F_SETLEASE, LEASES[rest[0]])
    elif command == "yield":
        # Another thread answers for the lease from now on.
        threading.Thread(target=let_go_when_asked, args=(descriptor,), daemon=True).start()
    elif command == "held":
        return LEASE_NAMES[fcntl.fcntl(descriptor, fcntl.F_GETLEASE)]
    elif command == "delegation":
        # struct delegation: u32 flags, u16 type, u16 padding.
        request = (0).to_bytes(4, sys.byteorder)
        request += LEASES[rest[0]].to_bytes(2, sys.byteorder) + b"\0\0"
        fcntl.fcntl(descriptor, F_SETDELEG, request)
    elif command == "flock":
        fcntl.flock(descriptor, lock_wanted(rest))
    elif command == "posix":
        fcntl.lockf(descriptor, lock_wanted(rest))
    elif command == "map":
        length = os.fstat(descriptor).st_size
        kind = mmap.MAP_SHARED if rest[0] == "shared" else mmap.MAP_PRIVATE
        protection = mmap.PROT_READ | (mmap.PROT_WRITE if "write" in rest else 0)
        mappings[name] = mmap.mmap(descriptor, length, flags=kind, prot=protection)
    elif command == "read":
        return shown(os.pread(descriptor, int(rest[0]), 0))
    elif command == "put":
        os.pwrite(descriptor, rest[1].encode(), int(rest[0]))
    elif command == "add":
        os.write(descriptor, rest[0].encode())
    elif command == "position":
        return str(os.lseek(descriptor, 0, os.SEEK_CUR))
    elif command == "size":
        return str(os.fstat(descriptor).st_size)
    elif command == "cut":
        os.ftruncate(descriptor, int(rest[0]))
    elif command == "sync":
        os.fsync(descriptor)
    else:
        return "unknown command"
    return "ok"


def main():
    """Answer every line until there are no more."""
    signal.alarm(90)
    signal.signal(signal.SIGIO, lambda *_: breaks.append(True))
    for line in sys.stdin:
        try:
            answer = run(*shlex.split(line))
        except OSError as error:
            answer = errno.errorcode[error.errno]
        print(answer, flush=True)


if __name__ == "__main__":
    main()
