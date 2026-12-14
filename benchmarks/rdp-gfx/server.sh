#!/bin/sh
# Inside the benchmark container (debian:trixie, xrdp 0.10.1 + xorgxrdp from Debian): installs xrdp, a throwaway
# self-signed certificate, one user per connection (BENCH_USERS, password BENCH_PW, both from run.sh), the
# benchmark session as the window manager, then runs sesman and xrdp. Loopback only: the container shares the
# runner's network and xrdp listens on 127.0.0.1.
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends xrdp xorgxrdp xterm xfonts-base ffmpeg openssl procps >/dev/null
dpkg-query -W xrdp xorgxrdp ffmpeg

# A fresh self-signed certificate (the client pins it on first use, as a user would).
rm -f /etc/xrdp/cert.pem /etc/xrdp/key.pem
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=jettyterm-rdp-bench \
  -keyout /etc/xrdp/key.pem -out /etc/xrdp/cert.pem 2>/dev/null
chmod 644 /etc/xrdp/cert.pem
chmod 640 /etc/xrdp/key.pem
if id xrdp >/dev/null 2>&1; then chgrp xrdp /etc/xrdp/key.pem; fi

# Loopback only, and the session is the benchmark workload (no desktop environment, no window manager).
sed -i '0,/^port=.*/s//port=tcp:\/\/127.0.0.1:3389/' /etc/xrdp/xrdp.ini
grep -n '^port=' /etc/xrdp/xrdp.ini
printf '#!/bin/sh\nexec /bin/sh /bench/session.sh\n' > /etc/xrdp/startwm.sh
chmod 755 /etc/xrdp/startwm.sh

for u in $(echo "$BENCH_USERS" | tr ',' ' '); do
  useradd -m -s /bin/sh "$u"
  echo "$u:$BENCH_PW" | chpasswd
done
unset BENCH_PW

mkdir -p /tmp/.X11-unix /run/xrdp/sockdir
chmod 1777 /tmp/.X11-unix
chmod 3777 /run/xrdp/sockdir
if id xrdp >/dev/null 2>&1; then chown xrdp:xrdp /run/xrdp; fi

xrdp-sesman
echo "xrdp starting"
exec xrdp --nodaemon
