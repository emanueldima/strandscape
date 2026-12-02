"""Serve web/ on localhost, e.g. `python3 tools/serve.py 8080`."""

import functools
import sys
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer


class Handler(SimpleHTTPRequestHandler):
    def end_headers(self):
        # Revalidate every file, so a reload never mixes old scripts with a new page.
        self.send_header("Cache-Control", "no-cache")
        super().end_headers()


handler = functools.partial(Handler, directory="web")
ThreadingHTTPServer(("", int(sys.argv[1])), handler).serve_forever()
