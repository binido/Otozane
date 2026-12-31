#!/usr/bin/env python3
"""Prepare, stage, verify, and publish Otozane GitHub releases.

Subcommands:
  prepare  Validate built platform artifacts, generate PKGBUILD and SHA256SUMS.
  publish  Validate local artifacts, reconcile a GitHub draft release
           idempotently, verify every remote asset and checksum, and promote
           the draft to published.

Serialization:
  .github/workflows/release.yml serializes publish jobs per tag via a job-level
  concurrency group (`cancel-in-progress: false`). As defense in depth, this
  script also re-verifies that the target release is still a draft immediately
  before mutating notes or assets.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
from typing import Any

TAG_RE = re.compile(r"^v([0-9]+\.[0-9]+\.[0-9]+)$")
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
SHA256SUMS_LINE_RE = re.compile(r"^([0-9a-f]{64})  (.+)$")
PLACEHOLDER_RE = re.compile(r"@[A-Z0-9_]+@")
CHECKSUMS_ASSET = "SHA256SUMS"
PKGBUILD_ASSET = "PKGBUILD"
READ_CHUNK_BYTES = 65536
DRAFT_RELOAD_ATTEMPTS = 6
DRAFT_RELOAD_BASE_DELAY_SECS = 1.0


class ReleaseError(RuntimeError):
    """Raised when release preparation, reconciliation, or verification fails."""


@dataclass(frozen=True)
class LocalAsset:
    name: str
    path: Path
    size: int
    sha256: str


def parse_version_from_tag(tag: str) -> str:
    match = TAG_RE.fullmatch(tag)
    if not match:
        raise ReleaseError(f"Tag {tag!r} must match vX.Y.Z (for example v0.7.0)")
    return match.group(1)


def expected_platform_assets(version: str) -> tuple[str, ...]:
    return (
        f"otozane-{version}-1.x86_64.rpm",
        f"otozane-v{version}-linux-x86_64.tar.gz",
        f"otozane-v{version}-macos-arm64.dmg",
        f"otozane_{version}-1_amd64.deb",
    )


def expected_checksummed_assets(version: str) -> tuple[str, ...]:
    return tuple(sorted((*expected_platform_assets(version), PKGBUILD_ASSET)))


def expected_release_assets(version: str) -> tuple[str, ...]:
    return tuple(sorted((*expected_checksummed_assets(version), CHECKSUMS_ASSET)))


def sha256_file(path: Path) -> tuple[str, int]:
    digest = hashlib.sha256()
    total = 0
    with path.open("rb") as handle:
        while True:
            chunk = handle.read(READ_CHUNK_BYTES)
            if not chunk:
                break
            digest.update(chunk)
            total += len(chunk)
    return digest.hexdigest(), total


def parse_sha256sums(text: str) -> dict[str, str]:
    entries: dict[str, str] = {}
    lines = text.splitlines()
    if not lines:
        raise ReleaseError("SHA256SUMS is empty")
    for lineno, line in enumerate(lines, start=1):
        match = SHA256SUMS_LINE_RE.fullmatch(line)
        if not match:
            raise ReleaseError(f"Malformed SHA256SUMS line {lineno}: {line!r}")
        checksum, name = match.group(1), match.group(2)
        if name in entries:
            raise ReleaseError(f"Duplicate SHA256SUMS entry for {name}")
        entries[name] = checksum
    return entries


def format_sha256sums(checksums: dict[str, str]) -> str:
    return "".join(f"{checksums[name]}  {name}\n" for name in sorted(checksums))


def render_pkgbuild(
    template_path: Path,
    version: str,
    x86_64_sha256: str,
) -> str:
    if not template_path.is_file():
        raise ReleaseError(f"PKGBUILD template not found: {template_path}")
    rendered = (
        template_path.read_text(encoding="utf-8")
        .replace("@VERSION@", version)
        .replace("@X86_64_SHA256@", x86_64_sha256)
    )
    verify_pkgbuild_content(rendered, version, x86_64_sha256)
    return rendered


def verify_pkgbuild_content(
    content: str,
    version: str,
    x86_64_sha256: str,
) -> None:
    leftover = PLACEHOLDER_RE.findall(content)
    if leftover:
        raise ReleaseError(f"PKGBUILD still contains template placeholders: {sorted(set(leftover))}")
    required_lines = (
        f"pkgver={version}",
        f"sha256sums_x86_64=('{x86_64_sha256}')",
    )
    lines = set(content.splitlines())
    for required in required_lines:
        if required not in lines:
            raise ReleaseError(f"PKGBUILD is missing expected line: {required}")


def list_dist_files(dist_dir: Path) -> dict[str, Path]:
    if not dist_dir.is_dir():
        raise ReleaseError(f"Distribution directory not found: {dist_dir}")
    files: dict[str, Path] = {}
    for entry in sorted(dist_dir.iterdir()):
        if not entry.is_file():
            raise ReleaseError(f"Unexpected non-file entry in {dist_dir}: {entry.name}")
        files[entry.name] = entry
    return files


def prepare_dist(tag: str, dist_dir: Path, pkgbuild_template: Path) -> dict[str, LocalAsset]:
    version = parse_version_from_tag(tag)
    files = list_dist_files(dist_dir)
    platform_expected = set(expected_platform_assets(version))
    allowed = platform_expected | {PKGBUILD_ASSET, CHECKSUMS_ASSET}

    missing_platform = sorted(platform_expected - set(files))
    if missing_platform:
        raise ReleaseError(f"Missing local platform assets in {dist_dir}: {', '.join(missing_platform)}")
    unexpected = sorted(set(files) - allowed)
    if unexpected:
        raise ReleaseError(f"Unexpected local files in {dist_dir}: {', '.join(unexpected)}")

    x86_64_name = f"otozane-v{version}-linux-x86_64.tar.gz"
    x86_64_sha, _ = sha256_file(files[x86_64_name])

    pkgbuild_text = render_pkgbuild(pkgbuild_template, version, x86_64_sha)
    (dist_dir / PKGBUILD_ASSET).write_text(pkgbuild_text, encoding="utf-8")

    checksummed_names = expected_checksummed_assets(version)
    checksums: dict[str, str] = {}
    for name in checksummed_names:
        checksums[name], _ = sha256_file(dist_dir / name)

    sums_text = format_sha256sums(checksums)
    (dist_dir / CHECKSUMS_ASSET).write_text(sums_text, encoding="utf-8")

    return load_and_verify_local_dist(tag, dist_dir)


def load_and_verify_local_dist(tag: str, dist_dir: Path) -> dict[str, LocalAsset]:
    version = parse_version_from_tag(tag)
    files = list_dist_files(dist_dir)
    expected = set(expected_release_assets(version))

    missing = sorted(expected - set(files))
    if missing:
        raise ReleaseError(f"Missing local release assets in {dist_dir}: {', '.join(missing)}")
    unexpected = sorted(set(files) - expected)
    if unexpected:
        raise ReleaseError(f"Unexpected local files in {dist_dir}: {', '.join(unexpected)}")

    assets: dict[str, LocalAsset] = {}
    for name in expected_release_assets(version):
        path = files[name]
        digest, size = sha256_file(path)
        assets[name] = LocalAsset(name=name, path=path, size=size, sha256=digest)

    sums_text = assets[CHECKSUMS_ASSET].path.read_text(encoding="utf-8")
    parsed_sums = parse_sha256sums(sums_text)
    expected_checksummed = set(expected_checksummed_assets(version))
    if set(parsed_sums) != expected_checksummed:
        missing_sums = sorted(expected_checksummed - set(parsed_sums))
        extra_sums = sorted(set(parsed_sums) - expected_checksummed)
        raise ReleaseError(
            f"Local {CHECKSUMS_ASSET} asset set mismatch (missing={missing_sums}, extra={extra_sums})"
        )

    for name in expected_checksummed_assets(version):
        if parsed_sums[name] != assets[name].sha256:
            raise ReleaseError(
                f"Local {CHECKSUMS_ASSET} mismatch for {name}: "
                f"manifest has {parsed_sums[name]}, file has {assets[name].sha256}"
            )

    x86_64_name = f"otozane-v{version}-linux-x86_64.tar.gz"
    pkgbuild_text = assets[PKGBUILD_ASSET].path.read_text(encoding="utf-8")
    verify_pkgbuild_content(pkgbuild_text, version, assets[x86_64_name].sha256)
    return assets


class GhClient:
    """Thin wrapper around the GitHub CLI for release operations."""

    def __init__(self, repo: str, gh_bin: str = "gh") -> None:
        self.repo = repo
        self.gh_bin = gh_bin

    def _run_text(self, args: list[str]) -> str:
        proc = subprocess.run(
            [self.gh_bin, *args],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            detail = (proc.stderr or proc.stdout).strip()
            raise ReleaseError(f"Command failed ({self.gh_bin} {' '.join(args)}): {detail}")
        return proc.stdout

    def list_releases(self) -> list[dict[str, Any]]:
        raw = self._run_text(
            ["api", "--paginate", "--slurp", f"repos/{self.repo}/releases?per_page=100"]
        )
        parsed = json.loads(raw) if raw.strip() else []
        if not isinstance(parsed, list):
            raise ReleaseError(f"Unexpected releases payload type: {type(parsed).__name__}")
        releases: list[dict[str, Any]] = []
        for item in parsed:
            if isinstance(item, list):
                releases.extend(item)
            elif isinstance(item, dict):
                releases.append(item)
            else:
                raise ReleaseError(f"Unexpected item in releases response: {type(item).__name__}")
        return releases

    def find_release_for_tag(self, tag: str) -> dict[str, Any] | None:
        matches = [rel for rel in self.list_releases() if rel.get("tag_name") == tag]
        if not matches:
            return None
        if len(matches) > 1:
            summary = ", ".join(
                f"id={rel.get('id')} draft={rel.get('draft')}" for rel in matches
            )
            raise ReleaseError(f"Multiple releases exist for tag {tag}: {summary}")
        return matches[0]

    def get_release(self, release_id: int) -> dict[str, Any]:
        raw = self._run_text(["api", f"repos/{self.repo}/releases/{release_id}"])
        parsed = json.loads(raw)
        if not isinstance(parsed, dict):
            raise ReleaseError(f"Unexpected release payload type for id={release_id}")
        return parsed

    def create_draft_release(self, tag: str, notes_file: Path) -> None:
        self._run_text(
            [
                "release",
                "create",
                tag,
                "--repo",
                self.repo,
                "--draft",
                "--verify-tag",
                "--title",
                tag,
                "--notes-file",
                str(notes_file),
            ]
        )

    def update_release_metadata(self, release_id: int, title: str, notes_file: Path) -> None:
        self._run_text(
            [
                "api",
                "-X",
                "PATCH",
                f"repos/{self.repo}/releases/{release_id}",
                "-F",
                "draft=true",
                "-f",
                f"name={title}",
                "-F",
                f"body=@{notes_file}",
            ]
        )

    def delete_asset(self, asset_id: int) -> None:
        self._run_text(["api", "-X", "DELETE", f"repos/{self.repo}/releases/assets/{asset_id}"])

    def upload_asset(self, tag: str, path: Path) -> None:
        self._run_text(["release", "upload", tag, "--repo", self.repo, str(path)])

    def download_asset(self, asset_id: int, collect_bytes: bool = False) -> tuple[str, int, bytes | None]:
        cmd = [
            self.gh_bin,
            "api",
            "-H",
            "Accept: application/octet-stream",
            f"repos/{self.repo}/releases/assets/{asset_id}",
        ]
        proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        assert proc.stdout is not None and proc.stderr is not None
        digest = hashlib.sha256()
        total = 0
        chunks: list[bytes] | None = [] if collect_bytes else None
        while True:
            chunk = proc.stdout.read(READ_CHUNK_BYTES)
            if not chunk:
                break
            digest.update(chunk)
            total += len(chunk)
            if chunks is not None:
                chunks.append(chunk)
        stderr_bytes = proc.stderr.read()
        returncode = proc.wait()
        if returncode != 0:
            detail = stderr_bytes.decode("utf-8", errors="replace").strip()
            raise ReleaseError(f"Failed to download asset {asset_id}: {detail}")
        payload = b"".join(chunks) if chunks is not None else None
        return digest.hexdigest(), total, payload

    def publish_draft(self, release_id: int) -> dict[str, Any]:
        raw = self._run_text(
            [
                "api",
                "-X",
                "PATCH",
                f"repos/{self.repo}/releases/{release_id}",
                "-F",
                "draft=false",
            ]
        )
        updated = json.loads(raw)
        if not isinstance(updated, dict):
            raise ReleaseError("Unexpected response when promoting draft release")
        return updated


def parse_remote_digest(asset: dict[str, Any]) -> str | None:
    digest = asset.get("digest")
    if isinstance(digest, str) and digest.lower().startswith("sha256:"):
        value = digest.split(":", 1)[1].lower()
        if SHA256_RE.fullmatch(value):
            return value
    return None


def remote_asset_matches_local(client: GhClient, remote: dict[str, Any], local: LocalAsset) -> bool:
    if remote.get("state") != "uploaded":
        return False
    if remote.get("size") != local.size:
        return False
    remote_digest = parse_remote_digest(remote)
    if remote_digest is not None:
        return remote_digest == local.sha256
    downloaded_sha, downloaded_size, _ = client.download_asset(int(remote["id"]))
    return downloaded_size == local.size and downloaded_sha == local.sha256


def verify_remote_release(
    client: GhClient,
    release: dict[str, Any],
    version: str,
    local_assets: dict[str, LocalAsset],
) -> None:
    raw_assets = release.get("assets")
    if not isinstance(raw_assets, list):
        raise ReleaseError("Release payload is missing an assets list")

    by_name: dict[str, list[dict[str, Any]]] = {}
    for asset in raw_assets:
        name = str(asset.get("name", ""))
        by_name.setdefault(name, []).append(asset)

    duplicates = sorted(name for name, group in by_name.items() if len(group) > 1)
    if duplicates:
        raise ReleaseError(f"Duplicate remote assets found: {', '.join(duplicates)}")

    expected_names = set(expected_release_assets(version))
    remote_names = set(by_name)
    missing = sorted(expected_names - remote_names)
    if missing:
        raise ReleaseError(f"Missing remote release assets: {', '.join(missing)}")
    extra = sorted(remote_names - expected_names)
    if extra:
        raise ReleaseError(f"Unexpected remote release assets: {', '.join(extra)}")

    for name in expected_release_assets(version):
        asset = by_name[name][0]
        if asset.get("state") != "uploaded":
            raise ReleaseError(f"Remote asset {name} is not uploaded (state={asset.get('state')!r})")
        if asset.get("size") != local_assets[name].size:
            raise ReleaseError(
                f"Remote asset {name} size mismatch: remote={asset.get('size')}, local={local_assets[name].size}"
            )
        remote_digest = parse_remote_digest(asset)
        if remote_digest is not None and remote_digest != local_assets[name].sha256:
            raise ReleaseError(
                f"Remote asset {name} digest mismatch: remote={remote_digest}, local={local_assets[name].sha256}"
            )

    sums_asset = by_name[CHECKSUMS_ASSET][0]
    sums_sha, sums_size, sums_bytes = client.download_asset(int(sums_asset["id"]), collect_bytes=True)
    assert sums_bytes is not None
    if sums_size != local_assets[CHECKSUMS_ASSET].size or sums_sha != local_assets[CHECKSUMS_ASSET].sha256:
        raise ReleaseError(
            f"Remote {CHECKSUMS_ASSET} does not match local {CHECKSUMS_ASSET} "
            f"(remote={sums_sha}, local={local_assets[CHECKSUMS_ASSET].sha256})"
        )
    remote_sums = parse_sha256sums(sums_bytes.decode("utf-8"))
    expected_checksummed = set(expected_checksummed_assets(version))
    if set(remote_sums) != expected_checksummed:
        raise ReleaseError(f"Remote {CHECKSUMS_ASSET} has an unexpected set of asset entries")

    for name in expected_checksummed_assets(version):
        asset = by_name[name][0]
        collect = name == PKGBUILD_ASSET
        downloaded_sha, downloaded_size, payload = client.download_asset(
            int(asset["id"]), collect_bytes=collect
        )
        expected_sha = remote_sums[name]
        if downloaded_size != local_assets[name].size:
            raise ReleaseError(
                f"Downloaded remote asset {name} size mismatch: "
                f"downloaded={downloaded_size}, local={local_assets[name].size}"
            )
        if downloaded_sha != expected_sha:
            raise ReleaseError(
                f"Remote asset {name} checksum mismatch against remote {CHECKSUMS_ASSET}: "
                f"downloaded={downloaded_sha}, manifest={expected_sha}"
            )
        if downloaded_sha != local_assets[name].sha256:
            raise ReleaseError(
                f"Remote asset {name} checksum mismatch against local file: "
                f"downloaded={downloaded_sha}, local={local_assets[name].sha256}"
            )
        if name == PKGBUILD_ASSET:
            assert payload is not None
            x86_64_name = f"otozane-v{version}-linux-x86_64.tar.gz"
            verify_pkgbuild_content(
                payload.decode("utf-8"),
                version,
                remote_sums[x86_64_name],
            )


def ensure_still_draft(client: GhClient, tag: str, draft_id: int, action: str) -> dict[str, Any]:
    """Re-verify draft status immediately before mutating a release or its assets."""
    current = client.get_release(draft_id)
    if (
        not current.get("draft", False)
        or int(current.get("id", -1)) != draft_id
        or current.get("tag_name") != tag
    ):
        raise ReleaseError(
            f"Refusing to {action} on {tag} (id={draft_id}): "
            f"release is no longer a draft (draft={current.get('draft')!r}, tag={current.get('tag_name')!r})"
        )
    return current


def wait_for_created_draft(client: GhClient, tag: str) -> dict[str, Any]:
    """Retry reloading a newly created draft to absorb GitHub API list lag."""
    base_delay = float(os.environ.get("OTOZANE_DRAFT_RELOAD_DELAY_SECONDS", DRAFT_RELOAD_BASE_DELAY_SECS))
    for attempt in range(DRAFT_RELOAD_ATTEMPTS):
        release = client.find_release_for_tag(tag)
        if release is not None:
            if not release.get("draft", False):
                raise ReleaseError(f"Created draft release {tag}, but could not reload it as a draft")
            return release
        if attempt + 1 < DRAFT_RELOAD_ATTEMPTS and base_delay > 0:
            time.sleep(base_delay * (attempt + 1))
    raise ReleaseError(f"Created draft release {tag}, but could not reload it as a draft")


def publish_release(
    client: GhClient,
    tag: str,
    dist_dir: Path,
    notes_file: Path,
    dry_run: bool = False,
) -> None:
    version = parse_version_from_tag(tag)
    if not notes_file.is_file():
        raise ReleaseError(f"Release notes file not found: {notes_file}")
    notes_text = notes_file.read_text(encoding="utf-8")
    if not notes_text.strip():
        raise ReleaseError(f"Release notes file is empty: {notes_file}")

    local_assets = load_and_verify_local_dist(tag, dist_dir)
    release = client.find_release_for_tag(tag)

    if release is not None and not release.get("draft", False):
        print(f"Release {tag} is already published (id={release.get('id')}); verifying without modifying.")
        try:
            verify_remote_release(client, release, version, local_assets)
        except ReleaseError as exc:
            raise ReleaseError(
                f"Refusing to modify already-published release {tag}: {exc}"
            ) from exc
        print(f"Verified already-published release {tag}: all {len(local_assets)} remote assets match.")
        return

    if release is None:
        if dry_run:
            print(f"[dry-run] Would create draft release {tag} and upload {len(local_assets)} assets.")
            return
        print(f"Creating draft release {tag}...")
        client.create_draft_release(tag, notes_file)
        release = wait_for_created_draft(client, tag)
    else:
        print(f"Reusing existing draft release {tag} (id={release.get('id')}).")
        remote_body = (release.get("body") or "").replace("\r\n", "\n").strip()
        expected_body = notes_text.replace("\r\n", "\n").strip()
        remote_title = release.get("name") or ""
        if remote_body != expected_body or remote_title != tag:
            if dry_run:
                print(f"[dry-run] Would update release metadata on draft {tag}.")
            else:
                ensure_still_draft(client, tag, int(release["id"]), "update release metadata")
                print(f"Updating release metadata on draft {tag}...")
                client.update_release_metadata(int(release["id"]), tag, notes_file)

    draft_id = int(release["id"])
    raw_assets = release.get("assets") or []
    by_name: dict[str, list[dict[str, Any]]] = {}
    for asset in raw_assets:
        by_name.setdefault(str(asset.get("name", "")), []).append(asset)

    expected_set = set(expected_release_assets(version))

    # Delete unexpected remote assets from the draft first.
    for name in sorted(set(by_name) - expected_set):
        for asset in by_name[name]:
            if dry_run:
                print(f"[dry-run] Would delete unexpected draft asset {name} (id={asset.get('id')}).")
            else:
                ensure_still_draft(client, tag, draft_id, f"delete unexpected asset {name}")
                print(f"Deleting unexpected draft asset {name} (id={asset.get('id')})...")
                client.delete_asset(int(asset["id"]))

    # Upload order: checksummed assets first, SHA256SUMS last.
    ordered_names = [*expected_checksummed_assets(version), CHECKSUMS_ASSET]
    for name in ordered_names:
        local = local_assets[name]
        existing = by_name.get(name, [])
        if len(existing) == 1 and remote_asset_matches_local(client, existing[0], local):
            print(f"Keeping verified draft asset {name}.")
            continue

        for stale in existing:
            if dry_run:
                print(f"[dry-run] Would delete stale/mismatched draft asset {name} (id={stale.get('id')}).")
            else:
                ensure_still_draft(client, tag, draft_id, f"delete stale asset {name}")
                print(f"Deleting stale/mismatched draft asset {name} (id={stale.get('id')})...")
                client.delete_asset(int(stale["id"]))

        if dry_run:
            print(f"[dry-run] Would upload {name} to draft {tag}.")
        else:
            ensure_still_draft(client, tag, draft_id, f"upload asset {name}")
            print(f"Uploading {name} to draft {tag}...")
            client.upload_asset(tag, local.path)

    if dry_run:
        print(f"[dry-run] Would verify all {len(local_assets)} remote assets and publish draft {tag}.")
        return

    refreshed = client.find_release_for_tag(tag)
    if refreshed is None or not refreshed.get("draft", False) or int(refreshed["id"]) != draft_id:
        raise ReleaseError(f"Draft release {tag} (id={draft_id}) changed unexpectedly before verification")

    print(f"Verifying all {len(local_assets)} remote assets on draft {tag}...")
    verify_remote_release(client, refreshed, version, local_assets)

    print(f"Promoting verified draft release {tag} (id={draft_id}) to published...")
    published = client.publish_draft(draft_id)
    if published.get("draft", True):
        raise ReleaseError(f"Release {tag} (id={draft_id}) remained a draft after promotion")
    print(f"Published release {tag}.")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Prepare and publish Otozane GitHub releases.")
    subparsers = parser.add_subparsers(dest="command", required=True)

    prepare_cmd = subparsers.add_parser(
        "prepare",
        help="Validate platform artifacts and generate PKGBUILD and SHA256SUMS.",
    )
    prepare_cmd.add_argument("--tag", required=True, help="Release tag (for example v0.7.0)")
    prepare_cmd.add_argument("--dist", type=Path, required=True, help="Directory containing built assets")
    prepare_cmd.add_argument(
        "--pkgbuild-template",
        type=Path,
        default=Path("packaging/linux/PKGBUILD.in"),
        help="Path to PKGBUILD.in template",
    )

    publish_cmd = subparsers.add_parser(
        "publish",
        help="Stage assets in a draft release, verify all remote assets, and publish.",
    )
    publish_cmd.add_argument("--repo", required=True, help="GitHub repository (OWNER/REPO)")
    publish_cmd.add_argument("--tag", required=True, help="Release tag (for example v0.7.0)")
    publish_cmd.add_argument("--dist", type=Path, required=True, help="Directory containing prepared assets")
    publish_cmd.add_argument("--notes-file", type=Path, required=True, help="Path to release notes file")
    publish_cmd.add_argument("--gh", default="gh", help="Path to gh executable")
    publish_cmd.add_argument(
        "--dry-run",
        action="store_true",
        help="Inspect remote state and print planned actions without mutating GitHub.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        if args.command == "prepare":
            assets = prepare_dist(args.tag, args.dist, args.pkgbuild_template)
            sys.stdout.write(assets[CHECKSUMS_ASSET].path.read_text(encoding="utf-8"))
            return 0
        if args.command == "publish":
            client = GhClient(repo=args.repo, gh_bin=args.gh)
            publish_release(
                client=client,
                tag=args.tag,
                dist_dir=args.dist,
                notes_file=args.notes_file,
                dry_run=args.dry_run,
            )
            return 0
    except ReleaseError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
