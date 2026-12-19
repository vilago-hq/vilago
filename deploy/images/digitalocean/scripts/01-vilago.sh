#!/bin/sh
# Vilago's part of the one-click image (#1794), run by Packer on the build
# droplet as root, before DigitalOcean's cleanup and check.
#
# Docker and the first boot, and **none of Vilago** (Yuki, 2026-12-03): each
# droplet downloads the install script on its first boot and installs the
# newest release, as everywhere else.
set -eu

die() {
  echo "01-vilago: $*" >&2
  exit 1
}

apt-get -qq update
apt-get -qqy -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold full-upgrade

# **Docker the way the install script installs it**: the distribution's
# docker.io, started at boot. The first boot would install it anyway; here,
# it's a minute and a half sooner.
apt-get -qqy install docker.io
systemctl enable --now docker
apt-get -qqy clean

chmod 755 /var/lib/cloud/scripts/per-instance/001_onboot /etc/update-motd.d/99-vilago-invite
# **The invite above the console's login prompt**, as cloud-init.yaml's
# bootcmd makes it (#1795): the console prints /etc/issue.d's files there, and
# skips this link until the first run has written what it leads to.
mkdir -p /etc/issue.d
ln -sfn /root/vilago-invite.txt /etc/issue.d/vilago-invite.issue

# **Nothing of Vilago in the image**: no image, and nothing of an install.
# A volume or a container here would be every droplet's, one account shared
# by all of them.
[ -z "$(docker images -q)" ] || die "the image has Docker images in it: $(docker images --format '{{.Repository}}:{{.Tag}}' | tr '\n' ' ')"
! docker volume inspect vilago-home >/dev/null 2>&1 || die "the image has a vilago-home volume in it."
! docker container inspect vilago >/dev/null 2>&1 || die "the image has a vilago container in it."
[ ! -e /root/vilago-invite.txt ] || die "the image has an invite in it."
[ ! -e /root/vilago-install.sh ] || die "the image has the install script in it."
# The first boot makes the swap file; one here would be a gigabyte of snapshot.
[ ! -e /swapfile ] || die "the image has a swap file in it."

# **DigitalOcean's droplet agent out**: 99-img-check.sh fails an image with
# /opt/digitalocean in it. DigitalOcean installs it again on each droplet it
# makes (MEASURED 2026-12-03, #2155), so the Droplet Console still works.
if dpkg -s droplet-agent >/dev/null 2>&1; then
  apt-get -qqy purge droplet-agent
fi
rm -rf /opt/digitalocean
