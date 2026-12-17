#!/usr/bin/env bash
# Vérifie l'app de bureau construite, dans un dossier personnel vide, lancée avec une commande comme le font ses
# migrations et les clients MCP, et comme elle lance son propre serveur :
#
#   build/desktop-smoke-test.sh <app> <version>
#
# <app> est l'AppImage sous Linux, le binaire de opendb Desktop.app/Contents/MacOS sous macOS. L'app doit trouver ses
# ressources, que ses installeurs rangent à part du binaire, et garder ses données dans ~/.opendb comme la CLI.
set -euo pipefail

app=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
version=$2
home=$(mktemp -d)
port=${SMOKE_PORT:-8124}
# L'AppImage lance l'app dans un processus à part : le serveur est arrêté par le port qu'il sert.
trap 'pkill -f "serve --host 127.0.0.1 --port $port" 2> /dev/null || true; rm -rf "$home"' EXIT

check() { printf '  %-36s' "$1"; }

export HOME="$home"
unset OPENDB_HOME
# Sans FUSE, comme dans un conteneur, l'AppImage se décompresse à chaque lancement.
export APPIMAGE_EXTRACT_AND_RUN=1

check "version (--version)"
"$app" --version | grep -Fx "opendb $version" || { echo "l'app n'est pas de la version $version"; exit 1; }

check "commandes de Laravel refusées"
if "$app" migrate:status > /dev/null 2>&1; then
    echo "migrate:status a répondu"
    exit 1
fi
echo ok

check "interface web (/login)"
"$app" serve --host 127.0.0.1 --port "$port" > "$home/serve.log" 2>&1 &
for _ in $(seq 1 60); do
    curl -fs -o /dev/null "http://127.0.0.1:$port/login" && break
    sleep 1
done
curl -fs -o /dev/null -w '%{http_code}\n' "http://127.0.0.1:$port/login" || { cat "$home/serve.log"; exit 1; }

check "fichiers de l'interface (public/build)"
asset=$(curl -fs "http://127.0.0.1:$port/login" | grep -o '/build/assets/[^"]*\.js' | head -n 1)
curl -fs -o /dev/null -w '%{http_code}\n' "http://127.0.0.1:$port$asset"

check "données dans ~/.opendb"
[ -f "$home/.opendb/opendb.key" ] && [ "$(cat "$home/.opendb/opendb.migrated")" = "$version" ] \
    || { echo "clé ou migrations absentes"; exit 1; }
echo ok
