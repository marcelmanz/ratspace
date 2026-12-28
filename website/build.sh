#!/bin/sh
set -eu
cd "$(dirname "$0")"

out=../target/website
mdbook build
cp install.sh ../crates/ratspace/config/ratspace.toml "$out/"
cp -R index.html style.css site.js assets architecture components demo first-look "$out/"

cp ../crates/ratspace/src/notifications/sky.json "$out/demo/"

# mdBook gives the template Markdown paths. Share the published page URLs.
sed -i \
  -e '/property="og:url"/s|/index\.md"|/"|' \
  -e '/property="og:url"/s|\.md"|.html"|' \
  -e 's|href="\.\./\.\./crates/|href="https://github.com/orhun/ratspace/blob/main/crates/|g' \
  "$out"/docs/*.html
