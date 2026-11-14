#!/bin/sh
# Wire the real aura-server into the desktop shell once crates/aura-server exists:
# declares the path dependency and makes `with-server` pull it (and the default feature set).
set -eu
cd "$(dirname "$0")"
[ -f ../../crates/aura-server/Cargo.toml ] || { echo "crates/aura-server does not exist yet" >&2; exit 1; }
grep -q '^# aura-server = ' Cargo.toml || { echo "already enabled"; exit 0; }
sed -i.bak \
  -e 's|^# aura-server = |aura-server = |' \
  -e 's|^with-server = \["dep:tokio"\]|with-server = ["dep:aura-server", "dep:tokio"]|' \
  -e 's|^default = \[\]|default = ["with-server"]|' Cargo.toml
rm -f Cargo.toml.bak
echo "aura-server enabled: with-server is now the default feature"
