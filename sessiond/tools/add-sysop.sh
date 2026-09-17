#!/bin/sh
# SPDX-License-Identifier: MIT
#
# Add a user holding the sysop role to an identity database.
#
#     tools/add-sysop.sh data/identity.db N7LEM
#
# Reads the password from the terminal.  Needs sqlite3 and argon2(1).
#
# The row this writes carries a password, which is enough to log in
# over telnet, SSH or the web.  It carries no SRP verifier: that needs
# the SRP maths, so it appears the first time the sysop sets their own
# password through noded, and the node's PASSWORD command works from
# then on.

set -eu

if [ $# -ne 2 ]; then
    echo "usage: $0 <identity.db> <callsign>" >&2
    exit 2
fi

db=$1
call=$(printf '%s' "$2" | tr '[:lower:]' '[:upper:]')

for tool in sqlite3 argon2; do
    command -v "$tool" >/dev/null 2>&1 || {
        echo "$0: $tool is not installed" >&2
        exit 1
    }
done

stty -echo 2>/dev/null || true
printf 'password for %s: ' "$call" >&2
read -r password
stty echo 2>/dev/null || true
printf '\n' >&2

[ -n "$password" ] || {
    echo "$0: an empty password logs nobody in" >&2
    exit 1
}

salt=$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
hash=$(printf '%s' "$password" | argon2 "$salt" -id -e)

sqlite3 "$db" <<SQL
CREATE TABLE IF NOT EXISTS users (
    call          TEXT    PRIMARY KEY,
    password_hash TEXT    NOT NULL DEFAULT '',
    srp_salt      BLOB    NOT NULL DEFAULT x'',
    srp_verifier  BLOB    NOT NULL DEFAULT x'',
    ssh_keys      TEXT    NOT NULL DEFAULT '',
    flags         INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS roles (
    call TEXT NOT NULL,
    role TEXT NOT NULL,
    PRIMARY KEY (call, role)
);
INSERT INTO users (call, password_hash, flags) VALUES ('$call', '$hash', 1)
    ON CONFLICT(call) DO UPDATE SET
        password_hash = excluded.password_hash,
        flags = users.flags | 1;
INSERT OR IGNORE INTO roles (call, role) VALUES ('$call', 'sysop');
SQL

echo "$call holds the sysop role in $db" >&2
