"""Default Chromium to the browser selected by wunder, only in its embedded Python."""

import os
import sys
from importlib.machinery import PathFinder, SourceFileLoader


def _with_default(launch):
    from functools import wraps
    from inspect import iscoroutinefunction

    def options(browser, kwargs):
        if (browser.name == "chromium" and not kwargs.get("executable_path")
                and not kwargs.get("channel") and not os.getenv("PLAYWRIGHT_BROWSERS_PATH")):
            path = os.getenv("WUNDER_BROWSER_BIN")
            if path and os.path.isfile(path):
                kwargs["executable_path"] = path
        return kwargs

    @wraps(launch)
    def sync(browser, *args, **kwargs):
        return launch(browser, *args, **options(browser, kwargs))

    @wraps(launch)
    async def asynchronous(browser, *args, **kwargs):
        return await launch(browser, *args, **options(browser, kwargs))

    return asynchronous if iscoroutinefunction(launch) else sync


# Do not import Playwright (and its async runtime) at every Python startup.
# Only wrap the two public APIs, leaving the installed wheel and driver intact.
class _ApiLoader(SourceFileLoader):
    def exec_module(self, module):
        super().exec_module(module)
        cls = module.BrowserType
        for name in ("launch", "launch_persistent_context"):
            method = getattr(cls, name)
            if not getattr(method, "_wunder_default", False):
                wrapped = _with_default(method)
                wrapped._wunder_default = True
                setattr(cls, name, wrapped)


class _ApiFinder:
    @staticmethod
    def find_spec(fullname, path=None, target=None):
        if fullname not in ("playwright.sync_api", "playwright.async_api"):
            return None
        spec = PathFinder.find_spec(fullname, path)
        if spec and isinstance(spec.loader, SourceFileLoader):
            spec.loader = _ApiLoader(fullname, spec.origin)
            return spec
        return None


if os.getenv("WUNDER_BROWSER_BIN") and not os.getenv("PLAYWRIGHT_BROWSERS_PATH"):
    sys.meta_path.insert(0, _ApiFinder)
