#!/usr/bin/env bash
# Builds pinned DPF examples for the native VST3, CLAP, and LADSPA integration tests.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/third_party/dpf-test"
commit=4238e1c7f0351bbe488d79f0899c540543ac7583
if [[ ! -e "$out" ]]; then
  mkdir -p "$(dirname "$out")"
  work="$(mktemp -d "$out.XXXXXX")"
  trap 'rm -rf "$work"' EXIT
  git -C "$work" init -q
  git -C "$work" fetch -q --depth 1 https://github.com/DISTRHO/DPF.git "$commit"
  git -C "$work" checkout -q --detach FETCH_HEAD
  mv "$work" "$out"
fi

if [[ ! -d "$out/.git" || "$(git -C "$out" rev-parse HEAD)" != "$commit" ]]; then
  echo "Expected the pinned DPF checkout at $out" >&2
  exit 1
fi
git -C "$out" submodule update -q --init --recursive
jobs="$(getconf _NPROCESSORS_ONLN)"
make -C "$out/examples/Parameters" -j "$jobs" HAVE_OPENGL=false vst3 clap ladspa
make -C "$out/examples/Latency" -j "$jobs" HAVE_OPENGL=false vst3 clap ladspa
make -C "$out/examples/MidiThrough" -j "$jobs" HAVE_OPENGL=false vst3 clap
