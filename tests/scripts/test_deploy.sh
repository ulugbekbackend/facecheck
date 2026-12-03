#!/bin/sh
# Static checks of the deployment files.
set -eu

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
fail() { echo "FAIL: $1" >&2; exit 1; }

# The API (and the database) must be published on the loopback address by default.
grep -q '"\${API_BIND:-127.0.0.1}:\${API_PORT}:\${API_PORT}"' "$ROOT/docker-compose.yml" \
  || fail "api port must default to 127.0.0.1"
grep -q '"127.0.0.1:\${DB_PORT}:\${DB_PORT}"' "$ROOT/docker-compose.yml" \
  || fail "database port must be bound to 127.0.0.1"

# Shell scripts must keep LF line endings.
grep -Eq '^\*\.sh +text +eol=lf' "$ROOT/.gitattributes" || fail ".gitattributes lacks '*.sh text eol=lf'"
for script in "$ROOT"/scripts/*.sh "$ROOT"/tests/scripts/*.sh; do
  if grep -q "$(printf '\r')" "$script"; then fail "$script has CRLF line endings"; fi
done

# The runtime image does not run as root and has a health check.
grep -q '^USER 10001' "$ROOT/Dockerfile" || fail "runtime image must run as uid 10001"
grep -q '^HEALTHCHECK' "$ROOT/Dockerfile" || fail "runtime image needs a HEALTHCHECK"
echo ok
