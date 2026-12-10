import importlib.util
import json
import os
import socket
import tempfile
import threading
import time
import unittest
import urllib.request
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest import mock


MODULE_PATH = Path(__file__).parents[1] / "deploy" / "masterdnsvpn" / "agent.py"
SPEC = importlib.util.spec_from_file_location("masterdnsvpn_agent", MODULE_PATH)
agent_module = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(agent_module)


class FakeNft:
    def __init__(self):
        self.users = {}
        self.reset_count = 0

    def ensure_user(self, user_id, port):
        self.users.setdefault(user_id, [0, 0, port])

    def counters(self, user_id):
        up, down, _ = self.users[user_id]
        return up, down

    def reset_user(self, user_id, port):
        self.users[user_id][0] = 0
        self.users[user_id][1] = 0
        self.reset_count += 1

    def delete_user(self, user_id):
        self.users.pop(user_id, None)


class AgentTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="mdns-agent-test-")
        self.nft = FakeNft()
        self.agent = agent_module.MasterAgent(Path(self.temp.name), Path("/fake/binary"), self.nft)
        self.user_id = str(uuid.uuid4())
        self.running = False
        self.start_count = 0
        self.stop_count = 0

        def fake_start(_user_id):
            self.start_count += 1
            self.running = True

        def fake_stop(_user_id):
            self.stop_count += 1
            self.running = False

        self.agent.start = fake_start
        self.agent.stop = fake_stop
        self.agent.running = lambda _user_id: self.running
        self.agent.dns_probe = lambda _port, _domain: True
        self.payload = {
            "key": "a" * 32,
            "port": 23456,
            "domain": "d.mezd.ir",
            "enabled": True,
            "expires_at": 4_000_000_000,
        }

    def tearDown(self):
        self.temp.cleanup()

    def test_sync_uses_isolated_port_key_and_aes256(self):
        result = self.agent.sync(self.user_id, self.payload)
        self.assertTrue(result["enabled"])
        directory = Path(self.temp.name) / self.user_id
        config = (directory / "server_config.toml").read_text()
        self.assertIn('DOMAIN = ["d.mezd.ir"]', config)
        self.assertIn("DATA_ENCRYPTION_METHOD = 5", config)
        self.assertIn("UDP_PORT = 23456", config)
        self.assertEqual((directory / "encrypt_key.txt").read_text().strip(), "a" * 32)
        self.assertEqual(self.nft.users[self.user_id][2], 23456)

    def test_disable_and_delete_do_not_rotate_identity(self):
        self.agent.sync(self.user_id, self.payload)
        self.agent.sync(self.user_id, {**self.payload, "enabled": False})
        self.assertFalse(self.running)
        self.agent.delete(self.user_id)
        self.assertNotIn(self.user_id, self.nft.users)
        self.assertFalse((Path(self.temp.name) / self.user_id / "encrypt_key.txt").exists())

    def test_expired_profile_never_starts(self):
        self.agent.sync(self.user_id, {**self.payload, "expires_at": 1})
        self.assertFalse(self.running)

    def test_reset_affects_only_selected_user(self):
        other_id = str(uuid.uuid4())
        self.agent.sync(self.user_id, self.payload)
        self.agent.sync(other_id, {**self.payload, "port": 23457})
        self.nft.users[self.user_id][:2] = [100, 200]
        self.nft.users[other_id][:2] = [300, 400]
        self.agent.reset(self.user_id)
        self.assertEqual(self.nft.counters(self.user_id), (0, 0))
        self.assertEqual(self.nft.counters(other_id), (300, 400))

    def test_rejects_shared_or_invalid_configuration(self):
        for change in (
            {"key": "short"},
            {"port": 53},
            {"domain": "../escape"},
            {"enabled": "yes"},
        ):
            with self.subTest(change=change):
                with self.assertRaises(agent_module.AgentError):
                    self.agent.sync(self.user_id, {**self.payload, **change})

    def test_user_id_cannot_escape_state_directory(self):
        with self.assertRaises(agent_module.AgentError):
            self.agent.user_id("../other")

    def test_reconcile_restarts_enabled_accounts_and_enforces_expiry(self):
        self.agent.sync(self.user_id, self.payload)
        starts = self.start_count
        self.agent.reconcile()
        self.assertEqual(self.start_count, starts, "a healthy resolver is not restarted")

        self.running = False
        self.agent.reconcile()
        self.assertTrue(self.running, "an enabled resolver is restored after a crash")

        # Simulate an orphaned expired process; reconciliation must stop it even
        # when the panel is unavailable.
        self.agent.sync(self.user_id, {**self.payload, "expires_at": 1})
        self.running = True
        self.agent.reconcile()
        self.assertFalse(self.running)

    def test_changed_domain_restarts_resolver_with_its_stable_port(self):
        self.agent.sync(self.user_id, self.payload)
        starts = self.start_count
        self.agent.sync(self.user_id, {**self.payload, "domain": "dns.mezd.ir"})
        self.assertEqual(self.start_count, starts + 1)
        config = (Path(self.temp.name) / self.user_id / "server_config.toml").read_text()
        self.assertIn('DOMAIN = ["dns.mezd.ir"]', config)
        self.assertIn("UDP_PORT = 23456", config)

    def test_stale_pid_never_signals_an_unrelated_process(self):
        real_agent = agent_module.MasterAgent(Path(self.temp.name), Path("/fake/binary"), self.nft)
        directory = Path(self.temp.name) / self.user_id
        directory.mkdir()
        (directory / "process.pid").write_text(f"{os.getpid()}\n")
        with self.assertRaises(agent_module.AgentError):
            real_agent.stop(self.user_id)
        with self.assertRaises(agent_module.AgentError):
            real_agent.start(self.user_id)
        os.kill(os.getpid(), 0)
        self.assertTrue((directory / "process.pid").exists(), "an unverified live PID is never forgotten")

    def test_dead_or_zombie_pid_is_forgotten_by_stop(self):
        import subprocess

        real_agent = agent_module.MasterAgent(Path(self.temp.name), Path("/fake/binary"), self.nft)
        directory = Path(self.temp.name) / self.user_id
        directory.mkdir()
        self.agent.sync(self.user_id, {**self.payload, "enabled": False})

        # A reaped process leaves no /proc entry: stop must succeed and clear
        # the stale PID file so disable/delete/restore cannot wedge forever.
        proc = subprocess.Popen(["sleep", "30"])
        dead_pid = proc.pid
        proc.kill()
        proc.wait()
        (directory / "process.pid").write_text(f"{dead_pid}\n")
        real_agent.stop(self.user_id)
        self.assertFalse((directory / "process.pid").exists())

        # An unreaped zombie is likewise already stopped.
        proc = subprocess.Popen(["sleep", "30"])
        proc.kill()
        try:
            (directory / "process.pid").write_text(f"{proc.pid}\n")
            real_agent.stop(self.user_id)
            self.assertFalse((directory / "process.pid").exists())
        finally:
            proc.wait()

    def test_disable_stops_before_nft_failure_and_cannot_be_restarted(self):
        self.agent.sync(self.user_id, self.payload)
        self.nft.ensure_user = mock.Mock(side_effect=agent_module.AgentError("injected nft failure"))
        with self.assertRaises(agent_module.AgentError):
            self.agent.sync(self.user_id, {**self.payload, "enabled": False})
        self.assertFalse(self.running)
        self.agent.reconcile()
        self.assertFalse(self.running)
        self.assertIn(self.user_id, self.agent.disabled)

    def test_nft_timeout_becomes_retryable_agent_error(self):
        nft = agent_module.Nftables()
        with mock.patch.object(
            agent_module.subprocess,
            "run",
            side_effect=agent_module.subprocess.TimeoutExpired("nft", 10),
        ):
            with self.assertRaises(agent_module.AgentError):
                nft.run("list", "table", "inet", agent_module.TABLE)

    def test_pid_write_failure_terminates_new_process(self):
        self.agent.sync(self.user_id, self.payload)
        real_agent = agent_module.MasterAgent(Path(self.temp.name), Path("/fake/binary"), self.nft)
        process = mock.Mock(pid=4321)
        process.wait.return_value = 0
        pid_file = mock.Mock()
        pid_file.read_text.side_effect = FileNotFoundError()
        real_agent.pid_path = lambda _user_id: pid_file
        real_agent.write_private = mock.Mock(side_effect=OSError("injected write failure"))
        with (
            mock.patch.object(agent_module.subprocess, "Popen", return_value=process),
            mock.patch.object(agent_module.os, "killpg") as killpg,
        ):
            with self.assertRaises(agent_module.AgentError):
                real_agent.start(self.user_id)
        killpg.assert_called_once_with(4321, agent_module.signal.SIGTERM)

    def test_disable_tombstone_is_write_ahead_and_survives_agent_restart(self):
        self.agent.sync(self.user_id, self.payload)
        operations = []
        original_write = self.agent.write_private

        def recording_write(path, contents):
            operations.append(f"write:{path.name}")
            original_write(path, contents)

        self.agent.write_private = recording_write
        self.agent.stop = lambda user_id: operations.append(f"stop:{user_id}")
        self.agent.sync(self.user_id, {**self.payload, "enabled": False})
        self.assertLess(operations.index(f"write:{agent_module.DISABLED_FILENAME}"), len(operations) - 1)
        self.assertTrue(operations[-1].startswith("stop:"))
        tombstone = Path(self.temp.name) / self.user_id / agent_module.DISABLED_FILENAME
        self.assertTrue(tombstone.is_file())

        restarted = agent_module.MasterAgent(Path(self.temp.name), Path("/fake/binary"), self.nft)
        restarted.start = mock.Mock()
        restarted.stop = mock.Mock()
        restarted.reconcile()
        restarted.start.assert_not_called()
        restarted.stop.assert_called_once_with(self.user_id)
        self.assertEqual(json.loads((tombstone.parent / "account.json").read_text())["enabled"], False)

    def test_failed_enable_retains_durable_disable_tombstone(self):
        self.agent.sync(self.user_id, self.payload)
        self.agent.sync(self.user_id, {**self.payload, "enabled": False})
        self.agent.start = mock.Mock(side_effect=agent_module.AgentError("injected start failure"))
        with self.assertRaises(agent_module.AgentError):
            self.agent.sync(self.user_id, self.payload)
        self.assertTrue(self.agent.disabled_path(self.user_id).is_file())
        restarted = agent_module.MasterAgent(Path(self.temp.name), Path("/fake/binary"), self.nft)
        restarted.start = mock.Mock()
        restarted.stop = mock.Mock()
        restarted.reconcile()
        restarted.start.assert_not_called()

    def test_authoritative_restore_quiesces_collects_and_erases_host_only_state(self):
        other_id = str(uuid.uuid4())
        self.agent.sync(self.user_id, self.payload)
        self.agent.sync(other_id, {**self.payload, "port": 23457})
        self.nft.users[self.user_id][:2] = [100, 200]
        self.nft.users[other_id][:2] = [300, 400]
        prepared = self.agent.prepare_restore()
        self.assertEqual(prepared[self.user_id], {"up": 100, "down": 200})
        self.assertEqual(prepared[other_id], {"up": 300, "down": 400})
        self.assertFalse(self.running)
        self.assertTrue(self.agent.restore_in_progress())
        with self.assertRaises(agent_module.AgentError):
            self.agent.sync(self.user_id, self.payload)

        restarted = agent_module.MasterAgent(Path(self.temp.name), Path("/fake/binary"), self.nft)
        restarted.start = mock.Mock()
        restarted.stop = mock.Mock()
        restarted.reconcile()
        restarted.start.assert_not_called()
        self.assertEqual(restarted.stop.call_count, 2)

        final = self.agent.finish_restore()
        self.assertEqual(final, prepared)
        self.assertFalse(self.agent.restore_in_progress())
        self.assertEqual(self.agent.account_directories(), [])
        self.assertEqual(self.nft.users, {})
        # Only a row present in the restored panel database is synced back.
        self.agent.sync(self.user_id, self.payload)
        self.assertEqual([user_id for user_id, _ in self.agent.account_directories()], [self.user_id])
        self.assertNotIn(other_id, self.nft.users)

    def test_restore_cleanup_failure_keeps_global_tombstone(self):
        self.agent.sync(self.user_id, self.payload)
        self.agent.prepare_restore()
        (self.agent.user_dir(self.user_id) / "unknown-host-state").write_text("do not silently retain")
        with self.assertRaises(OSError):
            self.agent.finish_restore()
        self.assertTrue(self.agent.restore_in_progress())
        self.assertTrue((Path(self.temp.name) / agent_module.RESTORE_COUNTERS_FILENAME).is_file())

    def test_placeholder_secret_and_invalid_http_bounds_fail_closed(self):
        for secret in ("", "short", "CHANGE_ME_TO_AN_INDEPENDENT_RANDOM_SECRET"):
            with self.subTest(secret=secret), mock.patch.dict(os.environ, {"MASTERDNSVPN_AGENT_SECRET": secret}):
                with mock.patch.object(agent_module.sys, "argv", ["agent.py"]):
                    with self.assertRaises(SystemExit):
                        agent_module.main()
        with mock.patch.dict(os.environ, {"MASTERDNSVPN_HTTP_MAX_CONCURRENT": "1000"}):
            with self.assertRaises(SystemExit):
                agent_module.bounded_integer("MASTERDNSVPN_HTTP_MAX_CONCURRENT", 8, 1, 64)
        self.assertEqual(agent_module.BoundedThreadingHTTPServer.request_queue_size, 16)

    def test_http_server_bounds_active_requests_and_header_read_time(self):
        active = 0
        maximum = 0
        lock = threading.Lock()

        class SlowHandler(agent_module.BaseHTTPRequestHandler):
            read_timeout_seconds = 0.05

            def setup(self):
                super().setup()
                self.connection.settimeout(self.read_timeout_seconds)

            def do_GET(self):
                nonlocal active, maximum
                with lock:
                    active += 1
                    maximum = max(maximum, active)
                time.sleep(0.08)
                self.send_response(200)
                self.send_header("Content-Length", "2")
                self.end_headers()
                self.wfile.write(b"ok")
                with lock:
                    active -= 1

            def log_message(self, *_args):
                pass

        server = agent_module.BoundedThreadingHTTPServer(("127.0.0.1", 0), SlowHandler, 2)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        url = f"http://127.0.0.1:{server.server_port}/"
        try:
            with ThreadPoolExecutor(max_workers=6) as executor:
                responses = list(executor.map(lambda _: urllib.request.urlopen(url, timeout=2).read(), range(6)))
            self.assertEqual(responses, [b"ok"] * 6)
            self.assertEqual(maximum, 2)

            with socket.create_connection(("127.0.0.1", server.server_port), timeout=1) as client:
                client.settimeout(1)
                client.sendall(b"GET / HTTP/1.1\r\nHost: localhost\r\n")
                self.assertEqual(client.recv(1), b"", "an incomplete header must hit the read timeout")
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)

    def test_systemd_unit_has_state_netlink_and_uid_delegation_support(self):
        unit = (MODULE_PATH.parent / "mezd-masterdnsvpn-agent.service").read_text()
        self.assertIn("StateDirectory=mezd/masterdnsvpn", unit)
        self.assertIn("AF_NETLINK", unit)
        for capability in ("CAP_SETUID", "CAP_SETGID", "CAP_CHOWN", "CAP_NET_ADMIN", "CAP_KILL"):
            self.assertIn(capability, unit)

    def test_resolver_environment_is_scrubbed_and_uid_is_isolated(self):
        self.agent.sync(self.user_id, self.payload)
        real_agent = agent_module.MasterAgent(Path(self.temp.name), Path("/fake/binary"), self.nft)
        process = mock.Mock(pid=4321)
        with mock.patch.object(agent_module.subprocess, "Popen", return_value=process) as popen:
            real_agent.start(self.user_id)
        kwargs = popen.call_args.kwargs
        self.assertNotIn("MASTERDNSVPN_AGENT_SECRET", kwargs["env"])
        self.assertEqual(kwargs["env"]["PATH"], "/usr/bin:/bin")
        if os.geteuid() == 0:
            expected_uid = agent_module.RESOLVER_UID_BASE + self.payload["port"]
            self.assertEqual(kwargs["user"], expected_uid)
            self.assertEqual(kwargs["group"], expected_uid)
            self.assertEqual(kwargs["extra_groups"], [])
        directory = Path(self.temp.name) / self.user_id
        self.assertEqual((directory / "encrypt_key.txt").stat().st_mode & 0o777, 0o440)
        self.assertEqual((directory / "server_config.toml").stat().st_mode & 0o777, 0o440)


if __name__ == "__main__":
    unittest.main()
