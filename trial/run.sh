#!/bin/bash
# Follows what the guide, and then a new project's README, have a person do, on a system that CI never tries, and
# says how each step ended. A step that fails stops none of the others, so that one run shows as much as it can.
# It needs git, Rust and a network, and a Postgres on port 5432 where it cannot start one itself. It writes in a
# temporary folder, but for the command, which `cargo install` puts where it puts every other.
# BENTO_COMMIT is the commit to try, or a tag such as v0.5.0: main's newest commit unless it is set. ONLY_THE_SERVER=yes stops after the server's part.
set -u
here=$(cd "$(dirname "$0")" && pwd)
export CARGO_TERM_COLOR=never CARGO_INCREMENTAL=0
repository=https://github.com/nilesuan/bento-rs
earlier=f38b42e710cf78ecc8dafe970df7762fe58fa4b5
newest=${BENTO_COMMIT:-$(git ls-remote "$repository" refs/heads/main | cut -f 1)}
at() { case $1 in v*) echo "--tag $1" ;; *) echo "--rev $1" ;; esac; }
# What `cargo bento` is told of it: nothing of a release, as the guide has it. The command is from that one.
told() { case $1 in v*) ;; *) echo "--rev $1" ;; esac; }
T=$(mktemp -d) && cd "$T" || exit 1
failed=

# step <name> <command>...
step() {
  local name=$1 from=$SECONDS code
  shift
  "$@" > "$T/step.log" 2>&1
  code=$?
  echo "### $name: exit $code in $((SECONDS - from)) s"
  grep -h '^test result' "$T/step.log" | awk '{p += $4; f += $6; i += $8} END {if (NR) print "    " p " passed, " f " failed, " i " ignored"}'
  if [ $code != 0 ]; then
    failed="$failed
- $name"
    echo "::group::the end of what it said"
    grep -E '^test .*FAILED$' "$T/step.log" | sort | uniq | head -n 40
    tail -n 80 "$T/step.log"
    echo "::endgroup::"
  fi
  return $code
}
said() { sed 's/^/    /' "$T/step.log" | tail -n "$1"; }

commit() { git add --all && git commit --quiet --message "$1"; }
settings() {
  cp .env.example .env &&
    echo "AUTH_JWT_SECRET=$(openssl rand -base64 48)" >> .env &&
    echo "APP_ENCRYPTION_KEY=$(openssl rand -base64 48)" >> .env
}
postgres() {
  case $(uname -s) in
    Darwin)
      brew install --quiet postgresql@18 || return 1
      PATH=$(brew --prefix postgresql@18)/bin:$PATH
      pg_ctl -D "$(brew --prefix)/var/postgresql@18" -l "$T/postgres.log" -w start || return 1
      ;;
    MINGW* | MSYS*)
      powershell -Command "Get-Service postgresql* | Select-Object -First 1 | Set-Service -StartupType Manual -PassThru | Start-Service" || return 1
      PATH=$(cygpath --unix "$PGBIN"):$PATH
      sleep 5
      ;;
    *) echo "taking the Postgres that is there" ;;
  esac
  psql --host localhost --dbname postgres --command "CREATE ROLE \"my-api\" SUPERUSER LOGIN PASSWORD 'my-api'" &&
    psql --host localhost --dbname postgres --command 'CREATE DATABASE "my-api" OWNER "my-api"'
}
# ask <path> [<JSON to send>]
ask() {
  curl --fail-with-body --silent --show-error --max-time 20 ${token:+--header "Authorization: Bearer $token"} \
    ${2:+--header "Content-Type: application/json" --data "$2"} "http://localhost:8080$1"
}
serve() {
  local server code token= n=0
  cargo build -p server || return 1
  cargo run -p server > "$T/server.log" 2>&1 &
  server=$!
  until ask /health/ready; do
    n=$((n + 1))
    if [ $n -gt 60 ]; then cat "$T/server.log"; return 1; fi
    sleep 1
  done
  # The server refuses a token of the second that it started in (ADR 0026).
  sleep 2
  code=0
  token=$(ask /api/v1/auth/sign-in "{\"email\": \"alice@example.com\", \"password\": \"$SEED_PASSWORD\"}" | sed -n 's/.*"accessToken":"\([^"]*\)".*/\1/p')
  [ -n "$token" ] || { echo "nobody signed in"; code=1; }
  ask /api/v1/users/me || code=1
  ask /api/v1/orders '{"totalCents": 4200}' || code=1
  ask /graphql '{"query": "{ me { email } }"}' || code=1
  ask /api/openapi.json > /dev/null || code=1
  echo
  # What Ctrl+C sends. Git Bash has no way to send it to a Windows program: ctrl_c.py does.
  case $(uname -s) in
    MINGW* | MSYS*) taskkill //F //T //IM my-api.exe ;;
    *) kill -INT $server ;;
  esac
  wait $server
  echo "the server ended with $?"
  tail -n 5 "$T/server.log"
  return $code
}

echo "newest: $newest"; uname -a; sw_vers 2> /dev/null; bash --version | head -n 1; git --version; rustc --version; cargo --version; echo "in $T"
git config --global user.name > /dev/null || { git config --global user.name A; git config --global user.email a@example.com; }

step "install the command" cargo install --locked --git "$repository" $(at "$newest") cargo-bento
step "make a project" cargo bento new my-api $(told "$newest"); said 14
cd my-api || { echo "no project was made"; exit 0; }
grep -m 3 'bento-rs' Cargo.toml; sed -n '/workspace.metadata.bento\]/,/^$/p' Cargo.toml
step "the settings" settings
step "commit it" commit "chore: start on Bento"
postgres > "$T/postgres-setup.log" 2>&1; echo "### Postgres: exit $?"; tail -n 5 "$T/postgres-setup.log"
export SEED_PASSWORD='correct horse battery staple' "$(grep '^DATABASE_URL=' .env.example)"
step "seed" cargo run -p server -- seed; said 3
step "the server, and a few requests" serve; said 12
case $(uname -s) in
  MINGW* | MSYS*) step "Ctrl+C, on Windows" python "$(cygpath --windows "$here/ctrl_c.py")" target/debug/my-api.exe serve; said 12 ;;
esac
[ -z "${ONLY_THE_SERVER:-}" ] || { echo "### FAILED:$failed"; exit 0; }
step "the tests, with Postgres" cargo test --workspace --no-fail-fast -- --include-ignored
step "clippy" cargo clippy --workspace --all-targets -- -D warnings
step "the format" cargo fmt --all --check
step "the architecture" cargo xtask architecture; said 2
step "the migrations" cargo xtask migrations --all; said 2
step "write a module" cargo xtask new-module billing --entity invoice
step "write a use case" cargo xtask new-use-case billing GetInvoice
step "the tests of the module, with Postgres" cargo test --no-fail-fast -p 'billing-*' -p server -- --include-ignored
step "commit the module" commit "feat(billing): start"
step "take a package that holds proofs" cargo bento take bento-access-domain; said 6
step "its tests" cargo test --no-fail-fast -p bento-access-domain
step "prove it" cargo xtask prove; said 6
step "commit it" commit "chore: take the domain of access over"
step "take a package that stores files" cargo bento take bento-files-infrastructure
step "its tests, without S3" cargo test --no-fail-fast -p bento-files-infrastructure
step "the architecture, with both" cargo xtask architecture; said 2

cd "$T" || exit 1
step "install the command of an earlier commit" cargo install --locked --force --git "$repository" --rev "$earlier" cargo-bento
step "make a project of that commit" cargo bento new older --rev "$earlier"
cd older || exit 1
export CARGO_TARGET_DIR=$T/my-api/target
step "commit it" commit "chore: start on Bento"
git branch --move --force main
step "take a package over there" cargo bento take bento-files-infrastructure
step "commit that" commit "chore: take the files' adapter over"
step "install the newest command" env -u CARGO_TARGET_DIR cargo install --locked --force --git "$repository" $(at "$newest") cargo-bento
git switch --quiet --create up
step "update the project" cargo bento update $(told "$newest"); said 25
git status --short | head -n 20
grep -m 3 'bento-rs' Cargo.toml; sed -n '/workspace.metadata.bento\]/,/^$/p' Cargo.toml
step "commit the update" commit "build: a later Bento"
step "the migrations of the update" cargo xtask migrations --base main; said 2
step "the architecture after it" cargo xtask architecture; said 2
step "the tests after it, without services" cargo test --workspace --no-fail-fast

if [ -n "$failed" ]; then echo "### FAILED:$failed"; else echo "### every step passed"; fi
