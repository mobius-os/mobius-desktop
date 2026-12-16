#!/bin/bash
# Sets up a workspace's machine. Runs as root at every boot, so every step is
# safe to repeat. local/machine.rs fills in the blanks (double-underscored
# capitals) and puts it in the machine's Lima settings: in a new machine's
# definition (mobius-host.yaml), and, for a machine made by an older version,
# through Lima's edit on its next start (machine::provision_edit). Lima reads it
# there as one quoted string, which changes backslashes: never write one here.
set -eux -o pipefail
export DEBIAN_FRONTEND=noninteractive

# Docker Engine (the open-source engine, not Docker Desktop), once.
if ! command -v docker >/dev/null 2>&1; then
  apt-get update
  apt-get install -y ca-certificates curl openssl
  install -m 0755 -d /etc/apt/keyrings
  curl -fsSL https://download.docker.com/linux/debian/gpg -o /etc/apt/keyrings/docker.asc
  chmod a+r /etc/apt/keyrings/docker.asc
  . /etc/os-release
  echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/debian ${VERSION_CODENAME} stable" > /etc/apt/sources.list.d/docker.list
  apt-get update
  apt-get install -y docker-ce docker-ce-cli containerd.io docker-compose-plugin
fi
# Git and Python, which the update helper's checkout and installer use, once.
if ! command -v git >/dev/null 2>&1 || ! command -v python3 >/dev/null 2>&1; then
  apt-get update
  apt-get install -y git python3
fi

# This workspace's settings, once. Not traced: the trace (in the boot
# log) would print the secret key.
install -d -m 0700 /etc/mobius
if [ ! -s /etc/mobius/desktop.env ]; then
  set +x
  umask 077
  {
    echo "SECRET_KEY=$(openssl rand -hex 32)"
    echo "MOBIUS_IMAGE=__IMAGE__"
  } > /etc/mobius/desktop.env.new
  mv /etc/mobius/desktop.env.new /etc/mobius/desktop.env
  umask 022
  set -x
fi
# The port it's reached on, which the layout reads from the settings; a
# machine made before that has its settings without it.
if ! grep -q '^MOBIUS_PORT=' /etc/mobius/desktop.env; then
  echo "MOBIUS_PORT=__PORT__" >> /etc/mobius/desktop.env
fi

# The layout this app wrote itself before it came from Möbius.
rm -f /etc/mobius/compose.yml

# Starts Möbius. Once the update helper is installed the container is the
# helper's: it replaces it with reviewed releases and finishes an interrupted
# replacement itself. So then this only starts the container the helper left
# (the app's Stop stops it), and never runs Compose, whose container would
# collide with the helper's by name.
#
# Before that, Möbius runs from the layout Möbius itself keeps
# (deploy/desktop/compose.yml): a checkout of one reviewed commit, root's
# alone. It's fetched here, not while the machine is set up, so a failed
# download fails this start, which systemd tries again, instead of ending the
# setup with nothing left to retry it. The update helper installs from the
# checkout and checks the running container against it, so once the helper's
# settings exist the checkout stays as it was.
cat > /usr/local/sbin/mobius-desktop-start <<'START'
#!/bin/sh
set -eu
if [ -e /etc/mobius-rebuild/config.v4.json ]; then
  [ -e /var/lib/mobius-rebuild/transaction.json ] && exit 0
  exec docker start mobius
fi
PLATFORM_REF=__PLATFORM_REF__
if [ "$(git -C /opt/mobius rev-parse HEAD 2>/dev/null || true)" != "$PLATFORM_REF" ]; then
  rm -rf /opt/mobius.new
  git init -q /opt/mobius.new
  git -C /opt/mobius.new fetch -q --depth 1 https://github.com/mobius-os/mobius.git "$PLATFORM_REF"
  git -C /opt/mobius.new -c advice.detachedHead=false checkout -q FETCH_HEAD
  rm -rf /opt/mobius
  mv /opt/mobius.new /opt/mobius
fi
LAYOUT=/opt/mobius/deploy/desktop/compose.yml
docker volume inspect mobius_app_data >/dev/null 2>&1 || docker volume create mobius_app_data
# A container from another layout (the one this app wrote itself before it
# came from Möbius) is made again from this one, over the same data volume.
RECREATE=
if docker inspect mobius >/dev/null 2>&1 && [ "$(docker inspect -f '{{index .Config.Labels "com.docker.compose.project.config_files"}}' mobius)" != "$LAYOUT" ]; then
  RECREATE=--force-recreate
fi
exec docker compose -p mobius --env-file /etc/mobius/desktop.env -f "$LAYOUT" up -d --pull missing $RECREATE
START
chmod 0755 /usr/local/sbin/mobius-desktop-start

# Installs the update helper from the checkout once Möbius runs, so Settings
# can replace the container with reviewed releases. Until Möbius has started
# (the first start downloads it) this fails, and systemd tries again. It's
# done only once the installer has certified the helper, its last step: it
# writes the helper's settings (config.v4.json) well before that, so an
# install stopped in between is tried again at the next boot.
cat > /usr/local/sbin/mobius-desktop-update-helper <<'HELPER'
#!/bin/sh
set -eu
[ "$(docker inspect -f '{{.State.Running}}' mobius 2>/dev/null)" = true ]
cd /opt/mobius
exec scripts/install-rebuild-helper.sh
HELPER
chmod 0755 /usr/local/sbin/mobius-desktop-update-helper

# Whether this boot replaces the unit a machine made by an older version
# started Möbius with (the layout this app wrote itself). Read from the unit
# file, before it's replaced: that start may be active, still activating, or
# waiting to retry, so its state at any one moment can't tell.
OLD_START=false
if [ -e /etc/systemd/system/mobius.service ] && ! grep -q mobius-desktop-start /etc/systemd/system/mobius.service; then
  OLD_START=true
fi

cat > /etc/systemd/system/mobius.service <<'UNIT'
[Unit]
Description=Möbius workspace
Requires=docker.service
After=docker.service network-online.target
Wants=network-online.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/local/sbin/mobius-desktop-start
TimeoutStartSec=infinity
# The first download can fail on a flaky connection: try again.
Restart=on-failure
RestartSec=30

[Install]
WantedBy=multi-user.target
UNIT

cat > /etc/systemd/system/mobius-update-helper.service <<'UNIT'
[Unit]
Description=Install the Möbius update helper
After=mobius.service
ConditionFileNotEmpty=!/var/lib/mobius-rebuild/helper-protocol

[Service]
Type=oneshot
ExecStart=/usr/local/sbin/mobius-desktop-update-helper
Restart=on-failure
RestartSec=60

[Install]
WantedBy=multi-user.target
UNIT

systemctl daemon-reload
systemctl enable mobius.service mobius-update-helper.service
# Replacing the old unit, its start is restarted once the new one is loaded,
# whatever it's doing: a restart stops a start still running or waiting to
# retry, as well as one that has finished (the unit stays active once Compose
# returns, so starting it would do nothing). The start above then makes the
# container again from Möbius's layout.
if [ "$OLD_START" = true ]; then
  systemctl restart --no-block mobius.service
else
  systemctl start --no-block mobius.service
fi
systemctl start --no-block mobius-update-helper.service
