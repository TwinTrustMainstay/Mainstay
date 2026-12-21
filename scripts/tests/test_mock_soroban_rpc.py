#!/usr/bin/env python3
"""Tests for scripts/mock-soroban-rpc.py (#2027).

The mock RPC server is used by other offline tests, so its routing and error
responses are checked here against a real HTTP server bound to an ephemeral port.
"""

import http.client
import importlib.util
import json
from pathlib import Path
import tempfile
import threading
import unittest
from http.server import ThreadingHTTPServer


ROOT = Path(__file__).resolve().parents[2]
RPC_MODULE_PATH = ROOT / "scripts" / "mock-soroban-rpc.py"
FIXTURE_PATH = ROOT / "scripts" / "mock-soroban-rpc-fixture.json"


def load_rpc_module():
    spec = importlib.util.spec_from_file_location("mock_soroban_rpc", RPC_MODULE_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"Unable to load RPC mock from {RPC_MODULE_PATH}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


RPC = load_rpc_module()

CONFIGURED = {
    "getHealth": {"status": "healthy"},
    "getLedgerEntries": {"entries": ["entry-1"]},
}


class MockRpcServerTest(unittest.TestCase):
    def setUp(self):
        self.server = ThreadingHTTPServer(
            ("127.0.0.1", 0), RPC.make_handler(dict(CONFIGURED))
        )
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)

    def send(self, method, path, body=None, headers=None):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            conn.request(method, path, body=body, headers=headers or {})
            response = conn.getresponse()
            raw = response.read()
            return response.status, json.loads(raw) if raw else None
        finally:
            conn.close()

    def rpc(self, payload):
        body = payload if isinstance(payload, bytes) else json.dumps(payload).encode()
        return self.send(
            "POST",
            "/soroban/rpc",
            body=body,
            headers={"Content-Type": "application/json", "Content-Length": str(len(body))},
        )

    # ── GET routing ──────────────────────────────────────────────

    def test_health_endpoint_reports_healthy(self):
        status, payload = self.send("GET", "/health")
        self.assertEqual(status, 200)
        self.assertEqual(payload, {"status": "healthy"})

    def test_unknown_get_path_returns_404(self):
        status, payload = self.send("GET", "/nope")
        self.assertEqual(status, 404)
        self.assertEqual(payload, {"error": "not found"})

    # ── POST routing ─────────────────────────────────────────────

    def test_configured_method_returns_its_result_and_echoes_id(self):
        status, payload = self.rpc({"jsonrpc": "2.0", "id": 7, "method": "getLedgerEntries"})
        self.assertEqual(status, 200)
        self.assertEqual(payload["jsonrpc"], "2.0")
        self.assertEqual(payload["id"], 7)
        self.assertEqual(payload["result"], {"entries": ["entry-1"]})
        self.assertNotIn("error", payload)

    def test_string_ids_are_echoed_unchanged(self):
        _, payload = self.rpc({"jsonrpc": "2.0", "id": "abc", "method": "getHealth"})
        self.assertEqual(payload["id"], "abc")
        self.assertEqual(payload["result"], {"status": "healthy"})

    def test_unconfigured_method_returns_method_not_found_error(self):
        status, payload = self.rpc({"jsonrpc": "2.0", "id": 3, "method": "sendTransaction"})
        self.assertEqual(status, 200)
        self.assertEqual(payload["id"], 3)
        self.assertEqual(payload["error"]["code"], -32601)
        self.assertEqual(payload["error"]["message"], "method not configured: sendTransaction")
        self.assertNotIn("result", payload)

    def test_post_to_wrong_path_returns_404(self):
        status, payload = self.send(
            "POST",
            "/other",
            body=b"{}",
            headers={"Content-Length": "2"},
        )
        self.assertEqual(status, 404)
        self.assertEqual(payload, {"error": "not found"})

    # ── POST error responses ─────────────────────────────────────

    def test_malformed_json_returns_400_invalid_request(self):
        status, payload = self.rpc(b"{not json")
        self.assertEqual(status, 400)
        self.assertEqual(payload["jsonrpc"], "2.0")
        self.assertIsNone(payload["id"])
        self.assertEqual(payload["error"]["code"], -32600)

    def test_missing_content_length_returns_400(self):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            conn.putrequest("POST", "/soroban/rpc", skip_accept_encoding=True)
            conn.endheaders()
            response = conn.getresponse()
            payload = json.loads(response.read())
        finally:
            conn.close()
        self.assertEqual(response.status, 400)
        self.assertEqual(payload["error"]["code"], -32600)

    def test_non_object_json_body_returns_400_invalid_request(self):
        status, payload = self.rpc(b"[1, 2, 3]")
        self.assertEqual(status, 400)
        self.assertEqual(payload["error"]["code"], -32600)


class FixtureLoadingTest(unittest.TestCase):
    def test_no_fixture_uses_default_responses(self):
        self.assertEqual(RPC.load_responses(None), RPC.DEFAULT_RESPONSES)

    def test_repository_fixture_loads_as_object(self):
        responses = RPC.load_responses(FIXTURE_PATH)
        self.assertIn("getHealth", responses)
        self.assertIn("getLatestLedger", responses)

    def test_non_object_fixture_is_rejected(self):
        with tempfile.TemporaryDirectory(prefix="mock-rpc-fixture-") as temp_dir:
            fixture = Path(temp_dir) / "list.json"
            fixture.write_text("[1, 2]", encoding="utf-8")
            with self.assertRaises(ValueError):
                RPC.load_responses(fixture)


if __name__ == "__main__":
    unittest.main()
