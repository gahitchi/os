#!/usr/bin/env bash
# Alaya phone: turn the recorded traffic into a plain report (runs after the emulator stops).
set -euo pipefail
PCAP=$1; OUT=${OUT:-phone-audit}
BEFORE=$(cat "$OUT/marker-before.txt"); SET=$(cat "$OUT/marker-settings.txt"); AFTER=$(cat "$OUT/marker-after.txt")

# Every DNS question the phone asked: "<time> <name>".
tcpdump -tt -n -r "$PCAP" 'udp port 53' 2>/dev/null \
  | awk '{ for (i=1;i<=NF;i++) if ($i ~ /^(A|AAAA|HTTPS|SVCB)\?$/) { n=$(i+1); sub(/\.$/,"",n); print int($1), n; break } }' \
  > "$OUT/dns.txt" || true
# Direct connections to addresses (TCP connection starts), in case a name was skipped.
tcpdump -tt -n -r "$PCAP" 'tcp[tcpflags] & tcp-syn != 0 and tcp[tcpflags] & tcp-ack == 0' 2>/dev/null \
  | awk '{ split($5,a,"."); print int($1), a[1]"."a[2]"."a[3]"."a[4]":"a[5] }' | sed 's/:$//' \
  > "$OUT/connections.txt" || true

# How much was recorded, and when, to tell "the phone was quiet" from "the recording stopped".
tcpdump -tt -n -r "$PCAP" 2>/dev/null | awk '{print int($1)}' > "$OUT/packet-times.txt" || true
PACKETS=$(wc -l < "$OUT/packet-times.txt")
PACKETS_AFTER=$(awk -v a="$AFTER" '$1 >= a' "$OUT/packet-times.txt" | wc -l)
LAST=$(tail -n1 "$OUT/packet-times.txt")
echo "Recorded packets: $PACKETS in all, $PACKETS_AFTER after the restart; last at $LAST (restart marker $AFTER)."

# Every place the phone sent UDP to after the restart (clock, DNS and others), for the record.
tcpdump -tt -n -r "$PCAP" udp 2>/dev/null | awk -v a="$AFTER" 'int($1) >= a { print $5 }' | sed 's/:$//' | sort | uniq -c | sort -rn > "$OUT/after-udp.txt" || true
echo "UDP destinations after the restart:"; cat "$OUT/after-udp.txt"
echo "DNS questions after the restart:"; awk -v a="$AFTER" '$1 >= a' "$OUT/dns.txt"

awk -v b="$BEFORE" -v s="$SET" '$1 >= b && $1 < s {print $2}' "$OUT/dns.txt" | sort -u > "$OUT/before.txt"
CANARY=pool.ntp.org  # the clock server we chose; the audit asks for it on purpose
awk -v a="$AFTER" '$1 >= a {print $2}' "$OUT/dns.txt" | sort -u > "$OUT/after-all.txt"
grep -qx "$CANARY" "$OUT/after-all.txt" && CANARY_SEEN=yes || CANARY_SEEN=no
grep -vx "$CANARY" "$OUT/after-all.txt" > "$OUT/after.txt" || true
awk -v a="$AFTER" '$1 >= a {print $2}' "$OUT/connections.txt" | sort -u > "$OUT/after-connections.txt"

{
  echo "## Alaya phone: phone-home audit"
  echo
  echo "$(cat "$OUT/version.txt"), plain no-Google emulator system."
  echo
  echo "- System apps installed: **$(wc -l < "$OUT/system-apps.txt")**"
  echo "- Google parts among them: **$(wc -l < "$OUT/google-apps.txt")** $(paste -sd, "$OUT/google-apps.txt")"
  echo "- Servers looked up **before** our settings: **$(wc -l < "$OUT/before.txt")**"
  echo "- Servers looked up **after** our settings (not counting the clock server we chose): **$(wc -l < "$OUT/after.txt")**"
  echo "- Connections opened after our settings: **$(wc -l < "$OUT/after-connections.txt")**"
  echo "- Packets recorded: **$PACKETS** in all, **$PACKETS_AFTER** after the restart"
  echo "- Our clock server used, so the recorder still works after the restart: **$CANARY_SEEN**"
  echo
  echo "### Before"; echo; sed 's/^/- /' "$OUT/before.txt"; echo
  echo "### After"; echo; sed 's/^/- /' "$OUT/after.txt"; echo
  echo "### Connections after"; echo; sed 's/^/- /' "$OUT/after-connections.txt"; echo
} > "$OUT/report.md"
cat "$OUT/report.md"

fail=0
if [ "$CANARY_SEEN" != yes ]; then echo "FAIL: the phone's lookup of our clock server (pool.ntp.org) was not recorded, so the 'after' list can't be trusted." >&2; fail=1; fi
if [ -s "$OUT/google-apps.txt" ]; then echo "FAIL: Google parts are installed: $(paste -sd, "$OUT/google-apps.txt")" >&2; fail=1; fi
exit $fail
