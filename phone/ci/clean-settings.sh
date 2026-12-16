#!/usr/bin/env bash
# Alaya phone: our clean settings, applied over adb.
# Each line removes one quiet "phone home" or points it to a neutral server.
# Later these become built-in defaults in the system image.
set -euo pipefail
put() { echo "  setting $1 $2 = $3"; adb shell settings put "$1" "$2" "$3"; }

echo "Applying Alaya's clean settings..."
# "Am I online?" check: normally asks Google servers every time a network connects.
put global captive_portal_mode 0
put global captive_portal_detection_enabled 0
# Clock: the neutral, volunteer-run NTP Pool instead of time.android.com.
put global ntp_server pool.ntp.org
# Location helpers that ask servers for help finding the phone.
put global assisted_gps_enabled 0
# Background Wi-Fi and Bluetooth scanning when those are switched off.
put global wifi_scan_always_enabled 0
put global ble_scan_always_enabled 0
# Network time zone lookups.
put global auto_time_zone 0
echo "Clean settings applied."
