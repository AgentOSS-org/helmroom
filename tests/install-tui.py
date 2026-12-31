#!/usr/bin/env python3
"""Installs this product over a slow link and checks the setup that it opens.

    python3 -IB tests/install-tui.py                     stand-in programs, as big as the budget
    python3 -IB tests/install-tui.py --bins DIR          the real programs, and the setup they open

A web server on this computer sends the release at --mbit with --rtt milliseconds of delay. It signs
with a key made for this run, and a copy of install.sh trusts only that key. Every home folder is a
temporary one, and the cases run side by side, each with a link of its own.

The setup looks for a Helmroom at 127.0.0.1:7710. So that it never finds the one that is in use on this
computer, everything runs in a network of its own where Linux allows that, and nowhere else while
something listens on that port.
"""
import argparse
import concurrent.futures
import fcntl
import hashlib
import http.server
import json
import os
from pathlib import Path
import platform
import pty
import re
import select
import shutil
import signal
import socket
import ssl
import struct
import subprocess
import sys
import tarfile
import tempfile
import termios
import threading
import time

REPO = Path(__file__).resolve().parents[1]
INSTALLER = REPO / "install/install.sh"
LIMIT = 15.0
# why: a release whose download is bigger than this can miss the limit on a link of 10 Mbit/s
BUDGET = 12_000_000
PORT = 7710
REVIEW = "Set up · 1 of 2"
MACHINES = {
    "Linux:x86_64": "x86_64-unknown-linux-gnu",
    "Linux:aarch64": "aarch64-unknown-linux-gnu",
    "Darwin:arm64": "aarch64-apple-darwin",
    "Darwin:x86_64": "x86_64-apple-darwin",
}


def check(is_right, what, seen=""):
    if not is_right:
        raise SystemExit("FAIL: %s\n%s" % (what, seen[-3000:]))


class Link(http.server.ThreadingHTTPServer):
    """Sends files over TLS as slowly as asked."""

    daemon_threads = True

    def __init__(self, folder, cert, mbit, rtt):
        self.folder, self.rtt, self.rate = folder, rtt / 1000, mbit * 1e6 / 8
        self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.context.load_cert_chain(cert)
        self.lock, self.free_at, self.connections = threading.Lock(), 0.0, 0
        super().__init__(("127.0.0.1", 0), Answer)
        threading.Thread(target=self.serve_forever, daemon=True).start()
        self.url = "https://localhost:%d" % self.server_port

    def wait_for(self, size):
        with self.lock:
            now = time.monotonic()
            self.free_at = max(self.free_at, now) + size / self.rate
            wait = self.free_at - now
        time.sleep(max(0, wait))

    def handle_error(self, request, address):
        pass


class Answer(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def setup(self):
        # why: opening a connection costs one trip for TCP and one for TLS 1.3 before the first question
        time.sleep(2 * self.server.rtt)
        self.server.connections += 1
        self.request = self.server.context.wrap_socket(self.request, server_side=True)
        super().setup()

    def do_GET(self):
        time.sleep(self.server.rtt)
        path = self.server.folder / self.path.lstrip("/")
        if not path.is_file():
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Length", str(path.stat().st_size))
        self.end_headers()
        with path.open("rb") as source:
            while part := source.read(16384):
                self.server.wait_for(len(part))
                self.wfile.write(part)

    def log_message(self, *args):
        pass


class OldHelmroom(http.server.ThreadingHTTPServer):
    """Stands in for a Helmroom of an older version that still runs: it answers every question as healthy."""

    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Healthy)
        threading.Thread(target=self.serve_forever, daemon=True).start()
        self.url = "http://127.0.0.1:%d" % self.server_port


class Healthy(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps({"ok": True, "version": "0.0.1", "missions": [{"id": "m-1"}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def product():
    text = INSTALLER.read_text()
    found = re.search(r"https://get\.([a-z0-9-]+)\.dev", text)
    check(found, "install.sh names no https://get.<product>.dev")
    return found[1], text


def programs(repo=REPO):
    found = re.search(r"^linux_bins\s*=\s*\[(.*?)\]", (repo / "release.toml").read_text(), re.M | re.S)
    names = re.findall(r'"([^"]+)"', found[1]) if found else []
    check(names, "release.toml names no linux_bins")
    return names


def make_key(work):
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", work / "key"], check=True)
    subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
                    "-nodes", "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost",
                    "-keyout", work / "tls.key", "-out", work / "ca.pem"], check=True, capture_output=True)
    (work / "tls.pem").write_text((work / "tls.key").read_text() + (work / "ca.pem").read_text())


def sign(work, path):
    subprocess.run(["ssh-keygen", "-q", "-Y", "sign", "-f", work / "key", "-n", "agentoss-release", path],
                   check=True, capture_output=True)


def version_of(program):
    """What the program says about itself: `acme 1.2.3`."""
    said = subprocess.run([program, "--version"], capture_output=True, text=True, timeout=10).stdout
    found = re.search(r"\b\d+\.\d+\.\d+", said)
    check(found, "%s --version names no version" % program, said)
    return "v" + found[0]


def make_release(work, slug, names, bins, kinds, version="v9.9.9", commands=None):
    """A signed release with `bins`, with stand-ins that fill the budget, or with ones that only know `commands`."""
    folder = work / ("release-" + "-".join(kinds) + (commands or ""))
    (folder / version).mkdir(parents=True)
    target = MACHINES["%s:%s" % (platform.system(), platform.machine())]
    files = {}
    for name in names:
        if commands:
            files[name] = b'#!/bin/sh\ncase "$1" in %s) echo %s ;; *) exit 2 ;; esac\n' % (commands.encode(), version[1:].encode())
        elif bins:
            files[name] = (Path(bins) / name).read_bytes()
        else:
            files[name] = b"#!/bin/sh\necho %s %s\nexit 0\n" % (name.encode(), version[1:].encode()) + os.urandom(BUDGET // len(names) - 90_000)
    artifacts, sums = [], ""
    for kind in kinds:
        name = "%s-%s.tar.%s" % (slug, target, kind)
        with tarfile.open(folder / version / name, "w:" + kind) as tar:
            for member, data in files.items():
                info = tarfile.TarInfo(member)
                info.size, info.mode = len(data), 0o755
                with tempfile.TemporaryFile() as source:
                    source.write(data)
                    source.seek(0)
                    tar.addfile(info, source)
        data = (folder / version / name).read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        sums += "%s  %s\n" % (digest, name)
        artifacts.append({"bytes": len(data), "name": name, "path": version + "/" + name, "sha256": digest})
    (folder / version / "SHA256SUMS").write_text(sums)
    index = {"schema": 1, "slug": slug, "domain": slug + ".dev", "download_host": "get.%s.dev" % slug,
             "latest": version, "releases": [{"version": version, "artifacts": artifacts}]}
    (folder / "releases.json").write_text(json.dumps(index, indent=2))
    sign(work, folder / "releases.json")
    sign(work, folder / version / "SHA256SUMS")
    return folder


def installer_for(work, link, text, slug, trusts_test_key=True):
    """A copy of the installer that asks the link and, for a test release, trusts the test key."""
    text = text.replace('"https://get.%s.dev"' % slug, '"%s"' % link.url)
    text = text.replace('"get.%s.dev"' % slug, '"%s"' % link.url.split("//")[1])
    if trusts_test_key:
        key = " ".join((work / "key.pub").read_text().split()[:2])
        signer = "ALLOWED_SIGNERS_CONTENT='release@agentoss.org namespaces=\"agentoss-release\" %s'" % key
        text, n = re.subn(r"^ALLOWED_SIGNERS_CONTENT='[^']*'$", lambda _: signer, text, flags=re.M)
        check(n == 1, "the installer names its signers once")
    path = work / ("install-%d.sh" % link.server_port)
    path.write_text(text)
    return path


def new_home(work):
    home = Path(tempfile.mkdtemp(prefix="home-", dir=work))
    return home, {"HOME": str(home), "PATH": "/usr/local/bin:/usr/bin:/bin", "LANG": "C.UTF-8",
                  "TERM": "xterm-256color", "COLORTERM": "truecolor", "SHELL": "/bin/sh",
                  "CURL_CA_BUNDLE": str(work / "ca.pem")}


class Terminal:
    """Runs a command in a terminal of its own and keeps when each piece of output came."""

    def __init__(self, command, env, size=(19, 160)):
        self.began, self.got, self.pieces = time.monotonic(), b"", []
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            # why: the program must not look at the size before it is set
            os.read(0, 1)
            os.execvpe(command[0], command, env)
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", *size, 0, 0))
        self.before = termios.tcgetattr(self.fd)
        os.write(self.fd, b"\n")

    def read(self, wait=0.05):
        if not select.select([self.fd], [], [], wait)[0]:
            return True
        try:
            piece = os.read(self.fd, 65536)
        except OSError:
            return False
        self.got += piece
        self.pieces.append((time.monotonic() - self.began, piece))
        return bool(piece)

    def until(self, what, limit=30.0):
        """Seconds until the terminal shows `what`, whatever cursor moves are in between."""
        while time.monotonic() - self.began < limit:
            is_open = self.read()
            if what in seen(self.got):
                return time.monotonic() - self.began
            if not is_open:
                break
        check(False, "the terminal never showed %r" % what, seen(self.got))

    def settle(self, quiet=0.4):
        """Reads until nothing new came for a moment."""
        count = -1
        while len(self.got) != count:
            count = len(self.got)
            self.read(quiet)

    def resize(self, *size):
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", *size, 0, 0))
        self.settle()

    def press(self, keys):
        os.write(self.fd, keys)

    def end(self, limit=30.0):
        """What the program ended with, and whether the terminal is as it was."""
        until = time.monotonic() + limit
        while time.monotonic() < until and self.read():
            pass
        is_whole = termios.tcgetattr(self.fd)[:4] == self.before[:4]
        return os.waitstatus_to_exitcode(os.waitpid(self.pid, 0)[1]), is_whole


def seen(raw):
    text = re.sub(rb"\x1b\][^\x07]*\x07|\x1b\[[0-9;?]*[A-Za-z]", b"", raw)
    return text.decode("utf-8", "replace")


def frame(raw, rows):
    """The rows of what was drawn last."""
    last = raw.rsplit(b"\x1b[?2026h", 1)[-1].split(b"\x1b[?2026l")[0]
    shown = [""] * rows
    for row, text in re.findall(rb"\x1b\[(\d+);1H((?:[^\x1b]|\x1b\[[0-9;]*m)*)", last):
        check(int(row) <= rows, "a row outside of the window")
        shown[int(row) - 1] = seen(text)
    return shown


def files_in(folder):
    return sorted(str(path.relative_to(folder)) for path in folder.rglob("*"))


def use_own_network():
    """Starts this program again in a network of its own, or makes sure that nothing answers where the setup looks."""
    if os.environ.get("HELMROOM_OWN_NETWORK") != "1":
        ids = "--map-user=%d --map-group=%d" % (os.getuid(), os.getgid())
        inside = 'ip link set lo up && exec unshare -U %s "$@"' % ids
        wrap = ["unshare", "-rn", "sh", "-c", inside, "sh"]
        try:
            can = subprocess.run([*wrap, "true"], capture_output=True, timeout=20).returncode == 0
        except (OSError, subprocess.TimeoutExpired):
            can = False
        if can:
            env = {**os.environ, "HELMROOM_OWN_NETWORK": "1"}
            os.execvpe(wrap[0], [*wrap, sys.executable, "-IB", str(Path(__file__).resolve()), *sys.argv[1:]], env)
    with socket.socket() as probe:
        probe.settimeout(1)
        check(probe.connect_ex(("127.0.0.1", PORT)) != 0,
              "something listens on port %d of this computer. Stop it first, so that this test cannot reach it" % PORT)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--bins", help="folder with the real programs")
    parser.add_argument("--mbit", type=float, default=10)
    parser.add_argument("--rtt", type=float, default=80)
    args = parser.parse_args()
    use_own_network()
    slug, text = product()
    # why: the limit is a promise for a link of 10 Mbit/s, and a slower run only says how long it takes
    limit = LIMIT if args.mbit >= 10 else 60.0
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        make_key(work)
        version = version_of(Path(args.bins).resolve() / slug) if args.bins else "v9.9.9"
        both = make_release(work, slug, programs(), args.bins, ["gz", "xz"], version)
        old = make_release(work, slug, programs(), args.bins, ["gz"], version)
        first = make_release(work, slug, programs(), None, ["gz"], version, commands="--version")
        size = {kind: next(both.glob("v*/*.tar." + kind)).stat().st_size for kind in ("gz", "xz")}
        check(max(size.values()) <= BUDGET, "the download is %d bytes, over the budget of %d" % (max(size.values()), BUDGET))

        def link(folder, mbit=args.mbit, rtt=args.rtt):
            """A web server with a list of releases that names it, because an installer may check that."""
            server = Link(Path(tempfile.mkdtemp(prefix="www-", dir=work)), work / "tls.pem", mbit, rtt)
            (server.folder / version).symlink_to(folder / version)
            index = json.loads((folder / "releases.json").read_text())
            index["download_host"] = server.url.split("//")[1]
            (server.folder / "releases.json").write_text(json.dumps(index, indent=2))
            sign(work, server.folder / "releases.json")
            return server

        def installer(folder, *link_speed):
            return ["sh", str(installer_for(work, link(folder, *link_speed), text, slug))]

        def plain(name, folder=both, arguments=(), in_terminal=True, **extra):
            """A pipe, a CI job or a plain terminal: the same installer, with nothing drawn and nothing asked."""
            server = link(folder)
            home, env = new_home(work)
            env.update(extra)
            command = ["sh", str(installer_for(work, server, text, slug)), *arguments]
            began = time.monotonic()
            if in_terminal:
                screen = Terminal(command, env)
                code, is_whole = screen.end(60)
                check(is_whole, name + ": the terminal was left in another mode")
                said = screen.got.decode()
            else:
                run = subprocess.run(command, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                                     timeout=60)
                code, said = run.returncode, run.stdout + run.stderr
            took = time.monotonic() - began
            check(code == 0, "%s: exit %d" % (name, code), said)
            check((home / ".local/bin" / slug).is_file(), name + ": nothing was installed")
            check("\x1b" not in said, name + ": plain text has control codes", repr(said))
            check("%s setup" % slug in said and "%s open" % slug in said, name + ": it does not say what comes next", said)
            check(took < limit, "%s: %.1f s" % (name, took))
            check(server.connections <= 2, "%s: %d connections" % (name, server.connections))
            return "%-34s %5.1f s, %d connections, plain text" % (name, took, server.connections)

        def forged():
            folder = work / "forged"
            shutil.copytree(both, folder)
            for archive in folder.glob("v*/*.tar.*"):
                data = bytearray(archive.read_bytes())
                data[-20] ^= 1
                archive.write_bytes(data)
            home, env = new_home(work)
            run = subprocess.run(installer(folder, 200, 1), env=env, stdin=subprocess.DEVNULL, capture_output=True,
                                 text=True, timeout=60)
            check(run.returncode != 0 and "mismatch" in run.stderr, "a changed archive was accepted", run.stderr)
            check(not (home / ".local/bin" / slug).exists(), "a changed archive was installed")
            return "%-34s refused" % "changed archive"

        def broken():
            """Programs that cannot run on this computer leave the ones from before alone."""
            folder = make_release(work, slug, programs(), None, ["gz"], version, commands="nothing")
            home, env = new_home(work)
            before = home / ".local/bin" / slug
            before.parent.mkdir(parents=True)
            before.write_text("the one from before")
            run = subprocess.run(installer(folder, 200, 1), env=env, stdin=subprocess.DEVNULL, capture_output=True,
                                 text=True, timeout=60)
            check(run.returncode == 1 and "does not run on this computer" in run.stderr, "programs that cannot run", run.stderr)
            check(before.read_text() == "the one from before" and files_in(before.parent) == [slug],
                  "programs that cannot run were installed", str(files_in(before.parent)))
            return "%-34s the older version stays" % "programs that cannot run"

        def before_setup():
            """--version can bring a release from before the guided setup."""
            home, env = new_home(work)
            screen = Terminal(installer(first, 200, 1), env)
            code, is_whole = screen.end()
            said = seen(screen.got)
            check(code == 0 and is_whole and "✓ installed" in said, "a release without a setup: exit %d" % code, said)
            check("%s open" % slug in said and "%s setup" % slug not in said, "a release without a setup", said)
            return "%-34s installed, and says how to open it" % "a release without a setup"

        def update(name, wanted, **extra):
            """A person who has an older version is never sent through the setup."""
            home, env = new_home(work)
            env.update(extra)
            (home / ".local/bin").mkdir(parents=True)
            (home / ".local/bin" / slug).write_text("#!/bin/sh\n")
            screen = Terminal(installer(both, 200, 1), env)
            code, is_whole = screen.end()
            said = seen(screen.got)
            check(code == 0 and is_whole, "an update: exit %d" % code, said)
            check("✓ updated" in said and wanted in said, "%s: no %r" % (name, wanted), said)
            check(b"\x1b[?1049h" not in screen.got, "an update started the setup")
            return "%-34s updated, no setup" % name

        def person(name, window, leave):
            """The installer opens the setup by itself, and leaving the setup gives the terminal back and saves nothing."""
            home, env = new_home(work)
            screen = Terminal(installer(both), env, window)
            ready = screen.until("✓ installed ")
            shown = screen.until(REVIEW)
            check(shown < limit, "the setup came after %.1f s" % shown)
            for part in ("signed install from", "✓ downloaded", "✓ signature", "✓ checksum", "✓ installed"):
                check(part in seen(screen.got), "no '%s'" % part, seen(screen.got))
            screen.settle()
            here = files_in(home)
            begun = frame(screen.got, window[0])
            whole = "\n".join(begun)
            for part in (slug + " " + version[1:], "installed, signature verified", REVIEW, "Continue with these settings",
                         "Daemon address", "↵ select"):
                check(part in whole, "the review has no '%s'" % part, whole)
            check(all(len(row) <= window[1] for row in begun), "a row is too wide", whole)
            for _ in range(20):
                screen.press(b"\x1b[B")
            screen.settle()
            check(frame(screen.got, window[0]) == begun, "twenty arrow keys changed the review", "\n".join(frame(screen.got, window[0])))
            screen.resize(12, 50)
            check("needs 60×16" in "\n".join(frame(screen.got, 12)), "a small window says nothing", seen(screen.got))
            screen.resize(*window)
            check(frame(screen.got, window[0]) == begun, "the review did not come back", "\n".join(frame(screen.got, window[0])))
            expected = 0
            if leave is signal.SIGTERM:
                os.kill(screen.pid, leave)
                expected = 143
            else:
                screen.press(leave)
            code, is_whole = screen.end()
            check(code == expected, "the setup ended with %d" % code, seen(screen.got))
            check(is_whole, "the terminal was left in another mode")
            check(screen.got.count(b"\x1b[?1049h") == 1, "the alternate screen was not entered once")
            inside, after = screen.got.split(b"\x1b[?1049h")[1].rsplit(b"\x1b[?1049l", 1)
            check(b"\n" not in inside, "a frame has a line break")
            check(inside.endswith(b"\x1b[0m\x1b[?7h\x1b[?25h"), "colours, wrapping or the cursor stayed changed", repr(inside[-60:]))
            if expected == 0:
                check("%s setup" % slug in seen(after) and "export PATH=" in seen(after), "no way back", seen(after))
            check(files_in(home) == here, "something was saved", str(files_in(home)))
            return "%-34s installed %.1f s, setup %.1f s" % (name, ready, shown)

        def whole_way():
            """Enter saves the settings and starts the real daemon, and the end is a few lines."""
            home, env = new_home(work)
            try:
                screen = Terminal(installer(both, 200, 1), env)
                screen.until(REVIEW)
                screen.settle()
                screen.press(b"\r")
                screen.until("Helmroom ready")
                screen.settle()
                shown = "\n".join(frame(screen.got, 19))
                check("http://127.0.0.1:%d/mcp" % PORT in shown and "[x]" not in shown, "the second screen", shown)
                screen.press(b"\x1b[F")
                screen.press(b"\r")
                code, is_whole = screen.end()
                after = seen(screen.got.rsplit(b"\x1b[?1049l", 1)[1])
                lines = [line for line in after.splitlines() if line.strip()]
                check(code == 0 and is_whole, "the setup ended with %d" % code, after)
                check(len(lines) <= 6 and "Helmroom is set up" in lines[0], "the end is %d lines" % len(lines), after)
                config = home / ".config" / slug / "config.toml"
                check(config.stat().st_mode & 0o777 == 0o600, "the settings are readable for others")
                state = subprocess.run([home / ".local/bin" / slug, "status"], env=env, capture_output=True, text=True, timeout=60)
                check(state.returncode == 0 and "Helmroom is running at" in state.stdout, "status after the setup", state.stdout)
                return "%-34s set up and running, %d lines at the end" % ("Enter through the setup", len(lines))
            finally:
                subprocess.run(["pkill", "-TERM", "-f", str(home) + "/.*" + slug + "d"], check=False)

        cases = [lambda: plain("xz, %d KB" % (size["xz"] / 1000), in_terminal=False),
                 lambda: plain("gz only, %d KB" % (size["gz"] / 1000), old, in_terminal=False),
                 lambda: plain("CI=1 in a terminal", CI="1"),
                 lambda: plain("NO_COLOR=1 in a terminal", NO_COLOR="1"),
                 lambda: plain("TERM=dumb in a terminal", TERM="dumb"),
                 lambda: plain("--no-run-demo in a terminal", arguments=["--no-run-demo"]),
                 forged, lambda: before_setup() + "\n  ok  " + broken()]
        if args.bins:
            server = OldHelmroom()
            cases += [lambda: update("an update", "%s open" % slug),
                      lambda: update("an update while Helmroom runs", "%s restart" % slug, HELMROOM_URL=server.url),
                      lambda: person("setup in 160x19, Ctrl+C", (19, 160), b"\x03"),
                      lambda: person("setup in 90x28, Esc", (28, 90), b"\x1b"),
                      lambda: person("setup in 80x24, SIGTERM", (24, 80), signal.SIGTERM)]
        print("%s over %g Mbit/s with %g ms delay" % (slug, args.mbit, args.rtt))
        with concurrent.futures.ThreadPoolExecutor(len(cases)) as pool:
            for line in [pool.submit(case) for case in cases]:
                print("  ok  " + line.result())
        if args.bins:
            # why: it starts a daemon at the usual address, where the reviews above must find nothing
            print("  ok  " + whole_way())


if __name__ == "__main__":
    main()
