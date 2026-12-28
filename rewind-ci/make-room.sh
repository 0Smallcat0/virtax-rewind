#!/bin/bash
# virtax keeps 20 GiB of the disk free; a hosted runner starts with 14. Its preinstalled SDKs are not used here.
set -u
df -h / | tail -1
sudo rm -rf /usr/share/dotnet /usr/local/lib/android /opt/ghc /usr/local/.ghcup /opt/hostedtoolcache/CodeQL /usr/share/swift /usr/local/share/powershell /opt/microsoft /opt/google /usr/local/share/boost /usr/local/share/chromium
df -h / | tail -1
