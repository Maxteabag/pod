#!/bin/sh
# The machine that an organization runs on, as apps see it: one address with the open ports. The
# servers behind it have other addresses, which are of no use to an app, and to them everybody
# seems to come from here.
#
#   front.sh SERVER MEDIA: the two inner addresses
set -eu

open() {
    iptables -t nat -A PREROUTING -m addrtype --dst-type LOCAL -p "$1" -m multiport --dports "$2" \
        -j DNAT --to-destination "$3"
}

open tcp 8789 "$1"
open tcp 7880,7881,5349 "$2"
open udp 7882,3478 "$2"
iptables -t nat -A POSTROUTING -m conntrack --ctstate DNAT -j MASQUERADE
# There is no other way through.
iptables -P FORWARD DROP
iptables -A FORWARD -m conntrack --ctstate DNAT -j ACCEPT
exec sleep infinity
