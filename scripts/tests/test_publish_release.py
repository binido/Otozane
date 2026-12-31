import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest

REPO_ROOT = Path(__file__).resolve().parents[2]
PUBLISHER = REPO_ROOT / "scripts" / "publish-release.py"
PKGBUILD_TEMPLATE = REPO_ROOT / "packaging" / "linux" / "PKGBUILD.in"

FAKE_GH_SOURCE = """#!/usr/bin/env python3
import hashlib
import json
import os
from pathlib import Path
import sys

STATE_PATH = Path(os.environ["FAKE_GH_STATE"])
BLOBS_DIR = Path(os.environ["FAKE_GH_BLOBS"])


def load_state():
    return json.loads(STATE_PATH.read_text(encoding="utf-8"))


def save_state(state):
    STATE_PATH.write_text(json.dumps(state, indent=2), encoding="utf-8")


def record(state, kind, **extra):
    state["calls"].append({"kind": kind, **extra})


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def find_release(state, tag):
    matches = [r for r in state["releases"] if r["tag_name"] == tag]
    return matches[0] if matches else None


def handle_api(args, state):
    method = "GET"
    headers = []
    fields = []
    slurp = False
    endpoint = None
    i = 0
    while i < len(args):
        arg = args[i]
        if arg == "-X":
            method = args[i + 1]
            i += 2
        elif arg == "-H":
            headers.append(args[i + 1])
            i += 2
        elif arg in ("-F", "-f"):
            fields.append(args[i + 1])
            i += 2
        elif arg == "--paginate":
            i += 1
        elif arg == "--slurp":
            slurp = True
            i += 1
        else:
            endpoint = arg
            i += 1

    if endpoint is None:
        sys.stderr.write("missing endpoint\\n")
        return 1

    if method == "GET" and endpoint.endswith("/releases?per_page=100"):
        record(state, "list_releases")
        releases = state["releases"]
        created_any = any(c["kind"] == "create_release" for c in state["calls"])
        hide_left = int(state.get("hide_created_draft_list_calls", 0))
        if created_any and hide_left > 0:
            state["hide_created_draft_list_calls"] = hide_left - 1
            releases = [r for r in releases if not r.get("draft", False)]
        save_state(state)
        payload = [releases] if slurp else releases
        sys.stdout.write(json.dumps(payload))
        return 0

    if method == "GET" and "/releases/assets/" not in endpoint and "/releases/" in endpoint:
        release_id = int(endpoint.rsplit("/", 1)[1])
        record(state, "get_release", release_id=release_id)
        promote_on = state.get("promote_on_get_release_call")
        if promote_on is not None:
            get_count = sum(1 for c in state["calls"] if c["kind"] == "get_release")
            if get_count >= promote_on:
                for rel in state["releases"]:
                    if rel["id"] == release_id:
                        rel["draft"] = False
        save_state(state)
        for rel in state["releases"]:
            if rel["id"] == release_id:
                sys.stdout.write(json.dumps(rel))
                return 0
        sys.stderr.write(f"release {release_id} not found\\n")
        return 1

    if method == "GET" and "/releases/assets/" in endpoint:
        asset_id = int(endpoint.rsplit("/", 1)[1])
        record(state, "download_asset", asset_id=asset_id)
        save_state(state)
        for rel in state["releases"]:
            for asset in rel["assets"]:
                if asset["id"] == asset_id:
                    corrupt_map = state.get("corrupt_on_download", {})
                    if asset["name"] in corrupt_map:
                        sys.stdout.buffer.write(corrupt_map[asset["name"]].encode("utf-8"))
                        return 0
                    blob = BLOBS_DIR / asset["blob"]
                    sys.stdout.buffer.write(blob.read_bytes())
                    return 0
        sys.stderr.write(f"asset {asset_id} not found\\n")
        return 1

    if method == "DELETE" and "/releases/assets/" in endpoint:
        asset_id = int(endpoint.rsplit("/", 1)[1])
        record(state, "delete_asset", asset_id=asset_id)
        for rel in state["releases"]:
            before = len(rel["assets"])
            rel["assets"] = [a for a in rel["assets"] if a["id"] != asset_id]
            if len(rel["assets"]) != before:
                save_state(state)
                return 0
        sys.stderr.write(f"asset {asset_id} not found\\n")
        return 1

    if method == "PATCH" and "/releases/" in endpoint:
        release_id = int(endpoint.rsplit("/", 1)[1])
        parsed = {}
        for field in fields:
            key, value = field.split("=", 1)
            if value == "false":
                parsed[key] = False
            elif value == "true":
                parsed[key] = True
            elif value.startswith("@"):
                parsed[key] = Path(value[1:]).read_text(encoding="utf-8")
            else:
                parsed[key] = value
        record(state, "patch_release", release_id=release_id, fields=parsed)
        for rel in state["releases"]:
            if rel["id"] == release_id:
                rel.update(parsed)
                save_state(state)
                sys.stdout.write(json.dumps(rel))
                return 0
        sys.stderr.write(f"release {release_id} not found\\n")
        return 1

    sys.stderr.write(f"unsupported api call: {method} {endpoint}\\n")
    return 1


def handle_release(args, state):
    subcmd = args[0]
    rest = args[1:]
    if subcmd == "create":
        tag = rest[0]
        draft = "--draft" in rest
        title = rest[rest.index("--title") + 1] if "--title" in rest else ""
        notes_file = Path(rest[rest.index("--notes-file") + 1])
        release_id = state["next_release_id"]
        state["next_release_id"] += 1
        rel = {
            "id": release_id,
            "tag_name": tag,
            "name": title,
            "draft": draft,
            "body": notes_file.read_text(encoding="utf-8"),
            "assets": [],
        }
        state["releases"].append(rel)
        record(state, "create_release", tag=tag, name=title, draft=draft)
        save_state(state)
        return 0

    if subcmd == "upload":
        tag = rest[0]
        file_path = Path(rest[-1])
        rel = find_release(state, tag)
        if rel is None:
            sys.stderr.write(f"release {tag} not found\\n")
            return 1

        record(state, "upload_asset", tag=tag, name=file_path.name)

        fail_on = state.get("fail_upload_on_name")
        if fail_on == file_path.name:
            if state.get("leave_starter_on_fail"):
                asset_id = state["next_asset_id"]
                state["next_asset_id"] += 1
                blob_name = f"asset-{asset_id}"
                (BLOBS_DIR / blob_name).write_bytes(b"partial")
                rel["assets"].append(
                    {
                        "id": asset_id,
                        "name": file_path.name,
                        "size": 7,
                        "state": "starter",
                        "blob": blob_name,
                    }
                )
            save_state(state)
            sys.stderr.write(f"simulated interrupted upload for {file_path.name}\\n")
            return 1

        data = file_path.read_bytes()
        asset_id = state["next_asset_id"]
        state["next_asset_id"] += 1
        blob_name = f"asset-{asset_id}"
        (BLOBS_DIR / blob_name).write_bytes(data)
        entry = {
            "id": asset_id,
            "name": file_path.name,
            "size": len(data),
            "state": "uploaded",
            "blob": blob_name,
        }
        if state.get("emit_digest", True):
            entry["digest"] = f"sha256:{sha256_bytes(data)}"

        drop_name = state.get("drop_asset_after_upload")
        if drop_name != file_path.name:
            rel["assets"].append(entry)
        save_state(state)
        return 0

    sys.stderr.write(f"unsupported release subcommand: {subcmd}\\n")
    return 1


def main():
    state = load_state()
    args = sys.argv[1:]
    if not args:
        return 1
    if args[0] == "api":
        return handle_api(args[1:], state)
    if args[0] == "release":
        return handle_release(args[1:], state)
    sys.stderr.write(f"unsupported gh command: {args}\\n")
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
"""


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class PublishReleaseHarness:
    """Disposable local test environment with a mocked gh CLI."""

    def __init__(self, root: Path, version: str = "0.7.0") -> None:
        self.root = root
        self.version = version
        self.tag = f"v{version}"
        self.repo = "binido/Otozane"
        self.dist = root / "dist"
        self.dist.mkdir()
        self.notes = root / "notes.md"
        self.notes.write_text(f"### {version}\n\n- Test release notes.\n", encoding="utf-8")
        self.blobs = root / "blobs"
        self.blobs.mkdir()
        self.state_path = root / "gh_state.json"
        self.gh_path = root / "fake-gh"
        self.gh_path.write_text(FAKE_GH_SOURCE, encoding="utf-8")
        self.gh_path.chmod(self.gh_path.stat().st_mode | stat.S_IXUSR)
        self.write_state(
            {
                "next_release_id": 100,
                "next_asset_id": 1000,
                "releases": [],
                "calls": [],
                "emit_digest": True,
            }
        )

    def write_platform_assets(self) -> None:
        v = self.version
        payloads = {
            f"otozane-{v}-1.x86_64.rpm": f"rpm-x86_64-{v}\n".encode(),
            f"otozane-v{v}-linux-x86_64.tar.gz": f"tar-x86_64-{v}\n".encode(),
            f"otozane-v{v}-macos-arm64.dmg": f"dmg-arm64-{v}\n".encode(),
            f"otozane_{v}-1_amd64.deb": f"deb-amd64-{v}\n".encode(),
        }
        for name, content in payloads.items():
            (self.dist / name).write_bytes(content)

    def read_state(self) -> dict:
        return json.loads(self.state_path.read_text(encoding="utf-8"))

    def write_state(self, state: dict) -> None:
        self.state_path.write_text(json.dumps(state, indent=2), encoding="utf-8")

    def run_prepare(self) -> subprocess.CompletedProcess:
        return subprocess.run(
            [
                sys.executable,
                str(PUBLISHER),
                "prepare",
                "--tag",
                self.tag,
                "--dist",
                str(self.dist),
                "--pkgbuild-template",
                str(PKGBUILD_TEMPLATE),
            ],
            capture_output=True,
            text=True,
            timeout=10,
        )

    def run_publish(self, dry_run: bool = False) -> subprocess.CompletedProcess:
        cmd = [
            sys.executable,
            str(PUBLISHER),
            "publish",
            "--repo",
            self.repo,
            "--tag",
            self.tag,
            "--dist",
            str(self.dist),
            "--notes-file",
            str(self.notes),
            "--gh",
            str(self.gh_path),
        ]
        if dry_run:
            cmd.append("--dry-run")
        env = dict(os.environ)
        env["FAKE_GH_STATE"] = str(self.state_path)
        env["FAKE_GH_BLOBS"] = str(self.blobs)
        env["OTOZANE_DRAFT_RELOAD_DELAY_SECONDS"] = "0"
        return subprocess.run(cmd, capture_output=True, text=True, env=env, timeout=10)


class PublishReleaseTests(unittest.TestCase):
    def test_fresh_prepare_and_publish_stages_draft_verifies_and_promotes(self):
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()

            prep = env.run_prepare()
            self.assertEqual(prep.returncode, 0, prep.stdout + prep.stderr)
            self.assertTrue((env.dist / "PKGBUILD").is_file())
            self.assertTrue((env.dist / "SHA256SUMS").is_file())
            self.assertNotIn("SHA256SUMS", prep.stdout)

            pub = env.run_publish()
            self.assertEqual(pub.returncode, 0, pub.stdout + pub.stderr)

            state = env.read_state()
            self.assertEqual(len(state["releases"]), 1)
            rel = state["releases"][0]
            self.assertFalse(rel["draft"])
            self.assertEqual(rel["name"], env.tag)
            self.assertEqual(len(rel["assets"]), 6)

            call_kinds = [c["kind"] for c in state["calls"]]
            self.assertEqual(call_kinds.count("create_release"), 1)
            self.assertEqual(call_kinds.count("upload_asset"), 6)
            self.assertEqual(call_kinds.count("download_asset"), 6)
            self.assertEqual(call_kinds[-1], "patch_release")
            self.assertEqual(state["calls"][-1]["fields"], {"draft": False})

            uploads = [c["name"] for c in state["calls"] if c["kind"] == "upload_asset"]
            self.assertEqual(uploads[-1], "SHA256SUMS")

    def test_missing_local_asset_fails_before_touching_github(self):
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            (env.dist / "otozane-v0.7.0-macos-arm64.dmg").unlink()

            prep = env.run_prepare()
            self.assertNotEqual(prep.returncode, 0)
            self.assertIn("Missing local platform assets", prep.stderr)
            self.assertIn("otozane-v0.7.0-macos-arm64.dmg", prep.stderr)

            # Also test publish directly when an expected local asset is deleted after prepare.
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)
            (env.dist / "otozane_0.7.0-1_amd64.deb").unlink()

            pub = env.run_publish()
            self.assertNotEqual(pub.returncode, 0)
            self.assertIn("Missing local release assets", pub.stderr)
            self.assertEqual(env.read_state()["calls"], [])

    def test_mismatched_local_checksum_fails_before_touching_github(self):
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)

            (env.dist / "otozane-v0.7.0-macos-arm64.dmg").write_bytes(b"tampered-dmg")
            pub = env.run_publish()
            self.assertNotEqual(pub.returncode, 0)
            self.assertIn("Local SHA256SUMS mismatch", pub.stderr)
            self.assertEqual(env.read_state()["calls"], [])

    def test_interrupted_upload_leaves_draft_and_resume_skips_verified_assets(self):
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)

            state = env.read_state()
            state["fail_upload_on_name"] = "otozane-v0.7.0-linux-x86_64.tar.gz"
            state["leave_starter_on_fail"] = True
            env.write_state(state)

            first = env.run_publish()
            self.assertNotEqual(first.returncode, 0)
            self.assertIn("simulated interrupted upload", first.stderr)

            mid = env.read_state()
            self.assertEqual(len(mid["releases"]), 1)
            self.assertTrue(mid["releases"][0]["draft"])
            first_uploads = [c["name"] for c in mid["calls"] if c["kind"] == "upload_asset"]
            # PKGBUILD and x86_64.rpm succeeded; linux-x86_64.tar.gz failed as starter.
            self.assertEqual(
                first_uploads,
                [
                    "PKGBUILD",
                    "otozane-0.7.0-1.x86_64.rpm",
                    "otozane-v0.7.0-linux-x86_64.tar.gz",
                ],
            )

            # Clear simulated outage and call log, then resume.
            mid["fail_upload_on_name"] = None
            mid["leave_starter_on_fail"] = False
            mid["calls"] = []
            env.write_state(mid)

            second = env.run_publish()
            self.assertEqual(second.returncode, 0, second.stdout + second.stderr)

            final = env.read_state()
            self.assertEqual(len(final["releases"]), 1)
            self.assertFalse(final["releases"][0]["draft"])

            # Existing draft was reused without recreating, and the 2 verified assets were not re-uploaded.
            self.assertEqual([c for c in final["calls"] if c["kind"] == "create_release"], [])
            resumed_uploads = [c["name"] for c in final["calls"] if c["kind"] == "upload_asset"]
            for kept in (
                "PKGBUILD",
                "otozane-0.7.0-1.x86_64.rpm",
            ):
                self.assertNotIn(kept, resumed_uploads)
            self.assertIn("otozane-v0.7.0-linux-x86_64.tar.gz", resumed_uploads)
            self.assertEqual(len(resumed_uploads), 4)
            self.assertEqual(len([c for c in final["calls"] if c["kind"] == "delete_asset"]), 1)

    def test_reconciles_corrupt_and_stray_draft_assets_without_digest_metadata(self):
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)

            good_bytes = (env.dist / "otozane-0.7.0-1.x86_64.rpm").read_bytes()
            corrupt_target = (env.dist / "otozane-v0.7.0-macos-arm64.dmg").read_bytes()
            corrupt_bytes = b"X" * len(corrupt_target)  # same size, wrong bytes

            (env.blobs / "good").write_bytes(good_bytes)
            (env.blobs / "corrupt").write_bytes(corrupt_bytes)
            (env.blobs / "stray").write_bytes(b"stray")

            state = env.read_state()
            state["emit_digest"] = False
            state["releases"].append(
                {
                    "id": 50,
                    "tag_name": env.tag,
                    "draft": True,
                    "body": "stale notes",
                    "assets": [
                        {
                            "id": 501,
                            "name": "otozane-0.7.0-1.x86_64.rpm",
                            "size": len(good_bytes),
                            "state": "uploaded",
                            "blob": "good",
                        },
                        {
                            "id": 502,
                            "name": "otozane-v0.7.0-macos-arm64.dmg",
                            "size": len(corrupt_bytes),
                            "state": "uploaded",
                            "blob": "corrupt",
                        },
                        {
                            "id": 503,
                            "name": "unexpected.txt",
                            "size": 5,
                            "state": "uploaded",
                            "blob": "stray",
                        },
                    ],
                }
            )
            env.write_state(state)

            pub = env.run_publish()
            self.assertEqual(pub.returncode, 0, pub.stdout + pub.stderr)

            final = env.read_state()
            rel = final["releases"][0]
            self.assertFalse(rel["draft"])
            self.assertEqual(rel["name"], env.tag)
            self.assertEqual(rel["body"], env.notes.read_text(encoding="utf-8"))
            self.assertEqual(len(rel["assets"]), 6)
            self.assertNotIn("unexpected.txt", [a["name"] for a in rel["assets"]])

            deleted_ids = [c["asset_id"] for c in final["calls"] if c["kind"] == "delete_asset"]
            self.assertCountEqual(deleted_ids, [502, 503])

            uploads = [c["name"] for c in final["calls"] if c["kind"] == "upload_asset"]
            self.assertNotIn("otozane-0.7.0-1.x86_64.rpm", uploads)
            self.assertIn("otozane-v0.7.0-macos-arm64.dmg", uploads)

    def test_remote_checksum_mismatch_or_missing_asset_blocks_publish(self):
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)

            # Scenario A: remote asset bytes corrupted on download -> must NOT publish draft.
            state = env.read_state()
            state["corrupt_on_download"] = {"otozane-v0.7.0-macos-arm64.dmg": "corrupted-bytes!"}
            env.write_state(state)

            pub = env.run_publish()
            self.assertNotEqual(pub.returncode, 0)
            self.assertIn("checksum mismatch against remote SHA256SUMS", pub.stderr)
            final = env.read_state()
            self.assertTrue(final["releases"][0]["draft"])
            self.assertEqual([c for c in final["calls"] if c["kind"] == "patch_release"], [])

        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)

            # Scenario B: uploaded asset missing on remote refresh -> must NOT publish draft.
            state = env.read_state()
            state["drop_asset_after_upload"] = "otozane_0.7.0-1_amd64.deb"
            env.write_state(state)

            pub = env.run_publish()
            self.assertNotEqual(pub.returncode, 0)
            self.assertIn("Missing remote release assets", pub.stderr)
            self.assertIn("otozane_0.7.0-1_amd64.deb", pub.stderr)
            final = env.read_state()
            self.assertTrue(final["releases"][0]["draft"])
            self.assertEqual([c for c in final["calls"] if c["kind"] == "patch_release"], [])

    def test_rerun_on_already_published_release_is_non_destructive(self):
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)
            self.assertEqual(env.run_publish().returncode, 0)

            # Clear call log and rerun with identical local artifacts: succeeds with zero mutations.
            state = env.read_state()
            state["calls"] = []
            env.write_state(state)

            rerun_ok = env.run_publish()
            self.assertEqual(rerun_ok.returncode, 0, rerun_ok.stdout + rerun_ok.stderr)
            self.assertIn("already published", rerun_ok.stdout)
            calls = env.read_state()["calls"]
            mutating = {"create_release", "upload_asset", "delete_asset", "patch_release"}
            self.assertEqual([c for c in calls if c["kind"] in mutating], [])

            # Now change a local artifact and re-prepare: rerun must fail WITHOUT mutating GitHub.
            (env.dist / "otozane-v0.7.0-macos-arm64.dmg").write_bytes(b"different-rebuild\n")
            self.assertEqual(env.run_prepare().returncode, 0)
            state = env.read_state()
            state["calls"] = []
            env.write_state(state)

            rerun_diff = env.run_publish()
            self.assertNotEqual(rerun_diff.returncode, 0)
            self.assertIn("Refusing to modify already-published release", rerun_diff.stderr)
            calls_after_diff = env.read_state()["calls"]
            self.assertEqual([c for c in calls_after_diff if c["kind"] in mutating], [])

    def test_dry_run_makes_no_mutations(self):
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)

            dry = env.run_publish(dry_run=True)
            self.assertEqual(dry.returncode, 0, dry.stdout + dry.stderr)
            self.assertIn("[dry-run] Would create draft release v0.7.0", dry.stdout)
            state = env.read_state()
            self.assertEqual(state["releases"], [])
            mutating = {"create_release", "upload_asset", "delete_asset", "patch_release"}
            self.assertEqual([c for c in state["calls"] if c["kind"] in mutating], [])

    def test_draft_promoted_before_mutation_aborts_without_mutating(self):
        # Case 1: Draft transitions to published right after initial read, before any delete/upload.
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)

            (env.blobs / "stale").write_bytes(b"stale")
            state = env.read_state()
            state["promote_on_get_release_call"] = 1
            state["releases"].append(
                {
                    "id": 77,
                    "tag_name": env.tag,
                    "name": env.tag,
                    "draft": True,
                    "body": env.notes.read_text(encoding="utf-8"),
                    "assets": [
                        {
                            "id": 771,
                            "name": "otozane-v0.7.0-macos-arm64.dmg",
                            "size": 5,
                            "state": "starter",
                            "blob": "stale",
                        },
                        {
                            "id": 772,
                            "name": "stray.txt",
                            "size": 5,
                            "state": "uploaded",
                            "blob": "stale",
                        },
                    ],
                }
            )
            env.write_state(state)

            pub = env.run_publish()
            self.assertNotEqual(pub.returncode, 0)
            self.assertIn("release is no longer a draft", pub.stderr)

            final = env.read_state()
            mutating = {"create_release", "upload_asset", "delete_asset", "patch_release"}
            self.assertEqual([c for c in final["calls"] if c["kind"] in mutating], [])
            self.assertEqual(len(final["releases"][0]["assets"]), 2)

        # Case 2: Draft transitions to published partway through uploads (before the 2nd upload).
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)

            state = env.read_state()
            state["promote_on_get_release_call"] = 2
            state["releases"].append(
                {
                    "id": 78,
                    "tag_name": env.tag,
                    "name": env.tag,
                    "draft": True,
                    "body": env.notes.read_text(encoding="utf-8"),
                    "assets": [],
                }
            )
            env.write_state(state)

            pub = env.run_publish()
            self.assertNotEqual(pub.returncode, 0)
            self.assertIn("release is no longer a draft", pub.stderr)

            final = env.read_state()
            uploads = [c["name"] for c in final["calls"] if c["kind"] == "upload_asset"]
            self.assertEqual(len(uploads), 1)
            self.assertEqual([c for c in final["calls"] if c["kind"] == "patch_release"], [])

    def test_created_draft_reload_retries_on_list_lag(self):
        # Case 1: Newly created draft is missing from the first two list responses, then appears.
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)

            state = env.read_state()
            state["hide_created_draft_list_calls"] = 2
            env.write_state(state)

            pub = env.run_publish()
            self.assertEqual(pub.returncode, 0, pub.stdout + pub.stderr)

            final = env.read_state()
            self.assertEqual(len(final["releases"]), 1)
            self.assertFalse(final["releases"][0]["draft"])
            list_calls = [c for c in final["calls"] if c["kind"] == "list_releases"]
            # Initial check (1) + two lagged reloads (2) + successful reload (1) + pre-verify refresh (1).
            self.assertEqual(len(list_calls), 5)

        # Case 2: Newly created draft never appears within the retry budget.
        with tempfile.TemporaryDirectory() as work:
            env = PublishReleaseHarness(Path(work))
            env.write_platform_assets()
            self.assertEqual(env.run_prepare().returncode, 0)

            state = env.read_state()
            state["hide_created_draft_list_calls"] = 10
            env.write_state(state)

            pub = env.run_publish()
            self.assertNotEqual(pub.returncode, 0)
            self.assertIn("could not reload it as a draft", pub.stderr)
