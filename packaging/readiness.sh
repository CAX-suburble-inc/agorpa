#!/bin/bash
# Cheap local release checks, one PASS/FAIL/SKIP line each. Safe on a 4 GB laptop: one build at a
# time, -j 2. Run from anywhere: packaging/readiness.sh [--no-deb]
# It changes nothing outside target/ and starts none of your real apps. The long CI-only
# checks (Windows runner, GNOME containers, Chrome end to end) are NOT run here: see CI.
set -u
cd "$(dirname "$0")/.."
want_deb=1; [ "${1:-}" = "--no-deb" ] && want_deb=0
fail=0; pass=0; skip=0
log=$(mktemp)
trap 'rm -f "$log"' EXIT
check() { # name command...
    local name=$1; shift
    if "$@" >"$log" 2>&1; then echo "PASS  $name"; pass=$((pass+1))
    else echo "FAIL  $name"; sed 's/^/        /' "$log" | tail -15; fail=$((fail+1)); fi
}
skipped() { echo "SKIP  $1 ($2)"; skip=$((skip+1)); }
have() { command -v "$1" >/dev/null 2>&1; }

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
echo "AGORPA readiness, version $version, commit $(git rev-parse --short HEAD)"
check "git tree is clean (a release is built from a clean commit)" test -z "$(git status --porcelain)"

check "cargo fmt" cargo fmt --check
check "clippy -D warnings (all targets)" cargo clippy -j 2 --locked --all-targets -- -D warnings
check "tests" cargo test -j 2 --locked
check "acting tests (test-hooks)" cargo test -j 2 --locked -p agorpad --features test-hooks --test acting
check "trial tests (test-hooks)" cargo test -j 2 --locked -p agorpad --features test-hooks --test trial

if have cargo-deny; then check "cargo deny (licences, bans, advisories)" cargo deny --locked check
else skipped "cargo deny" "not installed: cargo install cargo-deny"; fi
if have cargo-audit; then check "cargo audit" cargo audit
else skipped "cargo audit" "not installed: cargo install cargo-audit"; fi
if have gitleaks; then check "gitleaks (whole history)" gitleaks git --redact .
else skipped "gitleaks" "not installed; CI runs it"; fi

# The grep checks from ci.yml (a hit is a failure).
nohit() { ! grep -rnE "$1" "${@:2}"; }
check "GNOME helper reads no window titles" nohit 'get_title|get_wm_class|get_description|gtk_application_id|\.title\b' gnome-helper/
check "Chrome helper reads no titles or icons" nohit '\.title\b|favIconUrl|pendingUrl|console\.' chrome-helper/*.js
check "no test bus config in packaging" nohit '<busconfig|allow +(user|own|send_destination)=.\*' packaging/ --exclude=readiness.sh
check "Chrome manifest: two permissions, our ID" python3 - <<'PY'
import base64, hashlib, json
m = json.load(open("chrome-helper/manifest.json"))
assert m["permissions"] == ["tabs", "nativeMessaging"], m["permissions"]
extra = {"host_permissions", "optional_permissions", "optional_host_permissions", "content_scripts", "externally_connectable", "web_accessible_resources"}
assert not extra & set(m), extra & set(m)
assert m["incognito"] == "not_allowed"
digest = hashlib.sha256(base64.b64decode(m["key"])).hexdigest()[:32]
assert "".join(chr(ord("a") + int(c, 16)) for c in digest) == open("chrome-helper/extension.id").read().strip()
PY

# Version: every place that names it must agree with Cargo.toml.
check "version is the same in Cargo.toml, Cargo.lock, docs and release notes" bash -c '
  v=$1; bad=0
  for c in agorpad agorpa-core agorpa-window agorpa-mcp agorpa-chrome-host agorpa-link agorpa-tray; do
    lv=$(awk -v n="$c" "\$0==\"name = \\\"\"n\"\\\"\"{getline; print; exit}" Cargo.lock | sed "s/.*\"\(.*\)\"/\1/")
    [ -z "$lv" ] || [ "$lv" = "$v" ] || { echo "Cargo.lock: $c is $lv, expected $v"; bad=1; }
  done
  grep -q "agorpa_${v}_amd64.deb" docs/itch-page.md || { echo "docs/itch-page.md does not name agorpa_${v}_amd64.deb"; bad=1; }
  grep -q "agorpa-setup-${v}.exe" docs/itch-page.md || { echo "docs/itch-page.md does not name agorpa-setup-${v}.exe"; bad=1; }
  [ -f packaging/check-version.py ] && { python3 -I packaging/check-version.py || bad=1; }
  exit $bad' _ "$version"
[ -f "docs/release/RELEASE-NOTES-$version.md" ] && echo "PASS  release notes file exists" && pass=$((pass+1)) \
    || { echo "FAIL  docs/release/RELEASE-NOTES-$version.md is missing"; fail=$((fail+1)); }

# TODO/FIXME/dbg! in shipped paths: printed, counted as a failure only for dbg!.
if git grep -nE 'dbg!\(' -- crates >"$log" 2>&1; then echo "FAIL  dbg! in shipped code"; cat "$log"; fail=$((fail+1)); else echo "PASS  no dbg! in shipped code"; pass=$((pass+1)); fi
n=$(git grep -nE 'TODO|FIXME' -- crates gnome-helper chrome-helper packaging ':!packaging/readiness.sh' 2>/dev/null | wc -l)
echo "INFO  TODO/FIXME left in shipped paths: $n (git grep -nE 'TODO|FIXME' to list)"

if [ $want_deb = 1 ]; then
    if have fakeroot && have dpkg-deb && have objcopy && have glib-compile-schemas; then
        check "release build, split symbols, .deb" bash -c '
          set -e
          CARGO_PROFILE_RELEASE_STRIP=none CARGO_PROFILE_RELEASE_DEBUG=line-tables-only packaging/release-build.sh -j 2
          packaging/split-symbols.sh target/release target/deb/programs target/deb/symbols
          python3 -I packaging/third-party.py . target/deb-notices.txt
          mv target/deb-notices.txt target/deb/THIRD-PARTY.txt
          packaging/build-deb.sh target/deb/programs'
        deb=$(ls target/deb/agorpa_*_amd64.deb 2>/dev/null | head -1)
        check "no test hooks inside the release programs" bash -c '! grep -arE "AGORPA_TEST|Agorpa1\.Test|test hook|TestDriver|agorpa-test" target/release/agorpad target/release/agorpa-chrome-host target/release/agorpa-mcp'
        if have lintian && [ -n "$deb" ]; then
            # Warnings are information; only errors fail.
            check "lintian (errors only)" bash -c 'lintian --fail-on error "$1"' _ "$deb"
        else skipped "lintian" "not installed or no .deb"; fi
    else skipped ".deb build" "needs fakeroot, dpkg-deb, objcopy, glib-compile-schemas"; fi
else skipped ".deb build" "--no-deb"; fi

echo
echo "$pass passed, $fail failed, $skip skipped"
echo "Not covered here (CI only): Windows build and installer test, GNOME 46/50 containers, Chrome end to end, another-user refusal."
[ $fail -eq 0 ]
