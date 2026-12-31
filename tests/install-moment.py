#!/usr/bin/env python3
"""Installs this product over a slow link and checks that it takes less than 15 seconds.

    python3 -IB tests/install-moment.py                     stand-in programs, as big as the budget
    python3 -IB tests/install-moment.py --bins DIR          the real programs, and the card they show
                                        --home SCRIPT       runs SCRIPT with the home folder of the card
                                                            as its argument, to fill it

A web server on this computer sends the release at --mbit with --rtt milliseconds of delay. It signs
with a key made for this run, and a copy of install.sh trusts only that key. Everything happens in a
temporary folder. The cases run side by side, each with a link of its own.

With --bins it also walks through the guided setup that Enter on the card opens, and through
`helmroom setup` by hand: with only Enter, with Esc at every step, with single keys, in a window too
small for the views, without colour, and without a terminal.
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
import ssl
import struct
import subprocess
import sys
import tarfile
import tempfile
import termios
import threading
import time
import zlib

REPO = Path(__file__).resolve().parents[1]
INSTALLER = REPO / "install/install.sh"
LIMIT = 15.0
# why: a release whose download is bigger than this can miss the limit on a link of 10 Mbit/s
BUDGET = 12_000_000
# why: a card may ask for something before it is complete, and an installer may ask a question after it, which this one does not
CARD_ASKS = {"helmroom": ("Name your Captain", b"Ada\r")}
INSTALLER_ASKS = {}
FAREWELL = "anytime to launch your command room."
# why: the setup ends on the commands for the day after, whichever way a person leaves it
TOMORROW = ("Tomorrow", " open ", " setup ", " update ")
# why: the setup asks the daemon at this address whether it runs, and no test may ask a Helmroom that is in use on this computer
NOBODY = "http://127.0.0.1:1"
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


class Daemon(http.server.ThreadingHTTPServer):
    """Stands in for a running daemon on a free port of this computer: it answers every question as healthy."""

    daemon_threads = True

    def __init__(self, version):
        self.body = json.dumps({"ok": True, "version": version}).encode()
        super().__init__(("127.0.0.1", 0), Healthy)
        threading.Thread(target=self.serve_forever, daemon=True).start()
        self.url = "http://127.0.0.1:%d" % self.server_port


class Healthy(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(self.server.body)))
        self.end_headers()
        self.wfile.write(self.server.body)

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


def make_release(work, slug, names, bins, kinds, version="v9.9.9"):
    """A signed release with `bins`, or with stand-ins that fill the budget."""
    folder = work / ("release-" + "-".join(kinds))
    (folder / version).mkdir(parents=True)
    target = MACHINES["%s:%s" % (platform.system(), platform.machine())]
    files = {}
    for name in names:
        if bins:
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


def new_home(work, path=None):
    home = Path(tempfile.mkdtemp(prefix="home-", dir=work))
    return home, {"HOME": str(home), "PATH": path or "/usr/local/bin:/usr/bin:/bin", "LANG": "C.UTF-8",
                  "TERM": "xterm-256color", "COLORTERM": "truecolor", "SHELL": "/bin/sh",
                  "CURL_CA_BUNDLE": str(work / "ca.pem")}


class Terminal:
    """Runs a command in a terminal of its own and keeps when each piece of output came."""

    def __init__(self, command, env, size=(24, 80)):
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

    def until_new(self, what, begin, limit=30.0):
        """Like `until`, for output that came after `begin` bytes."""
        while time.monotonic() - self.began < limit:
            is_open = self.read()
            if what in seen(self.got[begin:]):
                return
            if not is_open:
                break
        check(False, "the terminal never showed %r again" % what, seen(self.got[begin:]))

    def press(self, keys):
        os.write(self.fd, keys)

    def end(self, limit=30.0):
        while time.monotonic() - self.began < limit and self.read():
            pass
        is_echoing = termios.tcgetattr(self.fd)[3] == self.before[3]
        code = os.waitstatus_to_exitcode(os.waitpid(self.pid, 0)[1])
        return code, is_echoing


def seen(raw):
    text = re.sub(rb"\x1b\][^\x07]*\x07|\x1b\[[0-9;?]*[A-Za-z]", b"", raw)
    return text.decode("utf-8", "replace")


def check_png(path):
    data = path.read_bytes()
    check(data[:8] == b"\x89PNG\r\n\x1a\n", "the card is a PNG")
    at, body = 8, b""
    while at < len(data):
        size, kind = struct.unpack(">I4s", data[at:at + 8])
        part = data[at + 8:at + 8 + size]
        check(struct.unpack(">I", data[at + 8 + size:at + 12 + size])[0] == zlib.crc32(kind + part), "PNG checksum")
        if kind == b"IHDR":
            check(struct.unpack(">II", part[:8]) == (1200, 630), "the card is 1200 by 630")
        body += part if kind == b"IDAT" else b""
        at += 12 + size
    check(len(zlib.decompress(body)) == 630 * 3601, "the card has every row")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--bins", help="folder with the real programs")
    parser.add_argument("--home", help="Python script that fills the home folder of the card")
    parser.add_argument("--mbit", type=float, default=10)
    parser.add_argument("--rtt", type=float, default=80)
    args = parser.parse_args()
    slug, text = product()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        make_key(work)
        version = version_of(Path(args.bins).resolve() / slug) if args.bins else "v9.9.9"
        both = make_release(work, slug, programs(), args.bins, ["gz", "xz"], version)
        old = make_release(work, slug, programs(), args.bins, ["gz"], version)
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

        def plain(folder, name):
            """A pipe or a CI job: same installer, no terminal, nothing asked."""
            server = link(folder)
            home, env = new_home(work)
            began = time.monotonic()
            run = subprocess.run(["sh", installer_for(work, server, text, slug), "--no-run-demo"], env=env,
                                 stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
            took = time.monotonic() - began
            check(run.returncode == 0, "%s: exit %d" % (name, run.returncode), run.stdout + run.stderr)
            check((home / ".local/bin" / slug).is_file(), name + ": nothing was installed")
            check("\x1b" not in run.stdout, name + ": plain text has control codes", run.stdout)
            check(took < LIMIT, "%s: %.1f s" % (name, took))
            check(server.connections <= 2, "%s: %d connections" % (name, server.connections))
            return "%-34s %5.1f s, %d connections" % (name, took, server.connections)

        def forged():
            folder = work / "forged"
            shutil.copytree(both, folder)
            for archive in folder.glob("v*/*.tar.*"):
                data = bytearray(archive.read_bytes())
                data[-20] ^= 1
                archive.write_bytes(data)
            home, env = new_home(work)
            run = subprocess.run(["sh", installer_for(work, link(folder, 200, 1), text, slug)], env=env,
                                 stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
            check(run.returncode != 0 and "mismatch" in run.stderr, "a changed archive was accepted", run.stderr)
            check(not (home / ".local/bin" / slug).exists(), "a changed archive was installed")
            return "%-34s refused" % "changed archive"

        def card():
            """A person at a terminal of the usual size sees the card and saves it as a picture."""
            home, env = new_home(work)
            (home / "Pictures").mkdir()
            if args.home:
                subprocess.run([sys.executable, "-IB", args.home, home], check=True)
            screen = Terminal(["sh", str(installer_for(work, link(both), text, slug))], env)
            ready = screen.until("installed in ")
            if slug in CARD_ASKS:
                question, answer = CARD_ASKS[slug]
                screen.until(question)
                screen.press(answer)
            shown = screen.until("save image")
            check(shown < LIMIT, "the card came after %.1f s" % shown)
            screen.press(b"s")
            screen.until("Saved ")
            begin = len(screen.got)
            screen.press(b"c")
            screen.until("Copied")
            screen.press(b"q")
            code, is_echoing = leave(screen)
            check(code == 0, "the installer ended with %d" % code, seen(screen.got))
            check(is_echoing, "the terminal was left without echo")
            check(b"\x1b[?25h" in screen.got.rsplit(b"\x1b[?25l", 1)[1], "the cursor stayed hidden")
            check("Powered by AgentOSS" in seen(screen.got[begin:]), "the copied text names AgentOSS")
            check_png(home / "Pictures" / (slug + "-card.png"))
            return "%-34s installed %.1f s, card %.1f s" % ("a person at a terminal", ready, shown)

        def leave(screen):
            if slug in INSTALLER_ASKS:
                question, answer = INSTALLER_ASKS[slug]
                screen.until(question)
                screen.press(answer)
            return screen.end()

        def interrupted():
            home, env = new_home(work)
            screen = Terminal(["sh", str(installer_for(work, link(both), text, slug))], env)
            screen.until("installed in ")
            screen.press(b"\x03")
            code, is_echoing = leave(screen)
            check(code == 0 and is_echoing, "Ctrl+C on the card: exit %d" % code, seen(screen.got))
            return "%-34s terminal is whole" % "Ctrl+C on the card"

        def whole(screen, name):
            """The setup is over: it named the commands for tomorrow, said goodbye, ended well and gave the terminal back."""
            screen.until(FAREWELL)
            code, is_echoing = screen.end()
            check(code == 0, "%s: the setup ended with %d" % (name, code), seen(screen.got))
            check(is_echoing, name + ": the terminal was left without echo")
            ending = seen(screen.got).rsplit(TOMORROW[0], 1)[-1]
            check(TOMORROW[0] in seen(screen.got) and all(word in ending for word in TOMORROW[1:]),
                  name + ": the setup did not end on the commands for tomorrow", seen(screen.got))
            if b"\x1b[?25l" in screen.got:
                check(b"\x1b[?25h" in screen.got.rsplit(b"\x1b[?25l", 1)[1], name + ": the cursor stayed hidden")

        def setup_after_card():
            """Enter on the card opens the guided setup in the same terminal."""
            home, env = new_home(work)
            env["HELMROOM_URL"] = NOBODY
            screen = Terminal(["sh", str(installer_for(work, link(both), text, slug))], env)
            screen.until("installed in ")
            question, answer = CARD_ASKS[slug]
            screen.until(question)
            screen.press(answer)
            screen.until("save image")
            begin = len(screen.got)
            screen.press(b"\r")
            # why: which tools are found depends on the computer that runs the test, so only what holds everywhere is waited for
            for shown in ("%s setup" % slug, "is installed.", "AI coding tools on this computer",
                          "add ~/.local/bin to your PATH"):
                screen.until_new(shown, begin)
            screen.press(b"\r")
            screen.until_new("What next?", begin)
            screen.until_new("%s demo --once" % slug, begin)
            screen.press(b"4")
            screen.until_new("Everyday commands", begin)
            screen.until_new("%s captain create" % slug, begin)
            screen.press(b"q")
            whole(screen, "setup after the card")
            check("Run '~/.local/bin/%s open'" % slug in seen(screen.got[begin:]),
                  "the farewell names a command that runs before PATH is set", seen(screen.got[begin:]))
            return "%-34s ready check, launcher, cheat sheet" % "Enter on the card"

        def setup_by_hand(name, keys, size=(24, 80), url=NOBODY, path=None, **more):
            """`setup` typed by hand. `keys` are pairs of what to wait for and what to press then."""
            home, env = new_home(work, path)
            env.update(more)
            screen = Terminal([str(Path(args.bins).resolve() / slug), "--url", url, "setup"], env, size)
            begin = 0
            for shown, pressed in keys:
                screen.until_new(shown, begin)
                if pressed:
                    # why: what a key brings must be new, so the next wait looks only at what comes after it
                    begin = len(screen.got)
                    screen.press(pressed)
            whole(screen, name)
            return screen

        def setup_keys():
            setup_by_hand("setup with single keys", [
                ("AI coding tools on this computer", b"\x1b[C"), ("What next?", b"\x1b[B\x1b[B"),
                ("\u25b8 3  Run a health check", b"\r"),
                ("helmroomd is not running at " + NOBODY, b""), ("Press a key", b" "),
                ("\u25b8 3  Run a health check", b"\t"), ("Everyday commands", b"q")])
            return "%-34s arrows, Enter, Tab and q" % "setup by hand"

        def setup_enter_only():
            """Enter alone takes the first choice at every step: the ready check, then Helmroom is opened, then the result."""
            daemon = Daemon(version[1:])
            running = "%s is running at %s" % (version, daemon.url)
            # why: with no screen to open a window on, and no program in PATH that opens one, `open` shows nothing on the computer that runs the tests
            nothing = tempfile.mkdtemp(prefix="path-", dir=work)
            views = setup_by_hand("setup with only Enter", [
                ("AI coding tools on this computer", b"\r"), ("What next?", b"\r"),
                (" open\r\n", b""), ("Helmroom " + running, b""), ("helmroomd " + running[1:], b"")],
                url=daemon.url, path=nothing)
            check("Press a key" not in seen(views.got), "Enter alone was asked for more than Enter", seen(views.got))
            lines = setup_by_hand("setup with only Enter, in a small window", [
                ("Enter alone is 1", b"\n"), ("Helmroom " + running, b""), ("helmroomd " + running[1:], b"")],
                size=(18, 60), url=daemon.url, path=nothing)
            check(b"\x1b" not in lines.got, "a window too small for the views gets no control codes", seen(lines.got))
            daemon.shutdown()
            return "%-34s ready check, Helmroom open, result" % "setup with only Enter"

        def setup_esc():
            """Esc goes one step back from wherever it is pressed, starts nothing, and from the first view it leaves."""
            screen = setup_by_hand("setup with Esc at every step", [
                ("AI coding tools on this computer", b"\r"), ("What next?", b"4"),
                ("Everyday commands", b"\x1b"), ("\u25b8 4  Show the CLI cheat sheet", b"3"),
                ("helmroomd is not running at " + NOBODY, b""), ("Press a key", b"\x1b"),
                ("\u25b8 3  Run a health check", b"\x1b"), ("AI coding tools on this computer", b"\x1b")])
            check("$ " not in seen(screen.got), "Esc started a command", seen(screen.got))
            # why: where whole lines are read, Esc arrives with the Enter after it, and it goes back to the list
            lines = setup_by_hand("setup with Esc in a small window", [
                ("Type 1, 2, 3 or 4 and Enter", b"\x1b\n"), ("What next?", b"\x1b\n"), ("What next?", b"q\n")],
                size=(18, 60))
            check("$ " not in seen(lines.got), "Esc started a command", seen(lines.got))
            return "%-34s back a view each time, then out" % "setup with Esc at every step"

        def setup_small():
            screen = setup_by_hand("setup in a small window", [
                ("Type 1, 2, 3 or 4 and Enter", b"4\n"), ("Everyday commands", b""),
                ("M is a Captain's id", b"3\n"), ("helmroomd is not running at", b"q\n")], size=(18, 60))
            check(b"\x1b" not in screen.got, "a window too small for the views gets no control codes", seen(screen.got))
            return "%-34s a numbered question, no control codes" % "setup in 60 by 18"

        def setup_plain():
            for more in ({"NO_COLOR": "1"}, {"TERM": "dumb"}, {"CI": "true"}):
                screen = setup_by_hand("setup with %s" % more, [], **more)
                check(b"\x1b" not in screen.got, "%s: control codes" % more, seen(screen.got))
                check("What next?" in seen(screen.got) and "Everyday commands" in seen(screen.got),
                      "%s: the guide is whole" % more, seen(screen.got))
            return "%-34s plain text, nothing asked" % "setup with NO_COLOR, dumb, CI"

        def setup_without_terminal():
            """A script or an agent: nothing to press keys in. The guide names the option, and the option goes all the way."""
            daemon = Daemon(version[1:])
            program = str(Path(args.bins).resolve() / slug)

            def unasked(url, *more):
                home, env = new_home(work, tempfile.mkdtemp(prefix="path-", dir=work))
                run = subprocess.run([program, "--url", url, "setup", *more], env=env, stdin=subprocess.DEVNULL,
                                     capture_output=True, text=True, timeout=60)
                check("\x1b" not in run.stdout + run.stderr, "setup %s: control codes" % (more,), run.stdout)
                return run

            guide = unasked(NOBODY)
            check(guide.returncode == 0 and guide.stdout.rstrip().endswith(FAREWELL), "the guide without a terminal", guide.stdout)
            check("setup --run open" in guide.stdout, "the guide names no option to start with", guide.stdout)
            opened = unasked(daemon.url, "--run", "open")
            check(opened.returncode == 0 and "is running at " + daemon.url in opened.stdout, "setup --run open", opened.stdout + opened.stderr)
            check(all(word in opened.stdout for word in TOMORROW) and opened.stdout.rstrip().endswith(FAREWELL),
                  "setup --run open did not end on the commands for tomorrow", opened.stdout)
            check("What next?" not in opened.stdout, "setup --run open asked a question", opened.stdout)
            refused = unasked(NOBODY, "--run", "doctor")
            check(refused.returncode == 1 and "hint: " in refused.stderr, "setup --run doctor with no daemon", refused.stdout + refused.stderr)
            daemon.shutdown()
            return "%-34s the guide, --run open, --run doctor" % "setup without a terminal"

        cases = [lambda: plain(both, "xz, %d KB" % (size["xz"] / 1000)),
                 lambda: plain(old, "gz only, %d KB" % (size["gz"] / 1000)), forged]
        if args.bins:
            cases += [card, interrupted, setup_after_card, setup_keys, setup_enter_only, setup_esc, setup_small,
                      setup_plain, setup_without_terminal]
        print("%s over %g Mbit/s with %g ms delay" % (slug, args.mbit, args.rtt))
        with concurrent.futures.ThreadPoolExecutor() as pool:
            for line in [pool.submit(case) for case in cases]:
                print("  ok  " + line.result())


if __name__ == "__main__":
    main()
