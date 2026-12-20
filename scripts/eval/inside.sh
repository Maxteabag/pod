#!/bin/bash
set -euo pipefail
test -e /.dockerenv
test ! -e /var/run/docker.sock
test "$(findmnt -no FSTYPE /tmp)" = tmpfs
findmnt -no OPTIONS /opt/lab | grep -qw ro
(cd /opt/lab && sha256sum --quiet -c SHA256SUMS)
iptables -P OUTPUT DROP
iptables -A OUTPUT -p tcp --dport 7690 -j REJECT
iptables -A OUTPUT -o lo -j ACCEPT
for net in 0/8 10/8 100.64.0.0/10 169.254.0.0/16 172.16.0.0/12 192.168.0.0/16 224/4 240/4; do
    iptables -A OUTPUT -d "$net" -j REJECT
done
iptables -A OUTPUT -p udp --dport 53 -j ACCEPT
iptables -A OUTPUT -p tcp --dport 443 -j ACCEPT
display=()
if [[ $1 == codex ]]; then display=(xvfb-run -a); fi
exec setpriv --reuid=1000 --regid=1000 --clear-groups --bounding-set=-all --no-new-privs \
    env -i PATH=/opt/lab:/usr/local/bin:/usr/bin:/bin LANG=C.UTF-8 HOME=/tmp/login \
    OPENCODE_DISABLE_AUTOUPDATE=true "${display[@]}" /opt/tools/bin/python -Bu /opt/lab/suite.py "$@"
