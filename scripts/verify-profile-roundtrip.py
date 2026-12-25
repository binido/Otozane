"""Checks that the service preserves unavailable effects from 0.6.1 profiles."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "crates/otozane-service/tests/fixtures/profiles-v0.6.1"


def request(command, expected="ok", **args):
    response = subprocess.run(
        [sys.executable, ROOT / "scripts/ipc.py", json.dumps(dict(cmd=command, **args))],
        capture_output=True,
        check=True,
        text=True,
        timeout=10,
    )
    result = json.loads(response.stdout)
    if result["type"] != expected:
        sys.exit(f"{command}: expected {expected}, got {result}")
    return result


with tempfile.TemporaryDirectory() as missing:
    for file in (
        "legacy-jsfx.toml",
        "legacy-vst3.toml",
        "linux-jsfx.toml",
        "linux-vst3.toml",
        "macos-jsfx.toml",
    ):
        fixture = FIXTURES / file
        with fixture.open("rb") as source:
            profile = tomllib.load(source)
        for effect in profile["chain"]:
            effect["plugin"]["path"] = str(Path(missing) / Path(effect["plugin"]["path"]).name)
            effect["params"]["unknown-param"] = 0.125
        incoming, saved, imported = [f"{fixture.stem}-{stage}" for stage in ("input", "saved", "export")]

        request("import_profile", name=incoming, profile=profile)
        request("load_profile", name=incoming)
        status = request("status", "status")
        if status["chain"] != profile["chain"]:
            sys.exit(f"{fixture.name}: loaded chain changed")
        if len(status["effects"]) != len(profile["chain"]) or not all(
            e.get("error") for e in status["effects"]
        ):
            sys.exit(f"{fixture.name}: expected an unavailable plugin error for each slot")

        request("save_profile_as", name=saved)
        request("load_profile", name=incoming)
        export = request("get_profile", "profile", name=saved)["profile"]
        request("import_profile", name=imported, profile=export)
        request("load_profile", name=imported)
        restored = request("get_profile", "profile", name=imported)["profile"]
        if export != profile or restored != profile:
            sys.exit(f"{fixture.name}: saved or reimported effect data changed")
        print(f"Verified unavailable plugin round trip for {fixture.name}")
