#!/bin/sh
# The firewall on, as DigitalOcean's one-click images have it (#1794).
#
# Vilago opens no ports: it only connects out. So SSH is the only way in, and
# rate-limited. Docker publishes nothing for vilago, so nothing gets around
# this.
set -eu
ufw limit ssh
ufw --force enable

# **Nothing more in /var/log until the snapshot.** The firewall logs every
# probe it blocks, and on a public address they start within seconds, so
# kern.log and ufw.log fill again after the cleanup empties them, and
# 99-img-check.sh warns (MEASURED 2026-12-03: four lines in 30 s). With
# rsyslog stopped, both stayed empty (MEASURED on a droplet from the image,
# 45 s); it starts again on the droplet's first boot.
systemctl stop syslog.socket rsyslog.service
