#!/usr/bin/env bash
# Puts xrnzic's sync server on a home server of one's own reached over ssh (Termux with runit and
# Tailscale Funnel), so the devices' link and Listen Together go through it instead of Limusic's.
# Safe to run again: an update replaces the program and restarts it.
#
#     scripts/xrnzic/deploy-sync.sh <ssh-host>
#
# It has no login, and anyone who knows its address could open rooms on it, so the public path
# holds a random word, made once and kept in ~/.config/xrnzic/sync-path (never in git, nor printed
# by anything but this). It keeps nothing on disk: the devices open their room again by themselves.
# The program is GitHub's build of this checkout's commit.
set -euo pipefail
umask 077
HOST=${1:?usage: scripts/xrnzic/deploy-sync.sh <ssh-host>}
REPO=Xernnn/xrnzic PORT=5250 NAME=xrnzic-sync
cd "$(dirname "$0")/../.."

[ -z "$(git status --porcelain --untracked-files=no)" ] || { echo "This checkout has changes that aren't committed." >&2; exit 1; }
head=$(git rev-parse HEAD)
run=$(gh run list -R "$REPO" --workflow xrnzic.yml --commit "$head" --status success --limit 1 --json databaseId --jq '.[0].databaseId // empty')
[ -n "$run" ] || { echo "GitHub has no passing build of ${head:0:8} yet. Nothing was changed." >&2; exit 1; }
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
gh run download "$run" -R "$REPO" -n xrnzic-sync-aarch64 -D "$tmp"

secret=$HOME/.config/xrnzic/sync-path
mkdir -p "${secret%/*}"
[ -s "$secret" ] || python3 -c 'import secrets; print("xrnzic-" + secrets.token_hex(12))' > "$secret"
path=$(cat "$secret")
[[ $path =~ ^xrnzic-[0-9a-f]{24}$ ]] || { echo "$secret doesn't hold a path of this script's." >&2; exit 1; }

echo "Trying it on $HOST, beside what runs..."
ssh "$HOST" 'set -e
  [ -x ~/.local/bin/sv-guard ] || { echo "sv-guard is missing: phone/install-sv-guard, in the home-server repo." >&2; exit 1; }
  mkdir -p ~/xrnzic-sync && cd ~/xrnzic-sync
  cat > limusic-sync.new && chmod 755 limusic-sync.new
  HOST=127.0.0.1 PORT=5298 ./limusic-sync.new >/dev/null 2>&1 & pid=$!
  sleep 2
  said=$(curl -s -m 5 http://127.0.0.1:5298/health || true)
  kill $pid 2>/dev/null || true
  if [ "$said" != ok ]; then rm -f limusic-sync.new; echo "It does not run on this phone. Nothing was changed." >&2; exit 1; fi
  mv limusic-sync.new limusic-sync
' < "$tmp/limusic-sync"

echo "Setting up the service..."
ssh "$HOST" "PORT=$PORT NAME=$NAME bash -s" <<'S'
set -e
S=$PREFIX/var/service; export SVDIR=$S
run() {
  cat <<EOS
#!$PREFIX/bin/sh
# xrnzic's sync server: the devices' link and Listen Together. Keeps nothing on disk.
$HOME/.local/bin/sv-guard $PORT $HOME/xrnzic-sync/limusic-sync || exit 1
HOST=127.0.0.1 PORT=$PORT NO_COLOR=1 exec $HOME/xrnzic-sync/limusic-sync 2>&1
EOS
}
if [ -d "$S/$NAME" ]; then
  run > "$S/$NAME/run.new"; chmod 755 "$S/$NAME/run.new"; mv "$S/$NAME/run.new" "$S/$NAME/run"
  sv restart $NAME >/dev/null
else
  # Under a dot name runit ignores until it is whole.
  T=$S/.$NAME.new; rm -rf "$T"; mkdir -p "$T/log"
  run > "$T/run"
  printf '#!%s/bin/sh\nmkdir -p "%s/var/log/sv/%s"\nexec svlogd -tt "%s/var/log/sv/%s"\n' "$PREFIX" "$PREFIX" $NAME "$PREFIX" $NAME > "$T/log/run"
  chmod 755 "$T/run" "$T/log/run"; mv "$T" "$S/$NAME"
fi
for _ in $(seq 10); do
  [ "$(curl -s -m 3 http://127.0.0.1:$PORT/health || true)" != ok ] || exit 0
  sleep 2
done
echo "It did not start. Its log:" >&2; tail -20 "$PREFIX/var/log/sv/$NAME/current" >&2; exit 1
S

# `funnel`, never `serve`: serve makes the port tailnet-only and takes every other path down.
ssh "$HOST" "tailscale funnel --bg --set-path /$path http://127.0.0.1:$PORT >/dev/null"
base=$(ssh "$HOST" 'tailscale status --json' | python3 -c 'import json,sys; print(json.load(sys.stdin)["Self"]["DNSName"].rstrip("."))')
[ "$(curl -s -m 20 "https://$base/$path/health")" = ok ] || { echo "It runs, but its public address doesn't answer yet." >&2; exit 1; }
echo
echo "It answers. The address for both apps:"
echo "    wss://$base/$path/ws"
