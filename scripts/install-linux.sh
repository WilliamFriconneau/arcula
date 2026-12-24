#!/bin/sh
# Scribe — installation locale sous Linux (Arch, Debian, Ubuntu).
# Lance le serveur sur 127.0.0.1, sans ouvrir de port vers l'extérieur.
set -eu

BIN="${ARCULA_BIN:-scribe}"
PREFIX="${PREFIX:-/usr/local}"
DATA="${ARCULA_DATA_DIR:-/var/lib/arcula}"
USER_NAME="${ARCULA_USER:-arcula}"
BIND="${ARCULA_BIND:-127.0.0.1:8791}"

say() { printf '%s\n' "$*"; }

if [ "$(id -u)" -ne 0 ]; then
  say "Cette installation a besoin des droits root (sudo)."
  exit 1
fi

if [ ! -x "$BIN" ] && ! command -v "$BIN" >/dev/null 2>&1; then
  say "Binaire introuvable. Télécharge l'archive Linux de la page des versions (Releases), décompresse-la,"
  say "puis, depuis son dossier : sudo ARCULA_BIN=./scribe sh install-linux.sh"
  say "(L'ancienne commande arcula reste disponible : ARCULA_BIN=./arcula fonctionne aussi.)"
  say "(En développement : cargo build --release, puis ARCULA_BIN=./target/release/scribe.)"
  exit 1
fi

if ! id -u "$USER_NAME" >/dev/null 2>&1; then
  useradd --system --home-dir "$DATA" --shell /usr/sbin/nologin "$USER_NAME"
fi

install -d -o "$USER_NAME" -g "$USER_NAME" -m 700 "$DATA"

SRC="$(command -v "$BIN" || printf '%s' "$BIN")"
install -m 755 "$SRC" "$PREFIX/bin/scribe"
install -m 755 "$SRC" "$PREFIX/bin/arcula"

runuser -u "$USER_NAME" -- env ARCULA_DATA_DIR="$DATA" "$PREFIX/bin/scribe" init >/dev/null
runuser -u "$USER_NAME" -- env ARCULA_DATA_DIR="$DATA" "$PREFIX/bin/scribe" service print --bind "$BIND" \
  > /etc/systemd/system/arcula.service

systemctl daemon-reload
systemctl enable arcula.service
# Relance même un service déjà actif : c’est ce qui applique une mise à jour.
systemctl restart arcula.service

say ""
say "Scribe est installé."
say "  adresse locale : http://$BIND"
say "  données        : $DATA"
say ""
say "Crée le premier compte :"
say "  sudo -u $USER_NAME scribe account create <nom>"
say "  sudo -u $USER_NAME scribe key create <nom> --label <assistant>"
say ""
say "L'ancienne commande arcula reste installée comme alias de scribe."
say "Le port n'est ouvert que sur la machine. Voir docs/tailscale.md pour y accéder à distance."
