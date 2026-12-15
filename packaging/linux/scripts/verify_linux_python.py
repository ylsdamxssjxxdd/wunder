"""Run with the staged interpreter, not the builder's system Python."""
import importlib
import json
import os
import platform
import sys
from importlib.metadata import version
from pathlib import Path


def verify(root):
    source = Path(__file__).resolve().parent
    manifest = json.loads((source / 'linux-supplement-manifest.json').read_text(encoding='utf-8'))
    profile = manifest['python']
    metadata = json.loads((root / 'wunder-linux-supplement.json').read_text(encoding='utf-8'))
    home = (root / manifest['layout']['pythonRoot']).resolve()
    if Path(sys.prefix).resolve() != home or platform.python_version() != profile['version']:
        raise SystemExit('unexpected Python runtime: %s %s' % (sys.prefix, platform.python_version()))
    arch = {'x86_64': 'amd64', 'aarch64': 'arm64'}.get(platform.machine())
    if metadata['arch'] != arch or metadata['python']['version'] != profile['version']:
        raise SystemExit('wrong Python architecture/version in supplement metadata')
    for entry in metadata['python']['packages']:
        name, expected = entry.split('==', 1)
        if version(name) != expected:
            raise SystemExit('installed package differs from lock: ' + entry)
    for module in profile['validateImports']:
        importlib.import_module(module)
    from typing import Annotated
    import aiohttp
    import cv2
    import numpy
    import psutil
    import websocket
    if not (Annotated and aiohttp.ClientSession and websocket.WebSocket and psutil.Process().pid):
        raise SystemExit('supplement API probe failed')
    # Catch a wheel tagged abi3 but actually built against the NumPy 1 ABI.
    cv2.cvtColor(numpy.zeros((2, 2, 3), dtype=numpy.uint8), cv2.COLOR_BGR2GRAY)
    if (home / 'ms-playwright').exists():
        raise SystemExit('unexpected second browser registry')
    if metadata['browser']['bundled']:
        os.environ['PLAYWRIGHT_BROWSERS_PATH'] = str(root / manifest['layout']['browserRoot'])
        os.environ.pop('PLAYWRIGHT_NODEJS_PATH', None)
        from playwright.sync_api import sync_playwright
        # Starting the driver (no browser/window/network) exercises its own ELF ABI.
        with sync_playwright() as api:
            expected = (root / metadata['browser']['executable']).resolve(strict=True)
            if Path(api.chromium.executable_path).resolve(strict=True) != expected:
                raise SystemExit('Playwright resolves a different browser registry')
    print('Validated Python', profile['version'], arch, len(metadata['python']['packages']), 'packages')


if __name__ == '__main__':
    verify(Path(sys.argv[1]).resolve())
