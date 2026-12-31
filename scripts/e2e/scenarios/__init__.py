"""The scenarios. Every public function in these modules is one.

A scenario takes a `Session` (harness.py) and raises when siggy misbehaves. Its
docstring's first line says what must work.
"""

import importlib

MODULES = ("messages", "groups", "phone", "polls", "failures", "quitting", "profile", "headless")


def collect():
    """{name: function} of all scenarios, in file order."""
    found = {}
    for module_name in MODULES:
        module = importlib.import_module(f"{__name__}.{module_name}")
        for name, value in vars(module).items():
            is_scenario = callable(value) and getattr(value, "__module__", None) == module.__name__
            if is_scenario and not name.startswith("_"):
                if name in found:
                    raise ValueError(f"two scenarios are called {name}")
                found[name] = value
    return found
