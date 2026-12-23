#!/usr/bin/env bash
# Fetches the other tools and the repositories for bench/compare.py on an x86_64 Linux runner.
# Usage: bench/ci/setup.sh <output-dir>. Every archive is checked against SHA256SUMS.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
out=$(mkdir -p "$1" && cd "$1" && pwd)
downloads=$out/downloads tools=$out/tools corpora=$out/corpora
mkdir -p "$downloads" "$tools/bin" "$corpora"

while read -r url; do
  curl -sSfL --retry 3 -o "$downloads/${url##*/}" "$url"
done <"$here/URLS"
(cd "$downloads" && sha256sum -c "$here/SHA256SUMS")

# Resolving as of one date pins the transitive dependencies as well as the named packages.
as_of=2026-12-22
npm install --ignore-scripts --no-audit --no-fund --before="$as_of" \
  --prefix "$tools/codegraph" @colbymchenry/codegraph@1.6.7

mkdir -p "$tools/cbm/x" "$tools/narsil/x"
tar -xzf "$downloads/codebase-memory-mcp-linux-amd64-portable.tar.gz" -C "$tools/cbm/x"
tar -xzf "$downloads/narsil-mcp-v1.9.0-linux-x86_64.tar.gz" -C "$tools/narsil/x"

python3 -m venv "$out/uv"
"$out/uv/bin/pip" install --quiet uv==0.13.5
uv=$out/uv/bin/uv
"$uv" venv --quiet --python 3.12 "$tools/serena/v"
VIRTUAL_ENV=$tools/serena/v "$uv" pip install --quiet --exclude-newer "${as_of}T00:00:00Z" serena-agent==2.1.0
"$uv" venv --quiet --python 3.12 "$tools/crg"
VIRTUAL_ENV=$tools/crg "$uv" pip install --quiet --exclude-newer "${as_of}T00:00:00Z" code-review-graph==2.4.0.1
ln -sf "$tools/crg/bin/code-review-graph" "$tools/bin/code-review-graph"

crate() {
  tar -xzf "$downloads/$2-$3.crate" -C "$corpora"
  mv "$corpora/$2-$3" "$corpora/$1"
}
# The five drawn by pick.py from commit 6553791.
crate hyper hyper 1.13.1
crate actix-web actix-web 4.24.2
for package in marshmallow httpx; do
  unzip -q "$downloads"/"$package"-*.whl "$package/*" -d "$corpora"
done
git clone --quiet https://github.com/colinhacks/zod "$corpora/zod"
git -C "$corpora/zod" checkout --quiet b500a2ee95134f81d74da7911d7378dd2853d042
rm -rf "$corpora/zod/.git"

# A tool that cannot start fails here, not half an hour into the run.
"$tools/cbm/x/codebase-memory-mcp" --version
"$tools/narsil/x/narsil-mcp" --version
"$tools/serena/v/bin/serena" --version
"$tools/bin/code-review-graph" --version
node "$tools/codegraph/node_modules/@colbymchenry/codegraph/npm-shim.js" --version

# Some tools need a repository; each corpus becomes one with a single commit.
for corpus in "$corpora"/*; do
  git -C "$corpus" init --quiet
  git -C "$corpus" add --all
  git -C "$corpus" -c user.name=bench -c user.email=bench@localhost commit --quiet -m snapshot
done

# Fetched now so that a language server can read the Rust workspaces offline.
for name in hyper actix-web; do
  cargo fetch --quiet --manifest-path "$corpora/$name/Cargo.toml" || echo "cargo fetch failed for $name"
done

# Its Python server is run through uvx, which fetches its own interpreter too. Both must live
# outside HOME, which the offline run replaces.
export PATH=$out/uv/bin:$PATH UV_CACHE_DIR=$out/uv-cache UV_PYTHON_INSTALL_DIR=$out/uv-python

# Serena downloads its language servers on first use. The benchmark has no network, so fetch
# them now; compare.py copies them into each run.
warm=$out/warm
mkdir -p "$warm"
printf 'export function a() {}\n' >"$warm/a.ts"
printf 'pub fn b() {}\n' >"$warm/b.rs"
printf 'def c():\n    pass\n' >"$warm/c.py"
# It asks before enabling each language; here every one is wanted.
timeout 600 "$tools/serena/v/bin/serena" project index "$warm" < <(yes) || echo "serena warm-up failed; its cells may be n/a"
