#!/bin/bash
# Linux only: keeps the workspace's machine from what listens on this
# computer's loopback. QEMU's network hands every address of its own
# (192.168.5.0/24 and fec0::/64), and UDP to 255.255.255.255 and ff02::1, to
# the computer's 127.0.0.1 and ::1, and Lima can't turn that off with QEMU
# (vm-linux.yaml). So the machine refuses them itself, for its own programs and
# for Möbius's container, before Docker starts at each boot. Its root could
# undo this; Möbius runs in a container without that right.
#
# Runs as root at every boot, in one script with provision.sh, which follows it
# (machine::setup_script): a failure here ends both, before Docker or Möbius is
# installed. Lima only warns when a step fails, and runs the next. Lima reads it
# as one quoted string, which changes backslashes: never write one here.
set -eux -o pipefail
if ! command -v nft >/dev/null 2>&1; then
  export DEBIAN_FRONTEND=noninteractive
  # Tried again for about a minute: another install may hold the lock, or the
  # download fail once, and nothing else would try before the next boot.
  tries=1
  until apt-get update; apt-get install -y nftables; do
    [ "$tries" -lt 5 ]
    tries=$((tries + 1))
    sleep 15
  done
fi

# At priority -150: after connections are known, so answers to what the
# computer opened (its ssh, the forwarded port) pass, and before Lima's own
# rule sends name lookups on to a port of the computer's.
# The two addresses for everyone are only dropped on the way out of the machine:
# a container's stop at Docker's bridge, and answers from DHCP (port 67) come in
# to one of them.
cat > /etc/mobius-computer-guard.nft <<'RULES'
table inet mobius_computer_guard
delete table inet mobius_computer_guard
table inet mobius_computer_guard {
  chain guard {
    fib daddr type { local, broadcast, multicast } accept
    ct state established,related accept
    ip daddr 192.168.5.3 meta l4proto { tcp, udp } th dport 53 accept
    ip6 daddr fec0::3 meta l4proto { tcp, udp } th dport 53 accept
    ip daddr 192.168.5.2 udp dport 67 accept
    ip daddr 192.168.5.0/24 counter reject
    ip6 daddr fec0::/10 counter reject
  }
  chain from_machine {
    type filter hook output priority -150; policy accept;
    ip daddr 255.255.255.255 udp dport != 67 counter drop
    ip6 daddr ff02::1 meta l4proto udp counter drop
    jump guard
  }
  chain from_containers {
    type filter hook prerouting priority -150; policy accept;
    jump guard
  }
}
RULES

cat > /etc/systemd/system/mobius-computer-guard.service <<'UNIT'
[Unit]
Description=Keep the Möbius workspace from the computer's private services
DefaultDependencies=no
Before=network-pre.target docker.service
Wants=network-pre.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/sbin/nft -f /etc/mobius-computer-guard.nft

[Install]
WantedBy=multi-user.target
RequiredBy=docker.service
UNIT
systemctl daemon-reload
systemctl enable mobius-computer-guard.service
# Again at every boot, so changed rules apply. Never a restart of the unit:
# Docker requires it, so that would restart Docker, and Möbius with it.
nft -f /etc/mobius-computer-guard.nft
systemctl start mobius-computer-guard.service
