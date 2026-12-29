#!/bin/bash
# One-server virtax on this host, reached over SSH to itself. Prints the time of every step.
set -euo pipefail
t0=$SECONDS; step(){ echo "== $1 at $((SECONDS-t0)) s"; }
CARD=${CARD:-$(ip route get 1.1.1.1 | sed -n 's/.* dev \([^ ]*\).*/\1/p')}; ADDR=${ADDR:-$(ip route get 1.1.1.1 | sed -n 's/.* src \([^ ]*\).*/\1/p')}
echo "card $CARD address $ADDR user $USER"
mkdir -p ~/.ssh ~/one; chmod 700 ~/.ssh
[ -f ~/.ssh/id_ed25519 ] || ssh-keygen -q -t ed25519 -N '' -f ~/.ssh/id_ed25519
cat ~/.ssh/id_ed25519.pub >> ~/.ssh/authorized_keys; chmod 600 ~/.ssh/authorized_keys; chmod go-w ~
sudo systemctl start ssh; ssh-keyscan -H "$ADDR" >> ~/.ssh/known_hosts 2>/dev/null
ssh "$USER@$ADDR" 'sudo -n true && echo ssh and sudo ok'
cd ~/one; step installer
curl -fsSL https://storage.googleapis.com/virtax-releases/install-virtax-install.sh | sh
./virtax-install init --example single-node; cp cluster.toml starter.toml
python3 - "$USER@$ADDR" "$ADDR" "$CARD" "${POOL:-20GiB}" <<'P'
import re,sys
ssh,addr,card,pool=sys.argv[1:]
t=open('cluster.toml').read()
t,n=re.subn(r'(?m)^version = .*','version = "0.1.25"',t)
assert n == 1, "expected one release version in cluster.toml"
# The cluster takes up what these programs know beside the release as soon as they run, not after an hour.
t,n=re.subn(r'(?m)^\[cluster\]$','[cluster]\nraise_after = 0',t)
assert n == 1, "expected one [cluster] in cluster.toml"
t=re.sub(r'(?m)^ssh = .*',f'ssh = "{ssh}"',t); t=re.sub(r'(?m)^at = .*',f'at = "{addr}"',t)
t=re.sub(r'(?m)^blocks = .*',f'blocks = ["{addr}/32"]',t); t=re.sub(r'(?m)^addresses = .*',f'addresses = ["{addr}"]',t)
t=re.sub(r'(?m)^outside = .*',f'outside = "{card}"',t); t=re.sub(r'(?m)^size = .*',f'size = "{pool}"',t)
open('cluster.toml','w').write(t)
P
grep -v '^ *#' cluster.toml | grep .
./virtax-install up cluster.toml --dry-run; step up
./virtax-install up cluster.toml; step installed
