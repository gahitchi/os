# Alaya on phones: the clean Android route

Alaya's phone version starts as a clean Android, with no bloatware and no trackers. Alaya's look and ideas are added on top, and over time it grows into Alaya. The PC version of Alaya is built from scratch in the rest of this repository.

## What's decided

- **The route:** clean Android is Alaya's phone route. First our own layer, then Alaya's ideas inside the phone, then one system with the PC.
- **The base:** LineageOS. It runs on the most phones, has no Google by default and has an official emulator build.
- **Google:** none built in. A free stand-in (microG) will be an optional switch, off until the person turns it on.
- **Testing:** the Android emulator, on GitHub CI. Later, one disposable phone bought only for this. Never a phone someone uses every day.

## What's here so far

`ci/audit.sh` and the `phone` workflow form the **phone-home audit**. CI starts a plain Android with no Google in the emulator. It switches off the emulator's pretend Wi-Fi (the recording only sees mobile data), restarts, and records every server the phone tries to reach while it starts up and sits idle. Then it switches on our clean settings (`ci/clean-settings.sh`), restarts the phone, and records the same thing again. The run's summary lists:

- which system apps are installed, and whether any Google parts are among them;
- every server the phone contacted before our settings, and every one after.

The goal is an "after" list that is empty or names only servers the person chose.

Until we change Android's insides, this runs on Android's own no-Google emulator system. A full LineageOS build needs a much bigger machine than CI's free one. The settings and the audit carry over to LineageOS unchanged.
