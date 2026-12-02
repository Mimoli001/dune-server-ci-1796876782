#!/usr/bin/env python3
"""Minimal contract fake for local backend smoke tests; never used in production."""
from http.server import BaseHTTPRequestHandler, HTTPServer
import json

class Handler(BaseHTTPRequestHandler):
    def reply(self, payload, cookie=False):
        body = json.dumps(payload).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        if cookie:
            self.send_header('Set-Cookie', '3x-ui=test-session; HttpOnly')
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        length = int(self.headers.get('Content-Length', '0'))
        self.rfile.read(length)
        if self.path == '/login':
            return self.reply({'success': True}, cookie=True)
        if self.path.endswith('/delClient/test') or self.path.endswith('/resetClientTraffic/test'):
            return self.reply({'success': True})
        return self.reply({'success': True, 'msg': ''})

    def do_GET(self):
        if 'getClientTraffics' in self.path:
            return self.reply({'success': True, 'obj': {'up': 0, 'down': 0}})
        self.reply({'success': True, 'obj': []})

    def log_message(self, *_):
        pass

HTTPServer(('127.0.0.1', 12053), Handler).serve_forever()
