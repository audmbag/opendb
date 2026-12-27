#!/bin/bash
# Uses the published desktop app on a Mac as a person does, and keeps what it saw:
#
#   build/macos-desktop-test.sh <version> <previous version> <folder of the report>
#
# such as v0.2.0-beta.7 v0.2.0-beta.6 rapport. The folder receives RAPPORT.md, the captures and the texts of the
# windows. It removes the data of opendb: it only runs on a machine of the CI. Written for the bash 3.2 of macOS, which
# must run it: the machines of GitHub let /bin/bash capture the screen and use the keyboard.
set -uo pipefail

[ "${GITHUB_ACTIONS:-}" = true ] || { echo "This test removes ~/.opendb: it only runs on GitHub Actions." >&2; exit 1; }

version=$1
previous=$2
mkdir -p "$3"
out=$(cd "$3" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
releases=https://github.com/audmbag/opendb/releases
app="/Applications/opendb Desktop.app"
binary="$app/Contents/MacOS/opendb-desktop"
opendb="$HOME/.local/bin/opendb"
work=$(mktemp -d)
user=$(id -un)
failures=0
case $(uname -m) in arm64) arch=aarch64 ;; *) arch=x86_64 ;; esac

# --- The report -------------------------------------------------------------------------------------------------------

section() { printf '\n## %s\n\n| Test | Résultat | Détail |\n|---|---|---|\n' "$1" >> "$out/RAPPORT.md"; echo "== $1"; }
row() {
    detail=$(printf '%s' "$3" | tr '\n|' ' /' | cut -c1-600)
    printf '| %s | %s | %s |\n' "$1" "$2" "$detail" >> "$out/RAPPORT.md"
    printf '  [%s] %s : %s\n' "$2" "$1" "$detail"
}
ok() { row "$1" OK "${2:-}"; }
ko() { row "$1" ÉCHEC "${2:-}"; failures=$((failures + 1)); }
note() { row "$1" "à lire" "${2:-}"; }
# expect <test> <what must be equal> <what is>
expect() { if [ "$2" = "$3" ]; then ok "$1" "$3"; else ko "$1" "attendu : $2 ; obtenu : $3"; fi; }

shot() { screencapture -x "$out/$1.png" 2>> "$out/captures.log" || echo "capture impossible : $1" >> "$out/captures.log"; }
within() { perl -e 'alarm shift; exec @ARGV' "$@"; }
mac() { within 45 "$work/mac" "$@"; }

# --- The app ----------------------------------------------------------------------------------------------------------

app_pid() { pgrep -f 'MacOS/opendb-desktop$' | head -n 1; }
app_version() { /usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$app/Contents/Info.plist" 2> /dev/null; }
port() { cat "$HOME/.opendb/desktop.port" 2> /dev/null; }
answers() { [ -n "$(port)" ] && [ "$(curl -s -m 3 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$(port)/login")" = 200 ]; }

# As the Finder opens it: `open` would hand the app the variables of this shell, among them the language.
from_finder() { env -i HOME="$HOME" USER="$user" LOGNAME="$user" PATH=/usr/bin:/bin:/usr/sbin:/sbin TMPDIR="${TMPDIR:-/tmp}" open "$@"; }

# until_true <seconds> <command…>: the seconds it took, or nothing.
until_true() {
    limit=$1; shift
    begun=$SECONDS
    while [ $((SECONDS - begun)) -lt "$limit" ]; do
        if "$@"; then echo $((SECONDS - begun)); return 0; fi
        sleep 0.5
    done
    return 1
}
gone() { [ -z "$(app_pid)" ]; }
is_version() { [ "$(app_version)" = "$1" ]; }
runs_version() { is_version "$1" && [ -n "$(app_pid)" ] && answers; }
command_is() { [ "$("$opendb" --version 2> /dev/null)" = "opendb $1" ]; }

open_app() {
    from_finder "$app"
    if took=$(until_true 60 answers); then ok "$1" "le serveur répond après $took s"; else ko "$1" "pas de réponse en 60 s"; fi
}
quit_app() {
    # Opening an app that runs brings it to the front, where the keys go.
    from_finder "$app"
    sleep 1
    mac key cmd+q
    until_true 15 gone > /dev/null && return 0
    pkill -f 'MacOS/opendb-desktop' || true
    sleep 2
    return 1
}

install_command() { curl -fsSL "$releases/download/$1/install.sh" | OPENDB_VERSION=$1 within 180 sh; }

# --- Preparation ------------------------------------------------------------------------------------------------------

cat > "$out/RAPPORT.md" << EOF
# opendb Desktop $version sous macOS

$(sw_vers -productName) $(sw_vers -productVersion) ($(uname -m)), $(date '+%Y-%m-%d %H:%M').
EOF
swiftc -O -o "$work/mac" "$here/macos-desktop-test.swift" || { echo "The helper does not compile." >&2; exit 1; }

section "Préparation"
defaults write -g AppleLanguages -array fr-FR
defaults write -g AppleLocale -string fr_FR
note "Écran" "$(mac screen)"
note "Gatekeeper" "$(spctl --status 2>&1)"
shot 00-bureau
if [ -s "$out/00-bureau.png" ]; then ok "Captures de l'écran"; else ko "Captures de l'écran" "$(cat "$out/captures.log")"; fi

# --- The update of the previous version -------------------------------------------------------------------------------

section "Mise à jour depuis ${previous#v}"
install_command "$previous" > "$out/commande-$previous.txt" 2>&1
if command_is "${previous#v}"; then ok "Commande installée" "${previous#v}"; else ko "Commande installée" "$(tail -n 3 "$out/commande-$previous.txt")"; fi
curl -fsSL "$releases/download/$previous/opendb-desktop-macos-$arch.app.tar.gz" | tar -xz -C /Applications
expect "App installée" "${previous#v}" "$(app_version)"
open_app "Ouverture"
sleep 4
shot 10-precedente
# The update is downloaded in the background, 40 MB, and nothing says when it is there.
sleep 40
if quit_app; then ok "Cmd+Q ferme l'app"; else ko "Cmd+Q ferme l'app" "encore ouverte après 15 s"; fi
expect "La fermeture installe la mise à jour" "${version#v}" "$(app_version)"

open_app "Réouverture"
sleep 4
shot 11-mise-a-jour
if took=$(until_true 120 command_is "${version#v}"); then ok "L'app entraîne la commande" "$took s"; else ko "L'app entraîne la commande" "$("$opendb" --version 2>&1)"; fi

# watch <name> <version>: a capture every two seconds while the open app moves to this version.
watch() {
    begun=$SECONDS
    number=0
    while [ $((SECONDS - begun)) -lt 120 ]; do
        number=$((number + 1))
        [ $number -le 25 ] && shot "$1-$(printf '%02d' $number)"
        runs_version "$2" && { echo $((SECONDS - begun)); return 0; }
        sleep 2
    done
    return 1
}
within 180 "$opendb" self-update --rollback > "$out/retour.txt" 2>&1
note "opendb self-update --rollback" "$(cat "$out/retour.txt")"
if took=$(watch 12-retour "${previous#v}"); then ok "L'app ouverte suit le retour" "$took s"; else ko "L'app ouverte suit le retour" "app $(app_version), processus « $(app_pid) »"; fi
within 180 "$opendb" self-update > "$out/avance.txt" 2>&1
note "opendb self-update" "$(cat "$out/avance.txt")"
if took=$(watch 13-avance "${version#v}"); then ok "L'app ouverte suit la mise à jour" "$took s"; else ko "L'app ouverte suit la mise à jour" "app $(app_version), processus « $(app_pid) »"; fi

# --- Uninstalling -----------------------------------------------------------------------------------------------------

section "Désinstallation"
address=$(port)
quit_app || ko "Cmd+Q après une mise à jour" "encore ouverte après 15 s"
if curl -s -m 3 -o /dev/null "http://127.0.0.1:$address/login"; then ko "Le serveur s'arrête avec l'app" "le port $address répond encore"; else ok "Le serveur s'arrête avec l'app"; fi
find "$HOME/Library" -maxdepth 4 -iname '*opendb*' 2> /dev/null | sed "s|$HOME|~|" > "$out/bibliotheque-avant.txt"
note "Dossiers de l'app avant" "$(cat "$out/bibliotheque-avant.txt")"
rm -rf "$app"
within 60 "$opendb" uninstall --purge --yes > "$out/desinstallation.txt" 2>&1
note "opendb uninstall --purge --yes" "$(cat "$out/desinstallation.txt")"
rest=$(find "$HOME/Library" "$HOME/.local" "$HOME/.opendb" -maxdepth 4 -iname '*opendb*' 2> /dev/null | sed "s|$HOME|~|")
expect "Il ne reste rien" "" "$rest"
[ -n "$rest" ] && find "$HOME/Library" "$HOME/.opendb" -maxdepth 4 -iname '*opendb*' -prune -exec rm -rf {} + 2> /dev/null

# --- The disk image, and a first opening ------------------------------------------------------------------------------

section "Installation par le .dmg"
dmg="$work/opendb-desktop-macos-$arch.dmg"
curl -fsSL -o "$dmg" "$releases/download/$version/opendb-desktop-macos-$arch.dmg"
volume=$(hdiutil attach -noverify "$dmg" | sed -n 's|.*\(/Volumes/.*\)$|\1|p' | head -n 1)
if [ -d "$volume/opendb Desktop.app" ]; then ok "Le .dmg contient l'app" "$(ls "$volume" | tr '\n' ' ')"; else ko "Le .dmg contient l'app" "volume « $volume »"; fi
from_finder "$volume"
sleep 3
shot 20-dmg
osascript -e 'tell application "Finder" to close every window' > /dev/null 2>&1
ditto "$volume/opendb Desktop.app" "$app"
hdiutil detach "$volume" > /dev/null 2>&1
expect "Version" "${version#v}" "$(app_version)"
if signature=$(codesign --verify --deep --strict "$app" 2>&1); then ok "Signature intacte (sans certificat Apple)"; else ko "Signature intacte" "$signature"; fi
note "macOS demandé" "$(/usr/libexec/PlistBuddy -c 'Print LSMinimumSystemVersion' "$app/Contents/Info.plist") ; $(xcrun vtool -show-build "$binary" 2> /dev/null | grep -i -E 'minos|version ' | head -n 1)"

section "Première ouverture"
from_finder "$app"
for number in 1 2 3 4 5 6 7 8; do shot "21-ouverture-$number"; sleep 0.3; done
if took=$(until_true 60 answers); then ok "Le serveur répond"; else ko "Le serveur répond" "rien en 60 s"; fi
pid=$(app_pid)
sleep 3
mac screen > "$out/fenetre.txt"
mac windows "$pid" >> "$out/fenetre.txt"
note "Écran et fenêtre" "$(cat "$out/fenetre.txt")"
shot 22-connexion
mac tree "$pid" > "$out/22-connexion.txt" 2>&1
mac menu "$pid" > "$out/menu.txt" 2>&1
note "Barre de menus (Mac en français)" "$(cat "$out/menu.txt")"
if mac wait "$pid" "Se connecter" 20; then ok "La page est en français"; else ko "La page est en français" "« Se connecter » absent"; fi

section "Clavier et connexion"
printf 'vide' | pbcopy
mac fill "$pid" 1 "opendbé" && mac key cmd+a && mac key cmd+c
sleep 0.5
expect "Cmd+A puis Cmd+C dans un champ" "opendbé" "$(pbpaste)"
printf 'opendb' | pbcopy
mac key cmd+a; mac key cmd+v; sleep 0.5; mac key cmd+a; mac key cmd+x; sleep 0.5
expect "Cmd+V puis Cmd+X dans un champ" "opendb" "$(pbpaste)"
mac key cmd+a; mac key cmd+v
mac fill "$pid" 2 "opendb"
shot 23-connexion-remplie
mac key return
sleep 5
shot 24-accueil
mac tree "$pid" > "$out/24-accueil.txt" 2>&1
if grep -q "Se connecter" "$out/24-accueil.txt"; then ko "Connexion" "la page de connexion est encore là"; else ok "Connexion"; fi

section "Fenêtre"
osascript -e 'tell application "System Events" to tell appearance preferences to set dark mode to true' 2>> "$out/captures.log"
sleep 2; shot 30-theme-sombre
osascript -e 'tell application "System Events" to tell appearance preferences to set dark mode to false' 2>> "$out/captures.log"
sleep 2; shot 31-theme-clair
mac place "$pid" 40 60 500 600; sleep 2; shot 32-etroite
note "Fenêtre réduite à 500 de large" "$(mac windows "$pid")"
mac place "$pid" 120 90 1000 640; sleep 1
moved=$(mac windows "$pid")
mac key cmd+ctrl+f; sleep 3; shot 33-plein-ecran
note "Ctrl+Cmd+F (plein écran)" "$(mac windows "$pid")"
mac key cmd+ctrl+f; sleep 3
mac key cmd+=; mac key cmd+=; sleep 1; shot 34-zoom; mac key cmd+0; sleep 1
mac key cmd+m; sleep 2; shot 35-reduite
from_finder "$app"; sleep 2; shot 36-rouverte
expect "Une seule app à la fois" 1 "$(pgrep -f 'MacOS/opendb-desktop$' | wc -l | tr -d ' ')"
before=$(mac windows "$pid")
mac key cmd+w; sleep 3; shot 37-cmd-w
note "Cmd+W" "processus « $(app_pid) » ; fenêtre : $(mac windows "$pid" 2>&1)"
[ -n "$(app_pid)" ] && { quit_app || ko "Cmd+Q" "encore ouverte après 15 s"; }

address=$(port)
open_app "Deuxième ouverture"
pid=$(app_pid)
sleep 4
shot 38-deuxieme-ouverture
expect "Même port" "$address" "$(port)"
expect "La fenêtre reprend sa place" "$before" "$(mac windows "$pid")"
note "Place demandée avant le plein écran" "$moved"
mac tree "$pid" > "$out/38-deuxieme-ouverture.txt" 2>&1
if grep -q "Se connecter" "$out/38-deuxieme-ouverture.txt"; then ko "La connexion est gardée" "la page de connexion revient"; else ok "La connexion est gardée"; fi
kill -9 "$pid"; sleep 3
if answers; then ko "Le serveur s'arrête si l'app plante" "le port $(port) répond encore"; else ok "Le serveur s'arrête si l'app plante"; fi
cp -R "$HOME/.opendb/logs" "$out/journaux" 2> /dev/null

# --- The command that installs the app --------------------------------------------------------------------------------

section "opendb desktop"
rm -rf "$app"
install_command "$version" > "$out/commande-$version.txt" 2>&1
LANG=fr_FR.UTF-8 within 240 "$opendb" desktop --yes > "$out/opendb-desktop.txt" 2>&1
expect "Code de sortie" 0 "$?"
expect "Installe l'app" "${version#v}" "$(app_version)"
if took=$(until_true 60 answers); then ok "Ouvre l'app" "$took s"; else ko "Ouvre l'app" "$(tail -n 3 "$out/opendb-desktop.txt")"; fi
sleep 3; shot 40-opendb-desktop
quit_app || ko "Cmd+Q" "encore ouverte après 15 s"

# --- Gatekeeper, last: its window may stay ----------------------------------------------------------------------------

section "Avertissement d'Apple"
sudo spctl --global-enable 2>&1 | head -n 2
note "Gatekeeper" "$(spctl --status 2>&1)"
note "Avis de macOS sur l'app" "$(spctl --assess --type execute --verbose=2 "$app" 2>&1)"
# What Safari marks on the files it downloads.
xattr -w com.apple.quarantine "0081;$(printf '%x' "$(date +%s)");Safari;$(uuidgen)" "$app"
from_finder "$app" 2> "$out/quarantaine.txt"
sleep 8
shot 50-avertissement
if gone; then note "App téléchargée par Safari" "macOS ne l'ouvre pas : voir la capture 50. $(cat "$out/quarantaine.txt")"; else note "App téléchargée par Safari" "macOS l'ouvre sans rien demander"; fi

printf '\n%s échec(s).\n' "$failures" >> "$out/RAPPORT.md"
[ "$failures" -eq 0 ]
