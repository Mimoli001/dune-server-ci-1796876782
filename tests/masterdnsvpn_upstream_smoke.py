#!/usr/bin/env python3
"""Local two-user smoke test against pinned MasterDnsVPN binaries.

This validates the real DNS data path, process recovery and environment scrubbing.
It deliberately uses fake nftables counters and is not a public firewall/DNS test.
Set MASTERDNSVPN_TEST_SERVER_BINARY, MASTERDNSVPN_TEST_CLIENT_BINARY and
MASTERDNSVPN_TEST_UPSTREAM_DIR before running it.
"""

import http.server
import importlib.util
import os
from pathlib import Path
import re
import subprocess
import tempfile
import threading
import time
import uuid

ROOT = Path(__file__).parents[1]
UPSTREAM = Path(os.environ.get("MASTERDNSVPN_TEST_UPSTREAM_DIR", ""))
SERVER = Path(os.environ.get("MASTERDNSVPN_TEST_SERVER_BINARY", ""))
CLIENT = Path(os.environ.get("MASTERDNSVPN_TEST_CLIENT_BINARY", ""))
if not UPSTREAM.is_dir() or not SERVER.is_file() or not CLIENT.is_file():
    raise SystemExit(
        "set MASTERDNSVPN_TEST_UPSTREAM_DIR, MASTERDNSVPN_TEST_SERVER_BINARY "
        "and MASTERDNSVPN_TEST_CLIENT_BINARY to pinned build artifacts"
    )

SPEC = importlib.util.spec_from_file_location("masterdnsvpn_agent", ROOT / "deploy/masterdnsvpn/agent.py")
agent_module = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(agent_module)


class FakeNft:
    def ensure_user(self, _user_id, _port):
        pass

    def counters(self, _user_id):
        return 0, 0

    def reset_user(self, _user_id, _port):
        pass

    def delete_user(self, _user_id):
        pass


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"masterdnsvpn-current-agent-ok\n"
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        pass


def main():
    os.environ["MASTERDNSVPN_AGENT_SECRET"] = "local-smoke-placeholder-must-not-propagate"
    scratch_root = Path(os.environ.get("SMOKE_TMPDIR", "/tmp/opencode/dune-server"))
    scratch_root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="masterdnsvpn-smoke-", dir=scratch_root) as temporary:
        state = Path(temporary) / "state"
        state.mkdir()
        agent = agent_module.MasterAgent(state, SERVER.resolve(), FakeNft())
        user_ids = [str(uuid.uuid4()), str(uuid.uuid4())]
        httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        client = None
        try:
            for index, user_id in enumerate(user_ids):
                result = agent.sync(
                    user_id,
                    {
                        "key": chr(ord("a") + index) * 32,
                        "port": 23456 + index,
                        "domain": "d.mezd.ir",
                        "enabled": True,
                        "expires_at": int(time.time()) + 600,
                    },
                )
                assert result["enabled"]
                pid = int((state / user_id / "process.pid").read_text())
                child_environment = Path(f"/proc/{pid}/environ").read_bytes()
                assert b"MASTERDNSVPN_AGENT_SECRET" not in child_environment

            agent.stop(user_ids[0])
            agent.reconcile()
            assert agent.running(user_ids[0]) and agent.running(user_ids[1])

            client_dir = Path(temporary) / "client"
            client_dir.mkdir()
            config = (UPSTREAM / "client_config.toml.simple").read_text()
            replacements = {
                "DOMAINS": '["d.mezd.ir"]',
                "DATA_ENCRYPTION_METHOD": "5",
                "ENCRYPTION_KEY": '"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"',
                "LISTEN_PORT": "18000",
                "MICRO_BURST_TEST_ENABLED": "false",
                "INTERACTIVE_STATS_ENABLED": "false",
                "LOG_LEVEL": '"WARN"',
            }
            for name, value in replacements.items():
                config, count = re.subn(
                    rf"^{name} = .*$", f"{name} = {value}", config, count=1, flags=re.MULTILINE
                )
                assert count == 1, name
            (client_dir / "client_config.toml").write_text(config)
            (client_dir / "client_resolvers.txt").write_text("127.0.0.1:23456\n")
            with (client_dir / "client.log").open("wb") as log:
                client = subprocess.Popen(
                    [str(CLIENT.resolve()), "-config", "client_config.toml", "-resolvers", "client_resolvers.txt"],
                    cwd=client_dir,
                    stdin=subprocess.DEVNULL,
                    stdout=log,
                    stderr=subprocess.STDOUT,
                    start_new_session=True,
                )

            target = f"http://127.0.0.1:{httpd.server_port}/"
            result = None
            for _ in range(30):
                if client.poll() is not None:
                    break
                result = subprocess.run(
                    [
                        "curl", "--fail", "--silent", "--show-error", "--max-time", "8",
                        "--socks5-hostname", "127.0.0.1:18000", target,
                    ],
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                    timeout=12,
                    check=False,
                )
                if result.returncode == 0:
                    break
                time.sleep(2)
            assert result is not None and result.returncode == 0
            assert result.stdout == "masterdnsvpn-current-agent-ok\n"
            print(result.stdout, end="")
            print("two isolated resolvers and crash reconciliation: ok")
            print("resolver environment scrubbing: ok")
        finally:
            if client is not None and client.poll() is None:
                client.terminate()
                try:
                    client.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    client.kill()
                    client.wait()
            for user_id in user_ids:
                agent.delete(user_id)
            httpd.shutdown()
            httpd.server_close()


if __name__ == "__main__":
    main()
