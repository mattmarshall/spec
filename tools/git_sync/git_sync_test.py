"""Runs the plugin-spec chart's git-sync loop against a server that wants a token.

The loop is started once and never restarted, because the bug it guards against
only shows across a token change: the token was read when the container started, so
a private clone stopped updating when that token expired.
"""

import base64
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

SCRIPT = Path(sys.argv.pop(1)).resolve()
TIMEOUT = 30


def git(*args, cwd):
    subprocess.run(
        ["git", "-c", "user.name=t", "-c", "user.email=t@example.com", *args],
        cwd=cwd, check=True, stdout=subprocess.DEVNULL,
    )


def git_server(repos: Path, accepted: dict):
    """A smart HTTP git server. accepted["token"] is the only password it takes."""

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            self.serve()

        def do_POST(self):
            self.serve()

        def serve(self):
            want = "Basic " + base64.b64encode(f"oauth2:{accepted['token']}".encode()).decode()
            if self.path.startswith("/private") and self.headers.get("Authorization") != want:
                self.send_response(401)
                self.send_header("WWW-Authenticate", 'Basic realm="git"')
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            path, _, query = self.path.partition("?")
            body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            out = subprocess.run(
                ["git", "http-backend"], input=body, stdout=subprocess.PIPE, check=True,
                env={
                    **os.environ,
                    "GIT_PROJECT_ROOT": str(repos),
                    "GIT_HTTP_EXPORT_ALL": "1",
                    "PATH_INFO": path,
                    "QUERY_STRING": query,
                    "REQUEST_METHOD": self.command,
                    "CONTENT_TYPE": self.headers.get("Content-Type", ""),
                    "CONTENT_LENGTH": str(len(body)),
                    "HTTP_CONTENT_ENCODING": self.headers.get("Content-Encoding", ""),
                    "GIT_PROTOCOL": self.headers.get("Git-Protocol", ""),
                },
            ).stdout
            head, _, payload = out.partition(b"\r\n\r\n")
            headers = [line.split(": ", 1) for line in head.decode().split("\r\n")]
            status = next((int(v.split()[0]) for k, v in headers if k == "Status"), 200)
            self.send_response(status)
            for k, v in headers:
                if k != "Status":
                    self.send_header(k, v)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class GitSyncTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        for var, value in {
            "HOME": str(self.tmp),
            "GIT_CONFIG_NOSYSTEM": "1",
            "no_proxy": "127.0.0.1",
            "NO_PROXY": "127.0.0.1",
        }.items():
            os.environ[var] = value

        self.repos = self.tmp / "repos"
        for name in ("private", "public"):
            (self.repos / name).mkdir(parents=True)
            git("init", "--quiet", cwd=self.repos / name)
            self.commit(name, "one")

        self.accepted = {"token": "first-token"}
        server = git_server(self.repos, self.accepted)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.url = f"http://127.0.0.1:{server.server_port}"

        self.token = self.tmp / "token"
        self.token.write_text("first-token")
        self.root = self.tmp / "estate"
        self.root.mkdir()
        self.log = self.tmp / "log"

    def commit(self, name, text):
        (self.repos / name / "f").write_text(text)
        git("add", "f", cwd=self.repos / name)
        git("commit", "--quiet", "-m", text, cwd=self.repos / name)

    def start(self, *repos):
        with self.log.open("wb") as log:
            loop = subprocess.Popen(
                ["sh", str(SCRIPT), str(self.root), "1", "0.2", *repos],
                stdout=log, stderr=log, start_new_session=True,
            )
        def stop():
            os.killpg(loop.pid, 15)
            loop.wait()
        self.addCleanup(stop)

    def wait_for(self, what, condition):
        deadline = time.monotonic() + TIMEOUT
        while time.monotonic() < deadline:
            if condition():
                return
            time.sleep(0.05)
        self.fail(f"timed out waiting for {what}; log:\n{self.log.read_text()}")

    def synced(self, name, text):
        f = self.root / name / "f"
        self.wait_for(f"{name} == {text}", lambda: f.exists() and f.read_text() == text)

    def test_a_replaced_token_is_picked_up_without_a_restart(self):
        self.start("private", f"{self.url}/private", str(self.token))
        self.synced("private", "one")

        # The old token expires. The clone must fall behind, and say so.
        self.accepted["token"] = "second-token"
        self.commit("private", "two")
        self.wait_for("a logged failure", lambda: "private did not update" in self.log.read_text())
        self.assertEqual((self.root / "private/f").read_text(), "one")

        self.token.write_text("second-token")
        self.synced("private", "two")

    def test_the_token_is_written_to_neither_the_clone_nor_the_log(self):
        self.start("private", f"{self.url}/private", str(self.token))
        self.synced("private", "one")
        self.accepted["token"] = "second-token"
        self.wait_for("a logged failure", lambda: "private did not update" in self.log.read_text())
        self.assertNotIn("first-token", self.log.read_text())
        for f in (self.root / "private/.git").rglob("*"):
            if f.is_file():
                self.assertNotIn(b"first-token", f.read_bytes(), f)

    def test_a_failing_repository_does_not_stop_the_next_one(self):
        self.token.write_text("wrong")
        self.start(
            "private", f"{self.url}/private", str(self.token),
            "public", f"{self.url}/public", "",
        )
        self.synced("public", "one")
        self.commit("public", "two")
        self.synced("public", "two")
        self.assertFalse((self.root / "private/f").exists())


if __name__ == "__main__":
    unittest.main()
