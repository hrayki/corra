#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
root=${CORRA_HOST_ROOT:-/var/lib/corra-host}
machines=$root/machines
net=10.77
bridge=corra0
first_id=805306368

die() {
  printf '%s\n' "$1" >&2
  exit 1
}

named() {
  [[ ${1:-} =~ ^[0-9a-f-]{36}$ ]] || die "not a machine: ${1:-}"
}

mem_mb() {
  awk '/^MemTotal:/ { print int($2 / 1024) }' /proc/meminfo
}

lxc() {
  local tool=$1
  shift
  "lxc-$tool" -P "$machines" -n "$name" "$@"
}

state() {
  lxc info -sH 2>/dev/null || echo STOPPED
}

apparmor() {
  [[ $(cat /sys/module/apparmor/parameters/enabled 2>/dev/null) == Y ]] && command -v apparmor_parser >/dev/null
}

selinux() {
  [[ -e /sys/fs/selinux/enforce ]]
}

check() {
  [[ $(id -u) == 0 ]] || die "Run this as root, like: curl ... | sudo sh"
  [[ $(uname -m) == x86_64 ]] || die "Corra needs an x86-64 server; this one is $(uname -m)."
  local major minor
  IFS=.- read -r major minor _ < <(uname -r)
  ((major > 5 || (major == 5 && minor >= 11))) || die "This server's Linux kernel is $(uname -r). Splitting it into machines needs 5.11 or newer, as in Ubuntu 22.04, Debian 12, AlmaLinux 9 and Fedora."
  [[ -f /sys/fs/cgroup/cgroup.controllers ]] || die "This server uses the old cgroup layout (v1). Corra needs cgroup v2."
  [[ -d /run/systemd/system ]] || die "Corra needs a server that runs systemd."
  case "$(systemd-detect-virt --container 2>/dev/null || true)" in
    none | "") ;;
    *) die "This server is itself a container, so its provider controls its kernel and it can't be split. Pair it as one computer instead." ;;
  esac
  unshare --user --map-root-user true 2>/dev/null || unshare --user true 2>/dev/null || die "This server's kernel has user namespaces turned off."
  (($(mem_mb) >= 1800)) || die "This server has $(mem_mb) MB of memory. Corra needs at least 2 GB."
  (($(df -Pm /var/lib | awk 'NR == 2 { print $4 }') >= 10000)) || die "Corra needs at least 10 GB of free disk under /var/lib."
}

packages() {
  command -v lxc-start >/dev/null && command -v nft >/dev/null && command -v curl >/dev/null && [[ -f /usr/share/lxc/config/userns.conf ]] && return 0
  if command -v apt-get >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    local try
    for try in {1..60}; do
      apt-get update -q && break
      ((try < 60)) || die "apt couldn't update its package lists."
      sleep 5
    done
    apt-get -o DPkg::Lock::Timeout=300 install -yq --no-install-recommends lxc uidmap nftables curl ca-certificates tar
  elif command -v dnf >/dev/null; then
    dnf install -y -q lxc nftables curl tar shadow-utils || {
      dnf install -y -q epel-release
      dnf install -y -q lxc nftables curl tar shadow-utils
    }
    [[ -f /usr/share/lxc/config/userns.conf ]] || dnf install -y -q lxc-templates
    ! selinux || dnf install -y -q container-selinux
    dnf install -y -q "kernel-modules-extra-$(uname -r)" || true
  else
    die "Corra knows how to install LXC with apt and dnf. Install lxc and nftables yourself, then run this line again."
  fi
  local version
  version=$(lxc-start --version)
  ((${version%%.*} >= 4)) || die "This server offers LXC $version. Corra needs 4.0 or newer."
}

setup() {
  mkdir -p "$machines"
  chmod 711 "$root" "$machines"
  local file
  for file in /etc/subuid /etc/subgid; do
    touch "$file"
    grep -q "^root:$first_id:" "$file" || echo "root:$first_id:655360000" >>"$file"
  done
  printf '%s\n' overlay fuse tun br_netfilter nf_conntrack ip_tables ip6_tables iptable_nat iptable_filter ip6table_nat ip6table_filter xt_addrtype xt_conntrack xt_MASQUERADE >/etc/modules-load.d/corra.conf
  systemctl restart systemd-modules-load || true
  swap
  network
}

swap() {
  local file=$root/swap size
  if [[ ! -f $file ]]; then
    awk '/^SwapTotal:/ { exit $2 > 0 ? 1 : 0 }' /proc/meminfo || return 0
    [[ $(stat -f -c %T "$root") != btrfs ]] || return 0
    size=$(mem_mb)
    ((size <= 8192)) || size=8192
    (($(df -Pm "$root" | awk 'NR == 2 { print $4 }') > size * 4)) || return 0
    fallocate -l "${size}M" "$file.new"
    chmod 600 "$file.new"
    mkswap "$file.new" >/dev/null
    mv "$file.new" "$file"
  fi
  grep -q "^$file " /proc/swaps || swapon "$file" || true
}

network() {
  [[ -d $machines ]] || return 0
  if [[ ! -d /sys/class/net/$bridge ]]; then
    ip link add "$bridge" type bridge
    ip addr add "$net.0.1/16" dev "$bridge"
  fi
  ip link set "$bridge" up
  sysctl -qw net.ipv4.ip_forward=1
  nft list table ip corra >/dev/null 2>&1 || nft -f - <<EOF
table ip corra {
  chain input {
    type filter hook input priority filter; policy accept;
    iifname "$bridge" ct state established,related accept
    iifname "$bridge" ip protocol icmp accept
    iifname "$bridge" drop
  }
  chain forward {
    type filter hook forward priority filter; policy accept;
    iifname "$bridge" oifname "$bridge" drop
    iifname "$bridge" ip daddr 169.254.0.0/16 drop
  }
  chain postrouting {
    type nat hook postrouting priority srcnat; policy accept;
    ip saddr $net.0.0/16 oifname != "$bridge" masquerade
  }
}
EOF
  if command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
    [[ $(firewall-cmd --get-zone-of-interface="$bridge" 2>/dev/null) == trusted ]] || firewall-cmd -q --zone=trusted --change-interface="$bridge"
  elif [[ $(iptables -w 10 -S FORWARD 2>/dev/null) == *'-P FORWARD DROP'* ]]; then
    iptables -w 10 -C FORWARD -i "$bridge" -j ACCEPT 2>/dev/null || iptables -w 10 -I FORWARD -i "$bridge" -j ACCEPT
    iptables -w 10 -C FORWARD -o "$bridge" -j ACCEPT 2>/dev/null || iptables -w 10 -I FORWARD -o "$bridge" -j ACCEPT
  fi
}

resolvers() {
  local found
  found=$(cat /run/systemd/resolve/resolv.conf /etc/resolv.conf 2>/dev/null | awk '$1 == "nameserver" && $2 !~ /^127\./ && $2 !~ /:/ && !seen[$2]++ && ++n < 4 { print "nameserver " $2 }' || true)
  printf '%s\n' "${found:-nameserver 1.1.1.1}"
}

inside() {
  local at=$1
  shift
  systemd-run -q --wait --pipe --collect -p 'RestrictAddressFamilies=~AF_INET6' -- \
    unshare --mount --pid --fork --kill-child bash -c '
    set -e
    mount --make-rprivate /
    mount -t proc proc "$0/proc"
    mount --rbind /dev "$0/dev"
    mount -t tmpfs tmpfs "$0/run"
    exec chroot "$0" "$@"' "$at" "$@"
}

base() {
  local key=$1 script=$2 at=$root/base-$1 new=$root/base-$1.new url sums file old
  [[ $key =~ ^[0-9a-f]{8,64}$ ]] || die "not a base: $key"
  exec 7>"$root/base.lock"
  flock 7
  [[ ! -d $at ]] || return 0
  rm -rf --one-file-system "$new"
  mkdir -p "$new"
  url=https://cdimage.ubuntu.com/ubuntu-base/releases/24.04/release
  sums=$(curl -fsSL --retry 5 --retry-all-errors "$url/SHA256SUMS" | grep -- '-base-amd64.tar.gz$' | sort -V -k2 | tail -1)
  file=${sums##*[ *]}
  curl -fsSL --retry 5 --retry-all-errors "$url/$file" -o "$root/$file"
  echo "${sums%% *}  $root/$file" | sha256sum -c --quiet - || die "Ubuntu's download didn't match its checksum."
  tar -xpzf "$root/$file" -C "$new" --numeric-owner
  rm "$root/$file"
  rm -f "$new/etc/resolv.conf"
  resolvers >"$new/etc/resolv.conf"
  cp "$script" "$new/root/base.sh"
  inside "$new" bash /root/base.sh </dev/null
  rm "$new/root/base.sh"
  : >"$new/etc/machine-id"
  find "$new" -xdev -type s -delete
  mv "$new" "$at"
  for old in "$root"/base-*; do
    [[ $old == "$at" || $old == *.lock ]] || rm -rf --one-file-system "$old"
  done
}

index() {
  local n
  exec 8>"$root/index.lock"
  flock 8
  for ((n = 2; n < 9000; n++)); do
    grep -qsx "$n" "$machines"/*/index || {
      echo "$n" >"$1/index"
      exec 8>&-
      return 0
    }
  done
  die "this server has no address left for another machine"
}

ids_of() {
  echo $((first_id + $1 * 65536))
}

profile() {
  local own=lxc-corra-$1 version
  version=$(lxc-start --version)
  if ((${version%%.*} >= 6)); then
    printf 'lxc.apparmor.profile = generated\nlxc.apparmor.allow_nesting = 1\n'
    return
  fi
  mkdir -p "/sys/kernel/security/apparmor/policy/namespaces/$own"
  apparmor_parser -r -K <<EOF
#include <tunables/global>
profile "$own" flags=(attach_disconnected,mediate_deleted) {
  capability,
  dbus,
  file,
  mount,
  network,
  pivot_root,
  ptrace,
  remount,
  signal,
  umount,
  unix,
  change_profile -> ":$own:*",
  change_profile -> ":$own:**",
}
EOF
  echo "lxc.apparmor.profile = $own//&:$own:unconfined"
}

forget_profile() {
  local own=lxc-corra-$1 at=/sys/kernel/security/apparmor
  [[ -d $at/policy/namespaces/$own ]] || return 0
  rmdir "$at/policy/namespaces/$own" || true
  printf '%s' "$own" >"$at/.remove" || true
}

configure() {
  local dir=$machines/$name n ids limit
  n=$(cat "$dir/index")
  ids=$(ids_of "$n")
  limit=$(($(mem_mb) - $(mem_mb) / 10))
  ((limit <= $(mem_mb) - 700)) || limit=$(($(mem_mb) - 700))
  {
    cat <<EOF
lxc.include = /usr/share/lxc/config/common.conf
lxc.include = /usr/share/lxc/config/userns.conf
lxc.uts.name = $(cat "$dir/hostname")
lxc.arch = x86_64
lxc.rootfs.path = dir:$dir/rootfs
lxc.idmap = u 0 $ids 65536
lxc.idmap = g 0 $ids 65536
lxc.net.0.type = veth
lxc.net.0.link = $bridge
lxc.net.0.name = eth0
lxc.net.0.flags = up
lxc.net.0.veth.pair = corra$n
lxc.net.0.ipv4.address = $net.$((n / 256)).$((n % 256))/16
lxc.net.0.ipv4.gateway = $net.0.1
lxc.mount.entry = proc dev/.lxc/proc proc create=dir,optional 0 0
lxc.mount.entry = sys dev/.lxc/sys sysfs create=dir,optional 0 0
lxc.mount.entry = /dev/fuse dev/fuse none bind,create=file,optional 0 0
lxc.mount.entry = /dev/net/tun dev/net/tun none bind,create=file,optional 0 0
lxc.cgroup2.memory.max = ${limit}M
lxc.cgroup2.cpu.weight = 50
lxc.cgroup2.pids.max = 32768
EOF
    if apparmor; then
      cat <<EOF
$(profile "$n")
lxc.cap.drop =
lxc.cap.drop = mac_override sys_time sys_module sys_rawio
lxc.mount.entry = /sys/kernel/security sys/kernel/security none bind,create=dir,optional 0 0
EOF
    elif selinux; then
      echo 'lxc.selinux.context = system_u:system_r:spc_t:s0'
    fi
  } >"$dir/config"
}

environment() {
  local at=$machines/$name/rootfs/etc/corra
  mkdir -p "$at"
  (
    umask 077
    cat >"$at/runner.env"
  )
  chown -R --reference="$machines/$name/rootfs" "$at"
}

make() {
  local key=$1 host=$2 new=$machines/$name.new ids
  [[ $host =~ ^[a-zA-Z0-9-]{1,63}$ ]] || die "not a hostname: $host"
  [[ -d $machines/$name ]] && return 0
  [[ -d $root/base-$key ]] || die "the base system isn't ready"
  rm -rf --one-file-system "$new"
  mkdir -p "$new/rootfs"
  chmod 711 "$new"
  index "$new"
  ids=$(ids_of "$(cat "$new/index")")
  chown "$ids:$ids" "$new/rootfs"
  tar -C "$root/base-$key" --numeric-owner --xattrs --xattrs-include='security.capability' -cpf - . |
    lxc-usernsexec -m "b:0:$ids:65536" -- tar -C "$new/rootfs" --numeric-owner --xattrs --xattrs-include='security.capability' -xpf -
  ! selinux || chcon -R -t container_file_t "$new/rootfs"
  echo "$host" | tee "$new/hostname" >"$new/rootfs/etc/hostname"
  printf '127.0.0.1 localhost\n127.0.1.1 %s\n' "$host" >"$new/rootfs/etc/hosts"
  chown "$ids:$ids" "$new/rootfs/etc/hostname" "$new/rootfs/etc/hosts"
  mv "$new" "$machines/$name"
}

start() {
  [[ -d $machines/$name/rootfs ]] || die "gone"
  environment
  case "$(state)" in
    FROZEN)
      lxc unfreeze
      lxc attach -- systemctl start corra-runner </dev/null
      ;;
    RUNNING) lxc attach -- systemctl start corra-runner </dev/null ;;
    *)
      network
      resolvers >"$machines/$name/rootfs/etc/resolv.conf"
      configure
      rm -f "$machines/$name/log"
      systemctl reset-failed "corra-machine-$name" 2>/dev/null || true
      systemd-run -q --collect --unit "corra-machine-$name" -p KillMode=mixed -p Delegate=yes -p TimeoutStopSec=30 \
        -p "ExecStop=$(command -v lxc-stop) -P $machines -n $name -t 20" \
        lxc-start -P "$machines" -n "$name" -F -o "$machines/$name/log" -l WARN
      local try
      for try in {1..150}; do
        [[ $(state) != RUNNING ]] || break
        if ((try == 150)) || ! systemctl is-active -q "corra-machine-$name"; then
          die "the machine didn't start: $(grep ERROR "$machines/$name/log" 2>/dev/null | cut -d' ' -f4- | head -3)"
        fi
        sleep 0.2
      done
      bridge link set dev "corra$(cat "$machines/$name/index")" isolated on
      ;;
  esac
}

pause() {
  [[ -d $machines/$name/rootfs ]] || die "gone"
  [[ $(state) == RUNNING ]] || return 0
  lxc freeze
  local group
  group=/sys/fs/cgroup$(sed -n 's/^0:://p' "/proc/$(lxc info -pH)/cgroup" | sed 's|/init.scope$||')
  if [[ -e $group/memory.reclaim ]]; then
    for _ in 1 2 3; do
      cat "$group/memory.current" >"$group/memory.reclaim" 2>/dev/null || true
    done
  else
    echo 0 >"$group/memory.high"
    echo max >"$group/memory.high"
  fi
}

delete() {
  local dir=$machines/$name
  [[ -d $dir ]] || return 0
  [[ $(state) != FROZEN ]] || lxc unfreeze
  [[ $(state) == STOPPED ]] || lxc stop -k
  rm -rf --one-file-system "$dir.gone"
  forget_profile "$(cat "$dir/index")"
  mv "$dir" "$dir.gone"
  rm -rf --one-file-system "$dir.gone"
}

list() {
  local dir
  for dir in "$machines"/*/; do
    name=$(basename "$dir")
    [[ $name =~ ^[0-9a-f-]{36}$ ]] || continue
    echo "$name $(state)"
  done
}

show() {
  [[ -d $machines/$name/rootfs ]] || die "gone"
  state
}

facts() {
  # shellcheck disable=SC1091
  (. /etc/os-release && echo "os=$PRETTY_NAME")
  echo "cpus=$(nproc)"
  echo "memory_mb=$(mem_mb)"
  df -Pm "$root" | awk 'NR == 2 { print "disk_mb=" $2; print "disk_free_mb=" $4 }'
}

remove() {
  for name in $(list | cut -d' ' -f1); do
    delete
  done
  [[ ! -f $root/swap ]] || swapoff "$root/swap" 2>/dev/null || true
  rm -rf --one-file-system "$root" /etc/modules-load.d/corra.conf
  sed -i "/^root:$first_id:/d" /etc/subuid /etc/subgid
  if command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
    firewall-cmd -q --zone=trusted --remove-interface="$bridge" || true
  fi
  if command -v iptables >/dev/null; then
    iptables -w 10 -D FORWARD -i "$bridge" -j ACCEPT 2>/dev/null || true
    iptables -w 10 -D FORWARD -o "$bridge" -j ACCEPT 2>/dev/null || true
  fi
  nft delete table ip corra 2>/dev/null || true
  ip link del "$bridge" 2>/dev/null || true
}

command=$1
shift
case "$command" in
  check | packages | setup | network | facts | remove) "$command" ;;
  base) base "$@" ;;
  make | start | pause | delete | show)
    name=$1
    named "$name"
    shift
    "$command" "$@"
    ;;
  *) die "unknown command: $command" ;;
esac
