#!/usr/bin/env python3
"""Privileged per-user MasterDnsVPN direct-resolver agent.

Run on the host, never inside the unprivileged panel container. Each account gets
an isolated process, stable UDP port and AES-256-GCM key. nftables counters measure
real DNS transport bytes per port, including encapsulation overhead.
"""

from __future__ import annotations

import hmac
import ipaddress
import json
import os
import re
import signal
import socket
import subprocess
import sys
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

TABLE = "mezd_masterdnsvpn"
PORT_MIN = 20_000
PORT_MAX = 60_999
RESOLVER_UID_BASE = 200_000
MAX_BODY = 32_768
DISABLED_FILENAME = "disabled"
RESTORE_FILENAME = ".restore-in-progress"
RESTORE_COUNTERS_FILENAME = ".restore-counters.json"
RESTORE_FINAL_COUNTERS_FILENAME = ".last-restore-counters.json"
UUID_RE = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
DOMAIN_RE = re.compile(r"^(?=.{1,253}$)[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$")
COUNTER_RE = re.compile(r"packets\s+(\d+)\s+bytes\s+(\d+)")
HANDLE_RE = re.compile(r"handle\s+(\d+)")


class AgentError(Exception):
    pass


class Nftables:
    def __init__(self, binary: str = "nft") -> None:
        self.binary = binary

    def run(self, *args: str) -> str:
        try:
            result = subprocess.run(
                [self.binary, *args],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                timeout=10,
                check=False,
            )
        except subprocess.TimeoutExpired as error:
            raise AgentError("nftables operation timed out") from error
        if result.returncode != 0:
            raise AgentError("nftables operation failed")
        return result.stdout

    def ensure_base(self) -> None:
        try:
            existing = subprocess.run(
                [self.binary, "list", "table", "inet", TABLE],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=10,
                check=False,
            )
        except subprocess.TimeoutExpired as error:
            raise AgentError("nftables operation timed out") from error
        if existing.returncode != 0:
            self.run("add", "table", "inet", TABLE)
        for chain, hook in (("input", "input"), ("output", "output")):
            chains = self.run("list", "table", "inet", TABLE)
            if f"chain {chain} {{" not in chains:
                self.run(
                    "add", "chain", "inet", TABLE, chain,
                    "{", "type", "filter", "hook", hook, "priority", "0", ";", "policy", "accept", ";", "}",
                )

    def ensure_user(self, user_id: str, port: int) -> None:
        self.ensure_base()
        for chain, direction, keyword in (("input", "in", "dport"), ("output", "out", "sport")):
            comment = f"mdns-{direction}-{user_id}"
            rules = self.run("list", "chain", "inet", TABLE, chain)
            if comment not in rules:
                self.run(
                    "add", "rule", "inet", TABLE, chain,
                    "udp", keyword, str(port), "counter", "comment", comment,
                )

    def counters(self, user_id: str) -> tuple[int, int]:
        values: dict[str, int] = {}
        for chain, direction in (("input", "in"), ("output", "out")):
            comment = f"mdns-{direction}-{user_id}"
            rules = self.run("list", "chain", "inet", TABLE, chain)
            for line in rules.splitlines():
                if comment in line:
                    match = COUNTER_RE.search(line)
                    if not match:
                        raise AgentError("invalid nftables counter response")
                    values[direction] = int(match.group(2))
                    break
            else:
                raise AgentError("missing nftables counter")
        return values["in"], values["out"]

    def reset_user(self, user_id: str, port: int) -> None:
        for chain, direction, keyword in (("input", "in", "dport"), ("output", "out", "sport")):
            comment = f"mdns-{direction}-{user_id}"
            rules = self.run("list", "chain", "inet", TABLE, chain)
            for line in rules.splitlines():
                if comment in line:
                    handle = HANDLE_RE.search(line)
                    if not handle:
                        raise AgentError("missing nftables rule handle")
                    self.run(
                        "replace", "rule", "inet", TABLE, chain, "handle", handle.group(1),
                        "udp", keyword, str(port), "counter", "comment", comment,
                    )
                    break
            else:
                raise AgentError("missing nftables rule")

    def delete_user(self, user_id: str) -> None:
        for chain, direction in (("input", "in"), ("output", "out")):
            comment = f"mdns-{direction}-{user_id}"
            rules = self.run("list", "chain", "inet", TABLE, chain)
            for line in rules.splitlines():
                if comment in line:
                    handle = HANDLE_RE.search(line)
                    if handle:
                        self.run("delete", "rule", "inet", TABLE, chain, "handle", handle.group(1))


class MasterAgent:
    def __init__(self, state_dir: Path, binary: Path, nft: Nftables) -> None:
        self.state_dir = state_dir
        self.binary = binary
        self.nft = nft
        self.lock = threading.RLock()
        self.disabled: set[str] = set()

    @staticmethod
    def user_id(value: str) -> str:
        value = value.lower()
        if not UUID_RE.fullmatch(value):
            raise AgentError("invalid user ID")
        return str(uuid.UUID(value))

    @staticmethod
    def validate_payload(payload: dict[str, Any]) -> tuple[str, int, str, bool, int]:
        key = payload.get("key")
        port = payload.get("port")
        domain = payload.get("domain", "").lower().rstrip(".")
        enabled = payload.get("enabled")
        expires_at = payload.get("expires_at", 0)
        # The pinned upstream AES-256-GCM loader requires exactly 32 text bytes.
        if not isinstance(key, str) or not re.fullmatch(r"[A-Za-z0-9_-]{32}", key):
            raise AgentError("invalid encryption key")
        if not isinstance(port, int) or isinstance(port, bool) or not PORT_MIN <= port <= PORT_MAX:
            raise AgentError("invalid resolver port")
        if not DOMAIN_RE.fullmatch(domain) or ".." in domain:
            raise AgentError("invalid tunnel domain")
        if not isinstance(enabled, bool) or not isinstance(expires_at, int) or expires_at < 0:
            raise AgentError("invalid account state")
        return key, port, domain, enabled, expires_at

    def user_dir(self, user_id: str) -> Path:
        return self.state_dir / user_id

    def disabled_path(self, user_id: str) -> Path:
        return self.user_dir(user_id) / DISABLED_FILENAME

    @property
    def restore_path(self) -> Path:
        return self.state_dir / RESTORE_FILENAME

    def restore_in_progress(self) -> bool:
        return self.restore_path.exists()

    def require_live_state(self) -> None:
        if self.restore_in_progress():
            raise AgentError("an authoritative restore is in progress")

    @staticmethod
    def fsync_directory(directory: Path) -> None:
        descriptor = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(descriptor)
        finally:
            os.close(descriptor)

    def account_directories(self) -> list[tuple[str, Path]]:
        if not self.state_dir.exists():
            return []
        accounts = []
        for directory in self.state_dir.iterdir():
            if not directory.is_dir() or directory.is_symlink():
                continue
            try:
                accounts.append((self.user_id(directory.name), directory))
            except AgentError:
                # Only canonical UUID directories are managed account state.
                continue
        return accounts

    def pid_path(self, user_id: str) -> Path:
        return self.user_dir(user_id) / "process.pid"

    @staticmethod
    def pid_state(pid: int) -> str | None:
        """Return the /proc state letter, or None when the PID no longer exists.

        The comm field is parenthesised and may contain spaces or ')', so the
        state is parsed after the final ')' rather than by fixed columns.
        """
        try:
            stat = Path(f"/proc/{pid}/stat").read_text()
        except OSError:
            return None
        try:
            return stat.rsplit(")", 1)[1].split()[0]
        except (IndexError, ValueError):
            return "?"

    def owned_process(self, user_id: str, pid: int) -> bool:
        """Reject stale/reused PIDs before inspecting or signalling a process."""
        if pid <= 1:
            return False
        try:
            if self.pid_state(pid) in (None, "Z"):
                return False
            executable = Path(f"/proc/{pid}/exe").resolve()
            working_directory = Path(f"/proc/{pid}/cwd").resolve()
            return executable == self.binary.resolve() and working_directory == self.user_dir(user_id).resolve()
        except (OSError, IndexError):
            return False

    def running(self, user_id: str) -> bool:
        try:
            pid = int(self.pid_path(user_id).read_text().strip())
        except (OSError, ValueError):
            return False
        return self.owned_process(user_id, pid)

    def stop(self, user_id: str) -> None:
        try:
            pid = int(self.pid_path(user_id).read_text().strip())
        except (OSError, ValueError):
            return
        # A PID that no longer exists (or is an unreaped zombie) cannot be a
        # running resolver, so forgetting it is safe. Without this case a
        # crashed resolver would make disable/delete/restore fail forever on
        # a stale PID file even though nothing is listening any more. A live
        # PID whose executable/cwd do not match stays fail-closed below.
        if pid <= 1 or self.pid_state(pid) is None or self.pid_state(pid) == "Z":
            self.pid_path(user_id).unlink(missing_ok=True)
            return
        if not self.owned_process(user_id, pid):
            # A replaced/deleted executable or cwd can make /proc verification
            # fail while the resolver is still alive. Never forget that PID.
            raise AgentError("resolver PID ownership could not be verified; explicit orphan cleanup is required")
        try:
            os.killpg(pid, signal.SIGTERM)
            deadline = time.monotonic() + 8
            while self.running(user_id) and time.monotonic() < deadline:
                time.sleep(0.1)
            if self.running(user_id):
                os.killpg(pid, signal.SIGKILL)
                deadline = time.monotonic() + 2
                while self.running(user_id) and time.monotonic() < deadline:
                    time.sleep(0.05)
            if self.running(user_id):
                raise AgentError("resolver process did not stop")
        except ProcessLookupError:
            pass
        finally:
            if not self.running(user_id):
                self.pid_path(user_id).unlink(missing_ok=True)

    def start(self, user_id: str) -> None:
        self.require_live_state()
        if self.running(user_id):
            return
        try:
            previous_pid = int(self.pid_path(user_id).read_text().strip())
        except FileNotFoundError:
            previous_pid = None
        except (OSError, ValueError) as error:
            raise AgentError("resolver PID state is invalid") from error
        if previous_pid is not None and self.pid_state(previous_pid) not in (None, "Z"):
            raise AgentError("a live resolver PID requires explicit orphan cleanup")
        # The PID file or its /proc entry is gone (or the old resolver is an
        # unreaped zombie); restarting is safe.
        self.pid_path(user_id).unlink(missing_ok=True)
        directory = self.user_dir(user_id)
        metadata = json.loads((directory / "account.json").read_text())
        uid, gid = self.resolver_credentials(metadata["port"])
        privilege_options: dict[str, Any] = {}
        if os.geteuid() == 0:
            privilege_options = {"user": uid, "group": gid, "extra_groups": []}
        with (directory / "server.log").open("ab") as log:
            process = subprocess.Popen(
                [str(self.binary), "-config", "server_config.toml", "-nowait"],
                cwd=directory,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
                close_fds=True,
                env={"PATH": "/usr/bin:/bin", "HOME": str(directory), "LANG": "C", "NO_COLOR": "1"},
                **privilege_options,
            )
        try:
            self.write_private(self.pid_path(user_id), f"{process.pid}\n")
        except OSError as error:
            try:
                os.killpg(process.pid, signal.SIGTERM)
                process.wait(timeout=8)
            except (ProcessLookupError, subprocess.TimeoutExpired):
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait(timeout=2)
                except (ProcessLookupError, subprocess.TimeoutExpired):
                    pass
            raise AgentError("could not persist resolver PID") from error

    @staticmethod
    def dns_probe(port: int, domain: str) -> bool:
        query_id = int.from_bytes(os.urandom(2), "big")
        labels = b"".join(bytes([len(part)]) + part.encode("ascii") for part in domain.split(".")) + b"\0"
        packet = query_id.to_bytes(2, "big") + b"\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00" + labels + b"\x00\x10\x00\x01"
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
            client.settimeout(1.0)
            try:
                client.sendto(packet, ("127.0.0.1", port))
                response, source = client.recvfrom(65535)
                return (
                    source[1] == port
                    and len(response) >= 12
                    and response[:2] == query_id.to_bytes(2, "big")
                    and bool(response[2] & 0x80)
                )
            except OSError:
                return False

    @staticmethod
    def resolver_credentials(port: int) -> tuple[int, int]:
        if os.geteuid() == 0:
            uid = RESOLVER_UID_BASE + port
            return uid, uid
        # Local unprivileged smoke tests cannot change UID. Production runs as
        # root and always uses a distinct UID/GID per allocated resolver port.
        return os.geteuid(), os.getegid()

    @staticmethod
    def resolver_file(path: Path, gid: int) -> None:
        if os.geteuid() == 0:
            os.chown(path, 0, gid)
        os.chmod(path, 0o440)

    @staticmethod
    def write_private(path: Path, contents: str) -> None:
        temporary = path.with_suffix(path.suffix + ".tmp")
        descriptor = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(descriptor, "w", encoding="utf-8") as output:
            output.write(contents)
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary, path)
        os.chmod(path, 0o600)
        # Persist both the rename and its containing directory before using the
        # file as a write-ahead disable/restore record or as a PID identity.
        MasterAgent.fsync_directory(path.parent)

    def sync(self, user_id: str, payload: dict[str, Any]) -> dict[str, Any]:
        key, port, domain, enabled, expires_at = self.validate_payload(payload)
        should_run = enabled and (expires_at == 0 or expires_at > int(time.time()))
        metadata = {"port": port, "domain": domain, "enabled": should_run, "expires_at": expires_at}
        encoded_metadata = json.dumps(metadata, sort_keys=True)
        config = (
            f'DOMAIN = ["{domain}"]\n'
            'PROTOCOL_TYPE = "SOCKS5"\n'
            'UDP_HOST = ""\n'
            f'UDP_PORT = {port}\n'
            'DATA_ENCRYPTION_METHOD = 5\n'
            'ENCRYPTION_KEY_FILE = "encrypt_key.txt"\n'
            'USE_EXTERNAL_SOCKS5 = false\n'
            'LOG_LEVEL = "WARN"\n'
            'CONFIG_VERSION = "12"\n'
        )
        with self.lock:
            self.require_live_state()
            directory = self.user_dir(user_id)
            _, gid = self.resolver_credentials(port)
            directory_existed = directory.exists()
            directory.mkdir(parents=True, exist_ok=True, mode=0o710)
            if os.geteuid() == 0:
                os.chown(directory, 0, gid)
            os.chmod(directory, 0o710)
            if not directory_existed:
                self.fsync_directory(self.state_dir)
            if not should_run:
                # A durable tombstone and disabled metadata are the write-ahead
                # record. They must reach disk before SIGTERM: if the agent or
                # host crashes during shutdown, reconciliation still fails shut
                # instead of resurrecting a disabled account from account.json.
                self.disabled.add(user_id)
                self.write_private(self.disabled_path(user_id), "disabled\n")
                self.write_private(directory / "account.json", encoded_metadata)
                self.fsync_directory(directory)
                self.stop(user_id)
            else:
                # Keep an old disable tombstone until startup and the DNS health
                # probe both succeed. An enable crash therefore remains stopped.
                self.write_private(directory / "account.json", encoded_metadata)
                configuration_changed = (
                    not (directory / "server_config.toml").exists()
                    or (directory / "server_config.toml").read_text() != config
                    or not (directory / "encrypt_key.txt").exists()
                    or (directory / "encrypt_key.txt").read_text() != key + "\n"
                )
                if configuration_changed:
                    self.stop(user_id)
                self.write_private(directory / "server_config.toml", config)
                self.write_private(directory / "encrypt_key.txt", key + "\n")
                self.resolver_file(directory / "server_config.toml", gid)
                self.resolver_file(directory / "encrypt_key.txt", gid)
                (directory / "server.log").touch(mode=0o600, exist_ok=True)
                os.chmod(directory / "server.log", 0o600)
            self.nft.ensure_user(user_id, port)
            if should_run:
                self.start(user_id)
                for _ in range(15):
                    if self.dns_probe(port, domain):
                        break
                    if not self.running(user_id):
                        break
                    time.sleep(0.2)
                else:
                    self.stop(user_id)
                    raise AgentError("resolver did not become healthy")
                if not self.running(user_id):
                    raise AgentError("resolver exited during startup")
                self.disabled_path(user_id).unlink(missing_ok=True)
                self.fsync_directory(directory)
                self.disabled.discard(user_id)
            up, down = self.nft.counters(user_id)
            return {"ok": True, "enabled": self.running(user_id), "up": up, "down": down}

    def stored_payload(self, user_id: str) -> dict[str, Any]:
        directory = self.user_dir(user_id)
        metadata = json.loads((directory / "account.json").read_text())
        if not isinstance(metadata, dict):
            raise AgentError("invalid stored account")
        return {
            "key": (directory / "encrypt_key.txt").read_text().strip(),
            "port": metadata.get("port"),
            "domain": metadata.get("domain"),
            "enabled": metadata.get("enabled"),
            "expires_at": metadata.get("expires_at"),
        }

    def reconcile(self) -> None:
        """Restore enabled resolvers and enforce durable disable/restore state."""
        with self.lock:
            restoring = self.restore_in_progress()
            for user_id, _directory in self.account_directories():
                try:
                    # The on-disk tombstones, not process memory or enabled
                    # metadata, are authoritative after an agent/host restart.
                    if restoring or self.disabled_path(user_id).exists() or user_id in self.disabled:
                        self.stop(user_id)
                        continue
                    payload = self.stored_payload(user_id)
                    _, _, _, enabled, expires_at = self.validate_payload(payload)
                    expired = expires_at != 0 and expires_at <= int(time.time())
                    if expired:
                        self.sync(user_id, {**payload, "enabled": False})
                    elif not enabled:
                        if self.disabled_path(user_id).exists():
                            self.stop(user_id)
                        else:
                            self.sync(user_id, {**payload, "enabled": False})
                    elif not self.running(user_id):
                        self.sync(user_id, payload)
                except (AgentError, OSError, ValueError, KeyError, json.JSONDecodeError):
                    # A damaged account fails closed; other accounts must recover.
                    try:
                        self.stop(user_id)
                    except (AgentError, OSError):
                        pass

    def traffic(self, user_id: str) -> dict[str, Any]:
        with self.lock:
            up, down = self.nft.counters(user_id)
            return {"up": up, "down": down, "running": self.running(user_id)}

    def reset(self, user_id: str) -> dict[str, Any]:
        with self.lock:
            self.require_live_state()
            account = self.user_dir(user_id) / "account.json"
            if not account.exists():
                raise AgentError("account not found")
            port = json.loads(account.read_text())["port"]
            self.nft.reset_user(user_id, port)
            return {"ok": True}

    def delete(self, user_id: str) -> dict[str, Any]:
        with self.lock:
            self.require_live_state()
            self.delete_for_restore(user_id)
            return {"ok": True}

    def delete_for_restore(self, user_id: str) -> None:
        """Delete one managed account after its final counters were collected."""
        self.stop(user_id)
        self.nft.delete_user(user_id)
        directory = self.user_dir(user_id)
        for name in (
            "process.pid",
            "process.pid.tmp",
            "server_config.toml",
            "server_config.toml.tmp",
            "encrypt_key.txt",
            "encrypt_key.txt.tmp",
            "account.json",
            "account.json.tmp",
            DISABLED_FILENAME,
            DISABLED_FILENAME + ".tmp",
            "server.log",
        ):
            (directory / name).unlink(missing_ok=True)
        # Unknown files fail closed rather than leaving a host-only account that
        # could later be reconciled outside the restored panel database.
        if directory.exists():
            directory.rmdir()
        self.disabled.discard(user_id)
        self.fsync_directory(self.state_dir)

    def prepare_restore(self) -> dict[str, dict[str, int]]:
        """Durably quiesce all host accounts and collect their final counters."""
        with self.lock:
            self.state_dir.mkdir(parents=True, exist_ok=True, mode=0o711)
            self.write_private(self.restore_path, "authoritative panel restore\n")
            counters: dict[str, dict[str, int]] = {}
            for user_id, _directory in self.account_directories():
                self.stop(user_id)
            for user_id, _directory in self.account_directories():
                up, down = self.nft.counters(user_id)
                counters[user_id] = {"up": up, "down": down}
            self.write_private(
                self.state_dir / RESTORE_COUNTERS_FILENAME,
                json.dumps(counters, sort_keys=True, separators=(",", ":")) + "\n",
            )
            return counters

    def finish_restore(self) -> dict[str, dict[str, int]]:
        """Erase host-only state; restored PostgreSQL rows alone rebuild it."""
        with self.lock:
            if not self.restore_in_progress():
                raise AgentError("restore was not prepared")
            counters_path = self.state_dir / RESTORE_COUNTERS_FILENAME
            if not counters_path.is_file():
                raise AgentError("final restore counters were not persisted")
            accounts = self.account_directories()
            # Nothing may run while the last counter generation is collected.
            for user_id, _directory in accounts:
                self.stop(user_id)
            counters: dict[str, dict[str, int]] = {}
            for user_id, _directory in accounts:
                up, down = self.nft.counters(user_id)
                counters[user_id] = {"up": up, "down": down}
            self.write_private(
                counters_path,
                json.dumps(counters, sort_keys=True, separators=(",", ":")) + "\n",
            )
            for user_id, _directory in accounts:
                self.delete_for_restore(user_id)
            if self.account_directories():
                raise AgentError("host account state remains after restore cleanup")
            final_counters_path = self.state_dir / RESTORE_FINAL_COUNTERS_FILENAME
            os.replace(counters_path, final_counters_path)
            os.chmod(final_counters_path, 0o600)
            self.fsync_directory(self.state_dir)
            self.restore_path.unlink()
            # The tombstone is removed last and the root directory is fsynced.
            # A crash anywhere earlier leaves every remaining account quiesced.
            self.fsync_directory(self.state_dir)
            return counters


class BoundedThreadingHTTPServer(ThreadingHTTPServer):
    """Threading server with a hard active-request bound and a small backlog."""

    request_queue_size = 16
    daemon_threads = True
    block_on_close = False

    def __init__(self, address: tuple[str, int], handler: type[BaseHTTPRequestHandler], max_concurrent: int) -> None:
        self._request_slots = threading.BoundedSemaphore(max_concurrent)
        super().__init__(address, handler)

    def process_request(self, request: socket.socket, client_address: tuple[str, int]) -> None:
        # Accept loop backpressure bounds threads; the listening backlog bounds
        # pending sockets. The slot is released only after the request thread.
        self._request_slots.acquire()
        try:
            super().process_request(request, client_address)
        except Exception:
            self._request_slots.release()
            raise

    def process_request_thread(self, request: socket.socket, client_address: tuple[str, int]) -> None:
        try:
            super().process_request_thread(request, client_address)
        finally:
            self._request_slots.release()


class Handler(BaseHTTPRequestHandler):
    agent: MasterAgent
    secret: str
    read_timeout_seconds = 15

    def setup(self) -> None:
        super().setup()
        # Bounds slow-header/slow-body clients as well as JSON body size.
        self.connection.settimeout(self.read_timeout_seconds)

    def log_message(self, _format: str, *_args: Any) -> None:
        return

    def send_json(self, status: int, value: dict[str, Any]) -> None:
        data = json.dumps(value, separators=(",", ":")).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def authorized(self) -> bool:
        expected = f"Bearer {self.secret}"
        return hmac.compare_digest(self.headers.get("Authorization", ""), expected)

    def user_id(self) -> tuple[str, str]:
        parts = self.path.strip("/").split("/")
        if len(parts) != 4 or parts[:2] != ["v1", "users"]:
            raise AgentError("not found")
        return self.agent.user_id(parts[2]), parts[3]

    def handle_request(self) -> None:
        if not self.authorized():
            self.send_json(401, {"error": "unauthorized"})
            return
        try:
            user_id, action = self.user_id()
            payload: dict[str, Any] = {}
            if self.command == "POST":
                length = int(self.headers.get("Content-Length", "0"))
                if length < 0 or length > MAX_BODY:
                    raise AgentError("invalid request size")
                if length:
                    payload = json.loads(self.rfile.read(length))
                if not isinstance(payload, dict):
                    raise AgentError("invalid JSON")
            if self.command == "GET" and action == "traffic":
                result = self.agent.traffic(user_id)
            elif self.command == "POST" and action == "sync":
                result = self.agent.sync(user_id, payload)
            elif self.command == "POST" and action == "reset":
                result = self.agent.reset(user_id)
            elif self.command == "POST" and action == "delete":
                result = self.agent.delete(user_id)
            else:
                self.send_json(404, {"error": "not found"})
                return
            self.send_json(200, result)
        except (AgentError, ValueError, json.JSONDecodeError) as error:
            self.send_json(400, {"error": str(error) or "invalid request"})
        except Exception:
            self.send_json(502, {"error": "agent operation failed"})

    do_GET = handle_request
    do_POST = handle_request


def configured_agent() -> MasterAgent:
    state_dir = Path(os.environ.get("MASTERDNSVPN_STATE_DIR", "/var/lib/mezd/masterdnsvpn"))
    binary = Path(os.environ.get("MASTERDNSVPN_BINARY", "/opt/mezd/masterdnsvpn/masterdnsvpn-server"))
    if not binary.is_file():
        raise SystemExit("MasterDnsVPN server binary is missing")
    state_dir.mkdir(parents=True, exist_ok=True, mode=0o711)
    os.chmod(state_dir, 0o711)
    nft_binary = os.environ.get("MASTERDNSVPN_NFT_BIN", "nft")
    return MasterAgent(state_dir, binary, Nftables(nft_binary))


def bounded_integer(name: str, default: int, minimum: int, maximum: int) -> int:
    raw = os.environ.get(name, str(default))
    try:
        value = int(raw)
    except ValueError as error:
        raise SystemExit(f"{name} must be an integer") from error
    if not minimum <= value <= maximum:
        raise SystemExit(f"{name} must be between {minimum} and {maximum}")
    return value


def main() -> None:
    # Restore commands deliberately do not need the HTTP secret. The checkpoint
    # script runs them locally as root after stopping the agent service.
    if len(sys.argv) > 1:
        if len(sys.argv) != 2 or sys.argv[1] not in {"prepare-restore", "finish-restore"}:
            raise SystemExit("usage: agent.py [prepare-restore|finish-restore]")
        agent = configured_agent()
        try:
            counters = agent.prepare_restore() if sys.argv[1] == "prepare-restore" else agent.finish_restore()
        except (AgentError, OSError, ValueError) as error:
            raise SystemExit(f"authoritative restore command failed: {error}") from error
        print(json.dumps(counters, sort_keys=True, separators=(",", ":")))
        return

    secret = os.environ.get("MASTERDNSVPN_AGENT_SECRET", "")
    if (
        len(secret) < 32
        or secret.strip() != secret
        or secret.startswith(("CHANGE_ME", "REPLACE_", "PLACEHOLDER"))
    ):
        raise SystemExit("MASTERDNSVPN_AGENT_SECRET must be a non-placeholder value of at least 32 characters")
    Handler.agent = configured_agent()
    Handler.secret = secret
    Handler.read_timeout_seconds = bounded_integer("MASTERDNSVPN_HTTP_TIMEOUT_SECONDS", 15, 1, 120)
    Handler.agent.reconcile()

    def maintain_accounts() -> None:
        while True:
            time.sleep(15)
            try:
                Handler.agent.reconcile()
            except Exception:
                # Keep serving existing accounts and retry on the next pass;
                # no subprocess/Filesystem error may kill expiry enforcement.
                continue

    threading.Thread(target=maintain_accounts, name="masterdnsvpn-reconciler", daemon=True).start()
    listen = os.environ.get("MASTERDNSVPN_AGENT_LISTEN", "127.0.0.1:9090")
    host, port_text = listen.rsplit(":", 1)
    ipaddress.ip_address(host)
    max_concurrent = bounded_integer("MASTERDNSVPN_HTTP_MAX_CONCURRENT", 8, 1, 64)
    server = BoundedThreadingHTTPServer((host, int(port_text)), Handler, max_concurrent)
    try:
        server.serve_forever()
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
