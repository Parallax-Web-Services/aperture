"""Snapshot a Linux site's editable tree without following tenant paths out of it."""

import hashlib
import os
from pathlib import Path
import posixpath
import stat
import time


MAX_ENTRIES = 65536
MAX_BYTES = 512 << 20
MAX_DEPTH = 64
PATH_FLAGS = os.O_PATH | os.O_CLOEXEC | os.O_NOFOLLOW


def mount_id(fd):
    with open(f"/proc/self/fdinfo/{fd}", encoding="ascii") as info:
        for line in info:
            if line.startswith("mnt_id:"):
                return int(line.split()[1])
    raise OSError("site snapshots require Linux mount IDs")


def stamp(info):
    return info.st_dev, info.st_ino, info.st_mode, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def validate_links(links, deadline):
    """Resolve relative link components against the captured tree, without opening their targets."""
    resolved = {}
    resolving = set()

    def resolve(name):
        if name in resolved:
            return resolved[name]
        if name in resolving or len(resolving) >= 40 or time.monotonic() >= deadline:
            raise OSError("site symlink cycle or snapshot limit exceeded")
        resolving.add(name)
        parts = name.split("/")[:-1]
        for component in links[name].split("/"):
            if component in ("", "."):
                continue
            if component == "..":
                if not parts:
                    raise OSError("site source symlink points outside the release")
                parts.pop()
            else:
                parts.append(component)
                if len(parts) > MAX_DEPTH:
                    raise OSError("site symlink exceeds the directory depth limit")
                path = "/".join(parts)
                if path in links:
                    parts = list(resolve(path))
        resolving.remove(name)
        resolved[name] = tuple(parts)
        return resolved[name]

    for name in links:
        resolve(name)


def scan(source, destination=None):
    """Hash the tree manifest and optionally copy that exact revision to a new private directory."""
    digest = hashlib.sha256()
    count = total = 0
    deadline = time.monotonic() + 60
    links = {}

    def copy_file(fd, target, info):
        with open(f"/proc/self/fd/{fd}", "rb") as reader, target.open("xb") as writer:
            remaining = info.st_size
            while remaining:
                chunk = reader.read(min(remaining, 128 << 10))
                if not chunk or time.monotonic() >= deadline:
                    raise OSError("site changed or snapshot timed out")
                writer.write(chunk)
                remaining -= len(chunk)
        target.chmod(0o755 if info.st_mode & 0o111 else 0o644)

    def visit(fd, relative, target, depth):
        nonlocal count, total
        if depth > MAX_DEPTH or time.monotonic() >= deadline:
            raise OSError("site snapshot exceeds traversal limits")
        info = os.fstat(fd)
        before = stamp(info)
        if mount_id(fd) != root_mount:
            raise OSError("site source contains a nested mount")
        digest.update(os.fsencode(relative) + b"\0" + repr(before).encode("ascii") + b"\0")
        if stat.S_ISDIR(info.st_mode):
            if target is not None:
                target.mkdir(mode=0o755)
                target.chmod(0o755)
            with os.scandir(f"/proc/self/fd/{fd}") as entries:
                names = []
                for entry in entries:
                    if entry.name == ".git":
                        continue
                    count += 1
                    if count > MAX_ENTRIES:
                        raise OSError("site snapshot has too many entries")
                    names.append(entry.name)
            for name in sorted(names):
                child = os.open(name, PATH_FLAGS, dir_fd=fd)
                try:
                    visit(child, posixpath.join(relative, name), target / name if target is not None else None, depth + 1)
                finally:
                    os.close(child)
        elif stat.S_ISREG(info.st_mode):
            if info.st_nlink != 1:
                raise OSError("site source contains a hard-linked file")
            total += info.st_size
            if total > MAX_BYTES:
                raise OSError("site source exceeds the snapshot byte limit")
            if target is not None:
                copy_file(fd, target, info)
        elif stat.S_ISLNK(info.st_mode):
            link = os.readlink("", dir_fd=fd)
            if link.startswith("/"):
                raise OSError("site source symlink points outside the release")
            links[relative] = link
            digest.update(os.fsencode(link) + b"\0")
            if target is not None:
                target.symlink_to(link)
        else:
            raise OSError("site source contains a special file")
        if stamp(os.fstat(fd)) != before:
            raise OSError("site changed during snapshot")

    root = os.open(source, PATH_FLAGS | os.O_DIRECTORY)
    try:
        root_mount = mount_id(root)
        visit(root, "", Path(destination) if destination is not None else None, 0)
        validate_links(links, deadline)
        if stamp(os.stat(source, follow_symlinks=False)) != stamp(os.fstat(root)):
            raise OSError("site root changed during snapshot")
        return digest.hexdigest()
    finally:
        os.close(root)
