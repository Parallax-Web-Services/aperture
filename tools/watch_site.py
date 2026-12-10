"""Hot-reload one local tenant's code using two dedicated Aperture worker slots."""

import argparse
from contextlib import ExitStack, contextmanager
import ctypes
import fcntl
import json
import os
from pathlib import Path
import re
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import time

from site_source import scan


class Deferred(Exception):
    """An admitted request still owns the retiring slot."""


class Stopped(Exception):
    pass


def log(message):
    print(message, file=sys.stderr, flush=True)


@contextmanager
def slot_lock(directory, name):
    fd = os.open(directory / f".watch-{name}.lock", os.O_CLOEXEC | os.O_NOFOLLOW | os.O_RDWR | os.O_CREAT, 0o600)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid() or info.st_mode & 0o077:
            raise ValueError("worker watcher lock must be an operator-owned private file")
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield
    finally:
        os.close(fd)


class Slot:
    def __init__(self, options, name):
        self.options, self.name = options, name
        self.address = None
        self.process = self.release = self.version = None
        self.has_served = False
        status = self.control("status")
        self.address = status["address"]
        if options.runtime == "php":
            if not self.address.startswith("unix:/"):
                raise ValueError(f"{name} needs a local PHP-FPM socket")
            self.endpoint = Path(self.address.removeprefix("unix:"))
        else:
            host, port = self.address.rsplit(":", 1)
            if host != "127.0.0.1" or not 1 <= int(port) <= 65535:
                raise ValueError(f"{name} needs a 127.0.0.1 HTTP endpoint")
            self.endpoint = int(port)
        if status["active"] or status["routing"] not in ("excluded", "drained"):
            raise ValueError(f"worker {name} is already in use")
        self.check_vacant()

    def control(self, action, *args, timeout=4):
        command = [self.options.bin_dir / "aperture", "worker", action, self.name,
                   "--expect-site", self.options.site, "--timeout", str(timeout), *args]
        if self.address is not None:
            command.extend(["--expect-address", self.address])
        reply = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout + 3)
        if reply.returncode:
            raise RuntimeError((reply.stderr or reply.stdout).strip()[:512] or f"worker {action} failed")
        return json.loads(reply.stdout)

    def check_vacant(self):
        if isinstance(self.endpoint, Path):
            if os.path.lexists(self.endpoint):
                raise RuntimeError(f"socket for {self.name} already exists")
        else:
            with socket.socket() as probe:
                probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                probe.bind(("127.0.0.1", self.endpoint))

    def alive(self):
        return self.process is not None and self.process.poll() is None

    def stop(self):
        if self.process is not None:
            if self.alive():
                self.process.terminate()
            try:
                self.process.wait(timeout=4)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=4)
            self.process = None
        if self.release is not None:
            self.release.cleanup()
            self.release = None
        self.version, self.has_served = None, False

    def launch(self, version, scratch):
        self.check_vacant()
        cfg = self.options
        self.release = tempfile.TemporaryDirectory(dir=scratch, prefix=self.name + "-")
        tree = Path(self.release.name) / "app"
        try:
            if scan(cfg.source, tree) != version or scan(cfg.source) != version:
                raise OSError("site changed while staging")
            launcher = cfg.bin_dir / ("aperture-app" if cfg.runtime == "http" else f"aperture-{cfg.runtime}")
            if cfg.runtime == "http":
                args = [cfg.rootfs, "--app-dir", tree, "--port", str(self.endpoint), "--scratch-mib", str(cfg.scratch_mib)]
            elif cfg.runtime == "php":
                args = [tree, "--socket", str(self.endpoint)]
            else:
                args = [tree, "--port", str(self.endpoint)]
            if cfg.bwrap is not None:
                args.extend(["--bwrap", cfg.bwrap])
            # Linux single-threaded supervisor. Cover abrupt loss of this parent before
            # Bubblewrap or the PHP launcher takes ownership of its sandbox process tree.
            parent = os.getpid()
            prctl = ctypes.CDLL(None).prctl
            def parent_death():
                if prctl(1, signal.SIGTERM, 0, 0, 0) != 0 or os.getppid() != parent:
                    os._exit(125)
            self.process = subprocess.Popen([launcher, *args], stdin=subprocess.DEVNULL,
                                            stdout=sys.stderr, start_new_session=True, preexec_fn=parent_death)
            self.version = version
        except BaseException:
            self.stop()
            raise

    def admit(self):
        end = time.monotonic() + self.options.ready_timeout
        while self.alive() and time.monotonic() < end:
            if self.options.stopping():
                raise Stopped
            status = self.control("status")
            if status["routing"] in ("available", "saturated"):
                return
            if status["revision"] % 2:
                if status["active"]:
                    raise Deferred("waiting for the previous worker's admitted requests")
                try:
                    self.control("resume", "--revision", str(status["revision"]), timeout=1)
                except RuntimeError:
                    if self.control("status")["revision"] % 2:
                        raise
            else:
                time.sleep(.15)
        raise RuntimeError(f"{self.name} exited or did not become ready")

    def hold(self, *, allow_excluded=False):
        status = self.control("status")
        if status["revision"] % 2 == 0:
            try:
                flags = ["--allow-excluded"] if allow_excluded else []
                status = self.control("drain", "--revision", str(status["revision"]), *flags, timeout=1)
            except RuntimeError:
                # A CLI timeout can follow a committed admission change.
                status = self.control("status")
                if status["revision"] % 2 == 0:
                    raise
        return status


def watch(cfg):
    if len(set(cfg.workers)) != 2 or not all(re.fullmatch(r"[A-Za-z0-9_-]{1,64}", n) for n in cfg.workers):
        raise ValueError("choose two distinct configured worker names")
    if not os.environ.get("APERTURE_WORKER_CONTROL_DIR"):
        raise ValueError("set APERTURE_WORKER_CONTROL_DIR to the gateway's private directory")
    control = Path(os.environ["APERTURE_WORKER_CONTROL_DIR"])
    info = control.lstat()
    if not control.is_absolute() or not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid() or info.st_mode & 0o077:
        raise ValueError("use an absolute operator-owned private worker control directory")
    if cfg.source == Path("/") or not cfg.source.is_dir() or cfg.source.is_symlink():
        raise ValueError("choose a site directory as the source")
    source = cfg.source.resolve(strict=True)
    if source == Path("/"):
        raise ValueError("choose a site directory as the source")
    if cfg.runtime == "http" and cfg.rootfs is None:
        raise ValueError("--rootfs is required for the HTTP runtime")
    if cfg.runtime != "http" and (cfg.rootfs is not None or cfg.scratch_mib != 32):
        raise ValueError("rootfs and configurable scratch apply to the HTTP runtime")
    if not 1 <= cfg.scratch_mib <= 1024 or not 1 <= cfg.ready_timeout <= 120:
        raise ValueError("scratch must be 1–1024 MiB and readiness timeout 1–120 seconds")
    stopping = undo = False
    def stop(_signal, _frame):
        nonlocal stopping
        stopping = True
    def rollback(_signal, _frame):
        nonlocal undo
        undo = True
    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    signal.signal(signal.SIGUSR1, rollback)
    cfg.stopping = lambda: stopping
    with ExitStack() as cleanup:
        for name in sorted(cfg.workers):
            cleanup.enter_context(slot_lock(control, name))
        scratch = Path(cleanup.enter_context(tempfile.TemporaryDirectory(prefix="aperture-site-")))
        trusted_paths = [scratch, control, cfg.bin_dir, cfg.bin_dir / "aperture",
                         cfg.bin_dir / ("aperture-app" if cfg.runtime == "http" else f"aperture-{cfg.runtime}")]
        if cfg.bwrap is not None:
            cfg.bwrap = cfg.bwrap.resolve(strict=True)
            trusted_paths.append(cfg.bwrap)
        if cfg.rootfs is not None:
            cfg.rootfs = cfg.rootfs.resolve(strict=True)
            trusted_paths.append(cfg.rootfs)
            if source.is_relative_to(cfg.rootfs) and not source.is_relative_to(cfg.rootfs / "app"):
                raise ValueError("within the runtime, only its /app subtree may be the editable source")
        if any(path.resolve().is_relative_to(source) for path in trusted_paths):
            raise ValueError("keep the runtime, launchers, snapshots and control state outside the editable source")
        if any(source.is_relative_to(path.resolve()) for path in (control, cfg.bin_dir)):
            raise ValueError("keep editable code outside the gateway binary and control directories")
        # Editors may replace the source directory on save. Resolve its name only inside
        # the parent the operator selected, even if an ancestor is subsequently renamed.
        parent_fd = os.open(source.parent, os.O_PATH | os.O_DIRECTORY | os.O_CLOEXEC)
        cleanup.callback(os.close, parent_fd)
        cfg.source = Path(f"/proc/self/fd/{parent_fd}") / source.name
        slots = [Slot(cfg, name) for name in cfg.workers]
        for slot in slots:
            cleanup.callback(slot.stop)
        live = None
        suppressed = previous_error = None
        while not stopping:
            standby = slots[0] if live is not slots[0] else slots[1]
            try:
                # Restore a still-warm working sandbox independently of the state of the source tree.
                recovering = live is not None and not live.alive()
                if undo or (recovering and standby.has_served and standby.alive()):
                    if not standby.has_served or not standby.alive():
                        undo = False
                        raise RuntimeError("no previous ready release available")
                    standby.admit()
                    live.hold()
                    suppressed = live.version
                    live = standby
                    undo = False
                    log(f"Site {cfg.site} restored release {live.version[:12]} on {live.name}")
                else:
                    version = scan(cfg.source)
                    if live is None or recovering or (version != live.version and version != suppressed):
                        if standby.version != version or not standby.alive():
                            # Close the gate even on a cold start. Resume must observe a fresh
                            # probe of this process before the gateway sends it a request.
                            if standby.hold(allow_excluded=True)["active"]:
                                raise Deferred("retiring requests still active")
                            standby.stop()
                            standby.launch(version, scratch)
                        try:
                            standby.admit()
                        except (OSError, RuntimeError, subprocess.SubprocessError):
                            if not standby.alive() or not standby.hold(allow_excluded=True)["active"]:
                                standby.stop()
                            raise
                        if live is not None:
                            live.hold()
                        live = standby
                        live.has_served = True
                        suppressed = None
                        log(f"Site {cfg.site} serving release {version[:12]} on {live.name}")
                    elif version == live.version:
                        suppressed = None
                previous_error = None
            except Deferred:
                pass
            except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
                message = str(error)
                if message != previous_error:
                    log(f"Site {cfg.site} reload pending. {message}")
                    previous_error = message
            time.sleep(1 if previous_error is None else 2)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--site", required=True)
    parser.add_argument("--workers", nargs=2, required=True, metavar=("FIRST", "SECOND"))
    parser.add_argument("--runtime", choices=("http", "php", "static"), required=True)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--rootfs", type=Path, help="prepared Linux HTTP runtime with /app mountpoint")
    parser.add_argument("--bin-dir", type=Path, default=Path(__file__).resolve().parents[1] / "target/debug")
    parser.add_argument("--bwrap", type=Path, help="trusted Bubblewrap executable")
    parser.add_argument("--scratch-mib", type=int, default=32)
    parser.add_argument("--ready-timeout", type=int, default=30)
    cfg = parser.parse_args()
    try:
        watch(cfg)
    except Stopped:
        return
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
