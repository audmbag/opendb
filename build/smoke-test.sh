#!/usr/bin/env bash
# Vérifie une version publiable comme le ferait un utilisateur, dans un dossier personnel vide :
#
#   build/smoke-test.sh build/dist/opendb-linux-x86_64.tar.xz
#
# install.sh l'installe, puis la console répond, l'interface web s'ouvre, opendb uninstall refuse de retirer une
# version qui tourne, puis la retire, avec ou sans les données.
set -euo pipefail

archive=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
root=$(cd "$(dirname "$0")/.." && pwd)
home=$(mktemp -d)
port=${SMOKE_PORT:-8123}
# Without a server yet, "kill 0" would stop the whole process group, the caller included.
trap 'if [ -n "${server:-}" ]; then kill "$server" 2> /dev/null || true; fi; rm -rf "$home"' EXIT

check() { printf '  %-36s' "$1"; }

export HOME="$home"
# The data of opendb follow HOME: a variable of the runner must not send them elsewhere.
unset OPENDB_HOME OPENDB_BIN_DIR OPENDB_INSTALL_DIR
# Downloaded and piped to sh, as the README says, from a folder that stands for the releases of GitHub. The PATH is the
# one of a bare system: the machines of the CI have tools that a Mac lacks, such as xz.
latest="$home/releases/latest/download"
mkdir -p "$latest"
ln -s "$archive" "$latest/$(basename "$archive")"
(cd "$latest" && if command -v sha256sum > /dev/null; then sha256sum -- *.tar.xz; else shasum -a 256 -- *.tar.xz; fi > SHA256SUMS)
PATH=/usr/bin:/bin:/usr/sbin:/sbin OPENDB_RELEASES_URL="file://$home/releases" sh < "$root/build/install.sh" > /dev/null
opendb="$home/.local/bin/opendb"
version=$(cat "$home/.local/share/opendb/current/VERSION")

check "installation"
echo "$version"

check "version (opendb --version)"
"$opendb" --version | grep -Fx "opendb $version" || { echo "the binary is not the one of version $version"; exit 1; }

check "commandes d'opendb (opendb)"
# Read whole: grep -q would close the pipe early, and the help would fail on it.
commands=$("$opendb")
grep -q 'serve' <<< "$commands" || { echo "serve n'est pas listé"; exit 1; }
echo ok

check "commandes de Laravel refusées"
if "$opendb" migrate:status > /dev/null 2>&1; then
    echo "migrate:status a répondu"
    exit 1
fi
echo ok

check ".env d'un projet ignoré"
# Started from a Laravel project, opendb keeps its own data: the .env of the project never configures it.
mkdir -p "$home/projet"
printf 'DATABASE_URL=sqlite://projet.sqlite?mode=rwc\nDB_CONNECTION=sqlite\n' > "$home/projet/.env"
(cd "$home/projet" && "$opendb" app:help > /dev/null)
[ ! -e "$home/projet/projet.sqlite" ] && [ -f "$home/.opendb/opendb.sqlite" ] \
    || { echo "le .env du projet a été lu"; exit 1; }
echo ok

check "variables d'un projet ignorées"
# An MCP client run by Bun hands the .env of the project down to opendb as variables.
(cd "$home/projet" && LOG_CHANNEL=stack DB_CONNECTION=mysql DATABASE_URL='sqlite://projet.sqlite?mode=rwc' \
    "$opendb" app:help > /dev/null) || { echo "opendb ne démarre pas"; exit 1; }
[ ! -e "$home/projet/projet.sqlite" ] || { echo "la base du projet a été ouverte"; exit 1; }
echo ok

check "données dans ~/.opendb"
[ -f "$home/.opendb/opendb.key" ] && [ "$(cat "$home/.opendb/opendb.migrated")" = "$version" ] \
    || { echo "clé ou migrations absentes"; exit 1; }
echo ok

check "interface web (/login)"
"$opendb" serve --port "$port" > "$home/serve.log" 2>&1 &
server=$!
for _ in $(seq 1 30); do
    curl -fs -o /dev/null "http://127.0.0.1:$port/login" && break
    sleep 1
done
curl -fs -o /dev/null -w '%{http_code}\n' "http://127.0.0.1:$port/login" || { cat "$home/serve.log"; exit 1; }

check "fichiers de l'interface (public/build)"
asset=$(curl -fs "http://127.0.0.1:$port/login" | grep -o '/build/assets/[^"]*\.js' | head -n 1)
curl -fs -o /dev/null -w '%{http_code}\n' "http://127.0.0.1:$port$asset"

check "uninstall refusé (serveur lancé)"
if "$opendb" uninstall --yes > /dev/null 2>&1; then
    echo "uninstall a retiré une version qui tournait"
    exit 1
fi
echo ok
kill "$server"
wait "$server" 2> /dev/null || true
server=

check "rollback sans version précédente"
if "$opendb" self-update --rollback > /dev/null 2>&1; then
    echo "le retour arrière a réussi sans version précédente"
    exit 1
fi
echo ok

check "uninstall (données gardées)"
"$opendb" uninstall --yes > /dev/null
[ ! -e "$opendb" ] && [ ! -e "$home/.local/share/opendb" ] || { echo "le programme est resté"; exit 1; }
[ -f "$home/.opendb/opendb.sqlite" ] && [ -f "$home/.opendb/opendb.key" ] || { echo "les données ont été retirées"; exit 1; }
echo ok

check "uninstall --purge"
OPENDB_ARCHIVE="$archive" sh "$root/build/install.sh" > /dev/null
"$opendb" uninstall --purge --yes > /dev/null
[ ! -e "$opendb" ] && [ ! -e "$home/.opendb" ] || { echo "il reste des fichiers"; exit 1; }
echo ok
