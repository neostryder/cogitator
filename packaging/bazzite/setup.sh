#!/bin/bash
# Stage 0 for a Bazzite (Fedora Atomic) machine that joins a Cogitator fleet.
# Adds a key-only admin account and turns on SSH. Existing accounts and their passwords are left alone.
# Runs from the desktop (sudo LAN=YOUR_LAN_CIDR bash setup.sh) or from the GRUB rescue shell (init=/bin/bash).
# Everything after this (engines, models, the service) is installed over SSH by the account this creates.

set -u
export PATH=/usr/sbin:/usr/bin:/sbin:/bin

ACCOUNT=${ACCOUNT:-cogitator}
HERE=$(cd "$(dirname "$0")" && pwd)
KEY_FILE=$HERE/$ACCOUNT.pub
STATE=/var/lib/cogitator
STAMP=$(date +%Y%m%d-%H%M%S)

say() { printf '%s\n' "$*"; }
fail() {
    printf 'STOP: %s\n' "$*" >&2
    exit 1
}

# mount_fstab <mount point named in /etc/fstab> <where to mount it now>
mount_fstab() {
    local src type opts
    read -r src type opts < <(awk -v t="$1" '$1 !~ /^#/ && $2 == t { print $1, $3, $4; exit }' /etc/fstab)
    [ -n "${src:-}" ] || return 1
    mount -t "$type" -o "$opts" "$src" "$2"
}

[ -n "${LAN:-}" ] || fail "set LAN to the local IPv4 subnet in CIDR notation"
[ "$(id -u)" -eq 0 ] || fail "run as root: sudo bash $0"
grep -q '^ssh-ed25519 ' "$KEY_FILE" 2>/dev/null || fail "the public key file $KEY_FILE is missing or is not an ed25519 key"
[ -e /usr/lib/systemd/system/sshd.service ] || fail "sshd is not installed on this system"

# PID 1 is bash in the GRUB rescue shell, so systemctl and the firewall daemon are not available there.
RESCUE=0
[ "$(cat /proc/1/comm 2>/dev/null)" = systemd ] || RESCUE=1
[ "${FORCE_RESCUE:-0}" = 1 ] && RESCUE=1

if [ "$RESCUE" = 1 ]; then
    say "Rescue shell: loading the SELinux policy and making the disk writable."
    mountpoint -q /sys/fs/selinux 2>/dev/null || mount -t selinuxfs selinuxfs /sys/fs/selinux 2>/dev/null
    if [ -x /sbin/load_policy ]; then /sbin/load_policy || say "warning: the SELinux policy did not load"; fi
    for m in / /sysroot /etc; do
        if mountpoint -q "$m" 2>/dev/null; then mount -o remount,rw "$m" 2>/dev/null; fi
    done
    # With init=/bin/bash nothing but the root is mounted. /var and the home folders can be their own subvolumes (Bazzite's installer does this), so mount them the way /etc/fstab says.
    if ! mountpoint -q /var 2>/dev/null; then
        mount_fstab /var /var || fail "could not mount /var from /etc/fstab"
        say "Mounted /var from /etc/fstab."
    fi
    if ! mountpoint -q /var/home 2>/dev/null && awk '$1 !~ /^#/ && $2 == "/home" { found = 1 } END { exit !found }' /etc/fstab; then
        mount_fstab /home /var/home || fail "could not mount the home subvolume on /var/home"
        say "Mounted the home subvolume on /var/home."
    fi
fi

for d in /etc /var; do
    probe=$(mktemp -p "$d" .cogitator-probe.XXXXXX 2>/dev/null) || fail "$d is not writable"
    rm -f "$probe"
done

# Keep copies of the account files so any mistake can be undone by copying them back.
mkdir -p "$STATE"
chmod 700 "$STATE"
BACKUP=$STATE/backup-$STAMP
mkdir -p "$BACKUP"
for f in passwd shadow group gshadow subuid subgid; do
    [ -e "/etc/$f" ] && cp -a "/etc/$f" "$BACKUP/"
done
USERS_BEFORE=$(wc -l </etc/passwd)
say "Backup of the account files: $BACKUP"

if id "$ACCOUNT" >/dev/null 2>&1; then
    say "Account $ACCOUNT already exists; reusing it."
else
    useradd -m -s /bin/bash -c "Cogitator service account" "$ACCOUNT" || fail "useradd failed"
fi
# '*' is not a valid hash, so password logins can never work, yet key logins are not blocked as they are for a '!' lock.
usermod -p '*' "$ACCOUNT" || fail "could not disable password logins for $ACCOUNT"

HOME_DIR=$(readlink -f "$(getent passwd "$ACCOUNT" | cut -d: -f6)")
[ -n "$HOME_DIR" ] || fail "no home directory recorded for $ACCOUNT"
[ -d "$HOME_DIR" ] || { mkdir -p "$HOME_DIR" && chown "$ACCOUNT:$ACCOUNT" "$HOME_DIR" && chmod 700 "$HOME_DIR"; } || fail "could not create $HOME_DIR"

# Fedora Atomic keeps system groups under /usr/lib; copy wheel into /etc/group so a membership change has somewhere to land.
if grep -q '^wheel:' /usr/lib/group 2>/dev/null && ! grep -q '^wheel:' /etc/group; then
    grep '^wheel:' /usr/lib/group >>/etc/group
    grep -q '^wheel:' /etc/gshadow || echo 'wheel:!::' >>/etc/gshadow
fi
usermod -aG wheel "$ACCOUNT" || say "note: could not add $ACCOUNT to wheel; the sudoers rule below still grants sudo"

install -d -m 750 /etc/sudoers.d
RULE=/etc/sudoers.d/90-$ACCOUNT
printf '%s ALL=(ALL) NOPASSWD:ALL\n' "$ACCOUNT" >"$RULE.new"
chmod 0440 "$RULE.new"
visudo -cf "$RULE.new" >/dev/null || { rm -f "$RULE.new"; fail "the sudoers rule did not validate"; }
mv "$RULE.new" "$RULE"

install -d -m 700 -o "$ACCOUNT" -g "$ACCOUNT" "$HOME_DIR/.ssh"
install -m 600 -o "$ACCOUNT" -g "$ACCOUNT" "$KEY_FILE" "$HOME_DIR/.ssh/authorized_keys"

# SSH is for the service account only, by key. An SSH server that was already on keeps its user list.
install -d -m 755 /etc/ssh/sshd_config.d
DROPIN=/etc/ssh/sshd_config.d/10-cogitator.conf
LIMIT_USERS=1
if [ "$RESCUE" = 0 ] && [ ! -e "$DROPIN" ] && systemctl is-enabled --quiet sshd 2>/dev/null; then
    say "sshd was already enabled; leaving its user list alone."
    LIMIT_USERS=0
fi
{
    echo "# Cogitator stage 0: key logins only."
    [ "$LIMIT_USERS" = 1 ] && echo "AllowUsers $ACCOUNT"
    echo "PasswordAuthentication no"
    echo "KbdInteractiveAuthentication no"
    echo "PermitRootLogin no"
} >"$DROPIN"
chmod 644 "$DROPIN"

# Keep the account off the login screens (SDDM on KDE images, GDM on GNOME images).
install -d -m 755 /etc/sddm.conf.d
printf '[Users]\nHideUsers=%s\n' "$ACCOUNT" >/etc/sddm.conf.d/90-cogitator-hide.conf
install -d -m 775 /var/lib/AccountsService/users
printf '[User]\nSystemAccount=true\n' >"/var/lib/AccountsService/users/$ACCOUNT"
chmod 600 "/var/lib/AccountsService/users/$ACCOUNT"

# The first normal boot opens the firewall for SSH from the LAN and relabels what was written here.
{
    echo '#!/bin/bash'
    echo '# Written by the Cogitator stage 0 script; runs once at the first normal boot, then disables its own unit.'
    echo 'export PATH=/usr/sbin:/usr/bin:/sbin:/bin'
    printf 'LAN=%q\n' "$LAN"
    printf 'HOME_DIR=%q\n' "$HOME_DIR"
    cat <<'EOF'
if systemctl is-active --quiet firewalld; then
    zone=$(firewall-cmd --get-default-zone)
    firewall-cmd --permanent --zone="$zone" --add-rich-rule="rule family=\"ipv4\" source address=\"$LAN\" service name=\"ssh\" accept"
    firewall-cmd --reload
fi
restorecon -RF /etc/ssh /etc/sudoers.d /etc/sddm.conf.d /var/lib/AccountsService /var/lib/cogitator "$HOME_DIR" 2>/dev/null
systemctl disable cogitator-firstboot.service
EOF
} >"$STATE/firstboot.sh"
chmod 700 "$STATE/firstboot.sh"

cat >/etc/systemd/system/cogitator-firstboot.service <<'EOF'
[Unit]
Description=Cogitator stage 0 finish (firewall rule and relabel)
After=firewalld.service
ConditionPathExists=/var/lib/cogitator/firstboot.sh

[Service]
Type=oneshot
ExecStart=/bin/bash /var/lib/cogitator/firstboot.sh

[Install]
WantedBy=multi-user.target
EOF

install -d /etc/systemd/system/multi-user.target.wants
ln -sf /etc/systemd/system/cogitator-firstboot.service /etc/systemd/system/multi-user.target.wants/cogitator-firstboot.service
ln -sf /usr/lib/systemd/system/sshd.service /etc/systemd/system/multi-user.target.wants/sshd.service

# Files written here carry no SELinux label when this runs from the rescue shell; an unlabeled /etc/shadow blocks every login.
restorecon -F /etc/passwd /etc/shadow /etc/group /etc/gshadow /etc/subuid /etc/subgid 2>/dev/null
restorecon -RF /etc/ssh /etc/sudoers.d /etc/sddm.conf.d /etc/systemd/system/cogitator-firstboot.service \
    /etc/systemd/system/multi-user.target.wants /var/lib/AccountsService /var/lib/cogitator "$HOME_DIR" 2>/dev/null

if [ "$RESCUE" = 0 ]; then
    systemctl daemon-reload
    systemctl enable --now sshd || fail "sshd would not start"
    systemctl start cogitator-firstboot.service || say "note: the finish step did not run; it will run at the next boot"
fi

say ""
say "Checks:"
id "$ACCOUNT"
say "accounts before: $USERS_BEFORE, after: $(wc -l </etc/passwd)"
ls -Z /etc/passwd /etc/shadow "$RULE" "$HOME_DIR/.ssh/authorized_keys" 2>/dev/null
LABELS=$(ls -Z /etc/shadow /etc/passwd 2>/dev/null)
case $LABELS in
*unlabeled*) fail "an account file has no SELinux label; run: restorecon -v /etc/passwd /etc/shadow /etc/group /etc/gshadow" ;;
esac
[ -L /etc/systemd/system/multi-user.target.wants/sshd.service ] || [ "$RESCUE" = 0 ] || fail "sshd is not set to start at boot"
say ""
say "DONE. $ACCOUNT can log in over SSH with the key from $KEY_FILE."
[ "$RESCUE" = 1 ] && say "Next: type  sync  then  /sbin/reboot -ff"
exit 0
