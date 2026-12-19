# Vilago's one-click image for the DigitalOcean Marketplace (#1794).
#
# A person picks Vilago in the Marketplace, makes a droplet from it, and on
# its first boot the droplet downloads and runs the install script, as
# everywhere else: the newest released Vilago, one agent with its own chat
# account, and no AI key. The invite is then on the droplet's console, in the
# login message, and in /root/vilago-invite.txt. After joining, the person
# chooses an AI in the Vilago app's Setup.
#
# **None of Vilago is in the image** (Yuki, 2026-12-03). It's Docker, the
# first boot (files/var/lib/cloud/scripts/per-instance/001_onboot), the
# login message and the firewall. So a droplet made months after the
# snapshot still gets the newest release, and nothing in the snapshot goes
# stale but Ubuntu and Docker. If the download fails, the login message says
# so and how to run it again; there's no older copy to fall back on.
#
# Build it, with a DigitalOcean token in DIGITALOCEAN_TOKEN:
#
#   cd deploy/images/digitalocean
#   packer init . && packer build -only=digitalocean.vilago .
#
# It makes a droplet, provisions it, cleans and checks it with DigitalOcean's
# own scripts, then powers it off, snapshots it and deletes it. The snapshot
# is what goes to the Marketplace. A check that fails stops the build.
#
# **DigitalOcean's scripts are theirs, unchanged**: scripts/90-cleanup.sh and
# scripts/99-img-check.sh, byte for byte from github.com/digitalocean/
# marketplace-partners at fb9f872e (2026-11-05), Apache-2.0
# (scripts/LICENSE-digitalocean.md). Take a new copy rather than edit them, so
# what passes here is what passes their review.
#
# **The real run** is a droplet made from the snapshot, checked with
# `deploy/cloud-init-check.sh check|again|rerun IP`: the same checks as the
# cloud-init route, since the first boot does the same install. It needs the
# published install script and image, so it's after launch (#487).

packer {
  required_plugins {
    digitalocean = {
      version = "= 1.4.2"
      source  = "github.com/digitalocean/digitalocean"
    }
  }
}

# **The smallest droplet for vilago: 2 GB, s-1vcpu-2gb, $12 a month** (Yuki,
# 2026-12-05). Built on it, the image can't go on a droplet with a smaller
# disk (50 GB), which keeps the 1 GB ones out. 1 GB installs and joins
# (#1795, MEASURED 2026-12-03), but agents at work need more.
variable "size" {
  type    = string
  default = "s-1vcpu-2gb"
}

# Every region has the size above (2026-12-05); sfo2 is where the image was
# first built. The snapshot is copied to every region when the Marketplace
# publishes it.
variable "region" {
  type    = string
  default = "sfo2"
}

variable "base_image" {
  type    = string
  default = "ubuntu-26-04-x64"
}

locals {
  stamp = formatdate("YYYYMMDD-hhmm", timestamp())
}

# **Or on a droplet already made**, for an install whose DigitalOcean calls
# wait for a person's yes, as vilago's own connection does: making a droplet,
# snapshotting it and deleting it each wait, and Packer's builder can't. Make
# it from base_image at size, with an SSH key, then:
#
#   packer build -only=null.droplet -var droplet_ip=IP -var ssh_key=KEY .
#
# then power it off, snapshot it and delete it through the API.
variable "droplet_ip" {
  type    = string
  default = ""
}

variable "ssh_key" {
  type    = string
  default = ""
}

source "null" "droplet" {
  communicator         = "ssh"
  ssh_host             = var.droplet_ip
  ssh_username         = "root"
  ssh_private_key_file = var.ssh_key
}

source "digitalocean" "vilago" {
  image         = var.base_image
  region        = var.region
  size          = var.size
  ssh_username  = "root"
  droplet_name  = "vilago-image-${local.stamp}"
  snapshot_name = "vilago-${local.stamp}"
  tags          = ["vilago-image-build"]
}

build {
  sources = ["source.digitalocean.vilago", "source.null.droplet"]

  # The droplet's own first boot first, so nothing below races it. 2 is
  # "done, with recoverable errors": shown, and not a reason to stop.
  provisioner "shell" {
    inline = ["cloud-init status --wait --long >/tmp/cloud-init-status || [ $? = 2 ]; cat /tmp/cloud-init-status"]
  }

  provisioner "file" {
    source      = "${path.root}/files/etc/"
    destination = "/etc/"
  }

  provisioner "file" {
    source      = "${path.root}/files/var/"
    destination = "/var/"
  }

  provisioner "shell" {
    environment_vars = [
      "DEBIAN_FRONTEND=noninteractive",
      "LC_ALL=C",
      "LANG=en_US.UTF-8",
      "LC_CTYPE=en_US.UTF-8",
    ]
    scripts = [
      "${path.root}/scripts/01-vilago.sh",
      "${path.root}/scripts/02-ufw.sh",
      "${path.root}/scripts/90-cleanup.sh",
      "${path.root}/scripts/99-img-check.sh",
    ]
  }
}
