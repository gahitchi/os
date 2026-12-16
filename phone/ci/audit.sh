#!/usr/bin/env bash
# Alaya phone: the phone-home audit (runs inside the emulator job).
# The emulator writes all its network traffic to $PCAP from the moment it starts.
# This script marks the time when our clean settings start, so the report can
# split the traffic into "before" and "after".
set -euo pipefail
OUT=${OUT:-phone-audit}
IDLE=${IDLE:-150}
mkdir -p "$OUT"

wait_boot() {
  echo "Waiting for the phone to finish starting..."
  adb wait-for-device
  for i in $(seq 1 120); do
    if [ "$(adb shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = "1" ]; then
      echo "Phone started (after ${i} checks)."; return 0
    fi
    sleep 5
  done
  echo "The phone did not finish starting in 10 minutes." >&2; return 1
}

idle() {
  echo "Letting the phone sit idle for $IDLE seconds, to see who it contacts..."
  for s in $(seq "$IDLE" -30 1); do echo "  $s seconds left"; sleep $(( s < 30 ? s : 30 )); done
}

wait_boot
echo "Android version: $(adb shell getprop ro.build.version.release | tr -d '\r') (API $(adb shell getprop ro.build.version.sdk | tr -d '\r'))" | tee "$OUT/version.txt"
adb shell pm list packages -s | tr -d '\r' | sed 's/^package://' | sort > "$OUT/system-apps.txt"
echo "System apps installed: $(wc -l < "$OUT/system-apps.txt")"
grep -E '^com\.google\.|^com\.android\.vending$' "$OUT/system-apps.txt" > "$OUT/google-apps.txt" || true
echo "Google parts found: $(wc -l < "$OUT/google-apps.txt")"

# The emulator's recording only sees its mobile-data link, not its pretend Wi-Fi.
# So Wi-Fi is switched off and the phone restarted before anything is measured;
# then every connection goes over the link we can see.
echo "Switching off the emulator's pretend Wi-Fi, so all traffic goes over the recorded link..."
adb shell svc wifi disable || true
adb reboot
sleep 10
wait_boot
date +%s > "$OUT/marker-before.txt"
idle
date +%s > "$OUT/marker-settings.txt"
bash "$(dirname "$0")/clean-settings.sh"
echo "Restarting the phone with the clean settings..."
adb reboot
sleep 10
wait_boot
date +%s > "$OUT/marker-after.txt"
# Proof the recorder still works after the restart, and that our clock setting is used:
# ask the phone to set its clock now. It must look up the server we chose (pool.ntp.org).
sleep 20
echo "Asking the phone to set its clock now (proves the recorder works and our clock server is used)..."
adb shell cmd network_time_update_service force_refresh 2>&1 | head -2 || true
echo "Clock server setting: $(adb shell settings get global ntp_server | tr -d '\r')"
adb shell dumpsys network_time_update_service 2>&1 | grep -iE 'server|ntp|result|uri' | head -15 | tee "$OUT/clock.txt" || true
idle
# Stop the phone gently, so the emulator writes the last recorded traffic to disk
# (it keeps recent traffic in memory and loses it if stopped abruptly).
echo "Stopping the phone so the recording is saved..."
adb emu kill || true
for i in $(seq 1 60); do pgrep -f qemu-system >/dev/null || break; sleep 2; done
pgrep -f qemu-system >/dev/null && echo "The emulator is still running after 2 minutes." || echo "Phone stopped."
echo "Audit run finished."
