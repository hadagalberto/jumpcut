#!/usr/bin/env bash
# Verifies that tests/fixtures/FCPXMLv1_10.dtd is Apple's FCPXML 1.10 DTD,
# byte for byte, by comparing it with the copy CommandPost ships (pinned to a
# commit so the check cannot drift).
set -euo pipefail

fixture="crates/jumpcut-core/tests/fixtures/FCPXMLv1_10.dtd"
upstream="https://raw.githubusercontent.com/CommandPost/CommandPost/e0698cbd6ac0bc13cd8279e115ff05dec296f5a9/src/extensions/cp/apple/fcpxml/dtd/FCPXMLv1_10.dtd"

expected=$(curl --fail --silent --show-error --location "$upstream" | sha256sum | cut -d' ' -f1)
actual=$(sha256sum "$fixture" | cut -d' ' -f1)
echo "upstream: $expected"
echo "fixture:  $actual"
if [ "$expected" != "$actual" ]; then
  echo "error: $fixture differs from the upstream FCPXML 1.10 DTD" >&2
  exit 1
fi
echo "FCPXML 1.10 DTD fixture matches upstream"
