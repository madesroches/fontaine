#!/usr/bin/env python3
"""Serve the docs site from the working tree, rebuilding on every save.

Usage: python3 docs/serve.py [--port PORT] [--open]

Needs mdbook on PATH (cargo install mdbook --version 0.5.4, the version CI uses).
"""

import argparse
import shutil
import signal
import subprocess
import sys
import tempfile
from pathlib import Path


def main() -> int:
    parser = argparse.ArgumentParser(description="Serve the Fontaine docs locally.")
    parser.add_argument("--port", type=int, default=3000, help="port to listen on (default 3000)")
    parser.add_argument("--open", action="store_true", help="open the site in a browser")
    args = parser.parse_args()

    mdbook = shutil.which("mdbook")
    if mdbook is None:
        print(
            "serve.py: mdbook not found; install it with: cargo install mdbook --version 0.5.4",
            file=sys.stderr,
        )
        return 1

    docs = Path(__file__).resolve().parent
    # Build outside docs/: mdBook copies everything under its source into the site, so output
    # written inside docs/ would be copied back into itself on every rebuild.
    with tempfile.TemporaryDirectory(prefix="fontaine-docs-") as out:
        cmd = [mdbook, "serve", str(docs), "--port", str(args.port), "--dest-dir", out]
        if args.open:
            cmd.append("--open")
        print(f"serve.py: http://localhost:{args.port} (Ctrl+C to stop)", flush=True)
        child = subprocess.Popen(cmd)
        # Stop mdbook before the build directory is removed, whether we are interrupted from the
        # terminal or sent SIGTERM; otherwise it can outlive us and leave its output behind.
        signal.signal(signal.SIGTERM, lambda *_: child.terminate())
        try:
            return child.wait()
        except KeyboardInterrupt:
            child.terminate()
            child.wait()
            return 130


if __name__ == "__main__":
    sys.exit(main())
