#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Build the `ios` artifact's ios.tar from an upstream iDroid release APK.

The fork's workflow does not have access to the upstream repository's Xcode 27
runner cache (and that runner can queue past the job limit). The guest-side
binaries and Metal bundles are unchanged by the NativeMetal host work, so take
the exact artifacts shipped in a matching upstream release and restore the
build/ layout that scripts/build-apk.sh expects. Nothing of the Android side is
taken from the release: that is all built here from this checkout.
"""

import io
import os
import sys
import tarfile
import urllib.request
import zipfile

DEFAULT_TAG = "v0.15.1"

# APK asset directory -> build/ directory (mirrors scripts/build-apk.sh).
DIR_MAP = {
    "assets/camera/": "build/camera/",
    "assets/airplay/": "build/guest-airplay/",
    "assets/audio/": "build/guest-audio/",
    "assets/audio-mac/": "build/guest-audio-mac/",
    "assets/gamepad/": "build/guest-gamepad/",
    "assets/hooks-ios/": "build/guest-hooks/ios/",
    "assets/hooks-tvos/": "build/guest-hooks/tvos/",
    "assets/native-clock-phone/": "build/guest-stopwatch/native-clock-phone/",
    "assets/native-clock-watch/": "build/guest-stopwatch/native-clock-watch/",
    "assets/gpu/": "build/gpu/bundle/",
    "assets/gpu-watch/": "build/gpu/bundle-watch/",
    "assets/gpu-mac/": "build/gpu/bundle-mac/",
    "assets/share/": "build/guest-installer/share/",
}

# APK asset file -> build/ file, where build-apk.sh renames or moves it.
FILE_MAP = {
    "assets/daemons/idroid-daemon": "build/guest-daemon/idroid-daemon",
    "assets/daemons-tv/idroid-daemon": "build/guest-daemon/idroid-daemon-tvos",
    "assets/daemons/idroid-camera-zoom.dylib": "build/camera/idroid-camera-zoom.dylib",
    "assets/daemons/idroid-map-snapshot.dylib": "build/guest-installer/idroid-map-snapshot.dylib",
    "assets/daemons/idroid-sensors.dylib": "build/guest-installer/idroid-sensors.dylib",
    "assets/daemons/idroid-airdrop.dylib": "build/guest-installer/idroid-airdrop.dylib",
    "assets/daemons/idroid-status-bar.dylib": "build/guest-installer/idroid-status-bar.dylib",
    "assets/daemons-mac/idroid-dns": "build/guest-dns/idroid-dns-mac",
    "assets/daemons-mac/idroid-mac-input": "build/guest-installer/idroid-mac-input",
    "assets/daemons-mac/idroid-location": "build/guest-location/idroid-location-mac",
}


def mapped_dest(name):
    if name in FILE_MAP:
        return FILE_MAP[name]
    for src, dst in DIR_MAP.items():
        if name.startswith(src):
            return dst + name[len(src):]
    return None


def main():
    src = sys.argv[1] if len(sys.argv) > 1 else DEFAULT_TAG
    out = sys.argv[2] if len(sys.argv) > 2 else "build/ios/ios.tar"

    if src.startswith("http://") or src.startswith("https://"):
        print(f"fetch-ios-artifacts: downloading {src}", flush=True)
        with urllib.request.urlopen(src, timeout=300) as r:
            data = r.read()
    elif src.startswith("v"):
        url = f"https://github.com/tiann/iDroid/releases/download/{src}/iDroid-{src}.apk"
        print(f"fetch-ios-artifacts: downloading {url}", flush=True)
        with urllib.request.urlopen(url, timeout=300) as r:
            data = r.read()
    else:
        with open(src, "rb") as f:
            data = f.read()

    os.makedirs(os.path.dirname(out) or ".", exist_ok=True)
    entries = []
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        for info in z.infolist():
            if info.is_dir():
                continue
            dest = mapped_dest(info.filename)
            if dest is None:
                continue
            # The workflow extracts ios.tar with `tar -xf ... -C build`, so the
            # archive's entries are relative to build/, not to the repo root.
            entries.append((dest.removeprefix("build/"), z.read(info.filename)))

    # Sanity check: any file scripts/build-apk.sh requires must be present.
    required = [
        "build/gpu/bundle/reims-graphics.bundle/Info.plist",
        "build/gpu/bundle-watch/reims-graphics.bundle/Info.plist",
        "build/gpu/bundle-mac/reims-graphics.bundle/Contents/Info.plist",
        "build/camera/ISP.mediacapture",
        "build/camera/idroid-camera-zoom.dylib",
        "build/guest-airplay/H264H7.videoencoder",
        "build/guest-audio/iDroidAudio.driver/iDroidAudio",
        "build/guest-audio-mac/iDroidAudio.driver/Contents/MacOS/iDroidAudio",
        "build/guest-gamepad/GamepadOutput.plugin/GamepadOutput",
        "build/guest-daemon/idroid-daemon",
        "build/guest-daemon/idroid-daemon-tvos",
        "build/guest-installer/idroid-map-snapshot.dylib",
        "build/guest-installer/idroid-sensors.dylib",
        "build/guest-installer/idroid-airdrop.dylib",
        "build/guest-installer/idroid-status-bar.dylib",
        "build/guest-installer/idroid-mac-input",
        "build/guest-installer/share/Payload/Install.app/Install",
        "build/guest-hooks/ios/launchdhook-idroid.dylib",
        "build/guest-hooks/ios/SystemHook-idroid.dylib",
        "build/guest-hooks/tvos/launchdhook-idroid.dylib",
        "build/guest-hooks/tvos/SystemHook-idroid.dylib",
        "build/guest-stopwatch/native-clock-phone/idroid-stopwatch.dylib",
        "build/guest-stopwatch/native-clock-watch/idroid-stopwatch.dylib",
        "build/guest-dns/idroid-dns-mac",
        "build/guest-location/idroid-location-mac",
    ]
    names = {d for d, _ in entries}
    missing = [r for r in required if r.removeprefix("build/") not in names]
    if missing:
        raise SystemExit("fetch-ios-artifacts: missing from release APK: " + ", ".join(missing))

    with tarfile.open(out, "w") as tar:
        for dest, content in sorted(entries):
            ti = tarfile.TarInfo(dest)
            ti.size = len(content)
            ti.mode = 0o755 if dest.endswith((".dylib", ".driver", ".plugin", ".bundle")) else 0o644
            # Mach-O executables inside bundles/plugins/drivers keep their mode too.
            if "/Contents/MacOS/" in dest or dest.endswith(("idroid-daemon", "idroid-daemon-tvos", "idroid-dns-mac")):
                ti.mode = 0o755
            tar.addfile(ti, io.BytesIO(content))
    print(f"fetch-ios-artifacts: wrote {out} ({len(entries)} files, {os.path.getsize(out)} bytes)")


if __name__ == "__main__":
    main()
