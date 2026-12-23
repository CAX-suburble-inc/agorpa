"""A private bus, a temporary profile, headless Chrome and agorpad. Nothing of the
real session, profile or data folder is used."""

import fcntl, http.server, json, os, pathlib, select, shutil, subprocess, tempfile, threading, time

ROOT = pathlib.Path(__file__).resolve().parents[2]
EXTENSION = ROOT / "chrome-helper"
MARK = "SECRETMARK"

FORM = f"""<title>{MARK} form</title>
<input id=field><input id=private autocomplete=off><textarea id=area></textarea>
<div id=rich contenteditable></div><script>window.draft = '';</script>"""
# Makes Chrome count the tab as playing audio. The test mutes the tab before calling
# play(), and the low gain is a second guard: nothing should be heard.
TONE = """<title>tone</title><script>function play() {
const c = new AudioContext(), o = c.createOscillator(), g = c.createGain();
g.gain.value = 0.01; o.connect(g).connect(c.destination); o.start(); }</script>"""


class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        host = self.headers["Host"].split(":")[0]
        body = FORM if "form" in host else TONE if "tone" in host else f"<title>{MARK} page</title>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(body.encode())

    def log_message(self, *args):
        pass


def wait_for(what, check, seconds=20):
    end = time.time() + seconds
    while time.time() < end:
        value = check()
        if value:
            return value
        time.sleep(0.25)
    raise AssertionError(f"timed out: {what}")


class Harness:
    def __init__(self):
        (ROOT / "target").mkdir(exist_ok=True)
        self.work = pathlib.Path(tempfile.mkdtemp(prefix="chrome-test-", dir=ROOT / "target"))
        self.started = []
        self.chrome = self.agorpad = None
        self.web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
        threading.Thread(target=self.web.serve_forever, daemon=True).start()
        config = f"--config-file={ROOT / 'tests/chrome/bus.conf'}"
        bus = self.spawn(["dbus-daemon", config, "--print-address", "--nofork"],
                         stdout=subprocess.PIPE, text=True)
        self.address = bus.stdout.readline().strip()
        (self.work / "runtime").mkdir(mode=0o700)
        self.env = dict(os.environ, DBUS_SESSION_BUS_ADDRESS=self.address,
                        XDG_RUNTIME_DIR=str(self.work / "runtime"),
                        XDG_DATA_HOME=str(self.work / "data"),
                        XDG_CONFIG_HOME=str(self.work / "config"),
                        XDG_CACHE_HOME=str(self.work / "cache"))
        # No window and no sound: the test Chrome cannot find your display or sound server.
        for name in ("DISPLAY", "WAYLAND_DISPLAY"):
            self.env.pop(name, None)
        self.env["PULSE_SERVER"] = "unix:/nonexistent"
        self.hosts = self.work / "profile" / "NativeMessagingHosts"

    def spawn(self, command, **options):
        process = subprocess.Popen(command, **options)
        self.started.append(process)
        return process

    def url(self, host, path=""):
        return f"http://{host}:{self.web.server_address[1]}/{path}"

    def start_agorpad(self, binary):
        self.agorpad = self.spawn([str(binary), "--service"], env=self.env,
                                  stderr=(self.work / "agorpad.err").open("a"))
        wait_for("agorpad answers", lambda: self.call("GetStatus") is not None, 60)

    def call(self, method, *args, interface="org.cax.Agorpa1"):
        """The reply's values, or None on an error."""
        done = subprocess.run(
            ["busctl", f"--address={self.address}", "--json=short", "call", "org.cax.Agorpa1",
             "/org/cax/Agorpa1", interface, method, *args], capture_output=True, text=True)
        if done.returncode:
            return None
        return json.loads(done.stdout).get("data", []) if done.stdout.strip() else []

    def install_host(self, binary):
        subprocess.run([ROOT / "packaging/install-chrome.sh", self.hosts, binary], check=True,
                       capture_output=True)

    def start_chrome(self, url, *flags):
        to_r, to_w = os.pipe()
        from_r, from_w = os.pipe()
        child_in = fcntl.fcntl(to_r, fcntl.F_DUPFD_CLOEXEC, 10)
        child_out = fcntl.fcntl(from_w, fcntl.F_DUPFD_CLOEXEC, 10)

        def wire():
            os.dup2(child_in, 3)
            os.dup2(child_out, 4)

        self.chrome = self.spawn(
            ["google-chrome", "--headless=new", f"--user-data-dir={self.work / 'profile'}",
             "--no-first-run", "--no-default-browser-check", "--password-store=basic",
             "--remote-debugging-pipe", "--enable-unsafe-extension-debugging",
             "--autoplay-policy=no-user-gesture-required",
             "--host-resolver-rules=MAP *.test 127.0.0.1", *flags, url],
            env=self.env, close_fds=False, preexec_fn=wire, stdout=subprocess.DEVNULL,
            stderr=(self.work / "chrome.err").open("a"))
        for fd in (to_r, from_w, child_in, child_out):
            os.close(fd)
        self.to_chrome, self.from_chrome, self.buffer, self.number = to_w, from_r, b"", 0

    def cdp(self, method, params=None, session=None):
        self.number += 1
        request = {"id": self.number, "method": method, "params": params or {}}
        if session:
            request["sessionId"] = session
        os.write(self.to_chrome, json.dumps(request).encode() + b"\0")
        end = time.time() + 30
        while time.time() < end:
            while b"\0" in self.buffer:
                raw, self.buffer = self.buffer.split(b"\0", 1)
                reply = json.loads(raw)
                if reply.get("id") == self.number:
                    assert "error" not in reply, f"{method}: {reply['error']}"
                    return reply["result"]
            if select.select([self.from_chrome], [], [], 1)[0]:
                chunk = os.read(self.from_chrome, 65536)
                assert chunk, f"{method}: Chrome closed the pipe"
                self.buffer += chunk
        raise AssertionError(f"{method}: no reply")

    def attach(self, kind, contains):
        def find():
            return next((t for t in self.cdp("Target.getTargets", {"filter": [{}]})["targetInfos"]
                         if t["type"] == kind and contains in t["url"]), None)
        target = wait_for(f"{kind} {contains}", find)
        return self.cdp("Target.attachToTarget",
                        {"targetId": target["targetId"], "flatten": True})["sessionId"]

    def evaluate(self, session, expression):
        result = self.cdp("Runtime.evaluate", {"expression": expression, "returnByValue": True,
                                               "awaitPromise": True}, session)
        assert "exceptionDetails" not in result, result
        return result["result"].get("value")

    def load(self, folder):
        return self.cdp("Extensions.loadUnpacked", {"path": str(folder)})["id"]

    def stop_chrome(self):
        if not self.chrome:
            return
        try:
            self.cdp("Browser.close")
        except (AssertionError, OSError):
            pass
        try:
            self.chrome.wait(20)
        except subprocess.TimeoutExpired:
            self.chrome.terminate()
            self.chrome.wait(20)
        os.close(self.to_chrome)
        os.close(self.from_chrome)
        self.chrome = None

    def close(self, keep=False):
        self.stop_chrome()
        for process in reversed(self.started):  # only what this run started
            if process.poll() is None:
                process.terminate()
                process.wait(20)
        self.web.shutdown()
        if keep:
            print("kept for a look:", self.work)
        else:
            shutil.rmtree(self.work, ignore_errors=True)
