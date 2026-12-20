# R2 Linux packaging verification

Date: 2026-12-20.
Machine: Linux x86_64 on WSL2.
The build and run were headless.
The run used a fresh temporary data folder and pointed both agent launch hooks at `/usr/bin/false`, so no real agent session was started.

## Build

The bundle build was run with two Cargo build jobs:

```sh
CARGO_BUILD_JOBS=2 node ui/node_modules/@tauri-apps/cli/tauri.js build --ci --no-sign --target x86_64-unknown-linux-gnu --bundles appimage deb --config crates/crewdeck-app/tauri.sidecar.conf.json
```

The important output was:

```text
$ cargo build --locked --release --package crewdeck-cli --target x86_64-unknown-linux-gnu
    Finished `release` profile [optimized] target(s) in 0.38s
prepared target/release/crewdeck-cli-x86_64-unknown-linux-gnu
    Finished `release` profile [optimized] target(s) in 6m 27s
       Built application at: /home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/crewdeck
        Info Patching /home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/crewdeck with bundle type information: appimage
    Bundling crewdeck_0.1.0_amd64.AppImage (/home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/bundle/appimage/crewdeck_0.1.0_amd64.AppImage)
        Info Patching /home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/crewdeck with bundle type information: deb
    Bundling crewdeck_0.1.0_amd64.deb (/home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/bundle/deb/crewdeck_0.1.0_amd64.deb)
    Finished 2 bundles at:
        /home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/bundle/appimage/crewdeck_0.1.0_amd64.AppImage (93.19 MiB)
        /home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/bundle/deb/crewdeck_0.1.0_amd64.deb (20.38 MiB)
```

The artifact names show that the version came from the workspace Cargo version, `0.1.0`.

## Artifact inventory

```sh
ls -lh target/x86_64-unknown-linux-gnu/release/bundle/appimage/crewdeck_0.1.0_amd64.AppImage target/x86_64-unknown-linux-gnu/release/bundle/deb/crewdeck_0.1.0_amd64.deb
sha256sum target/x86_64-unknown-linux-gnu/release/bundle/appimage/crewdeck_0.1.0_amd64.AppImage target/x86_64-unknown-linux-gnu/release/bundle/deb/crewdeck_0.1.0_amd64.deb
```

Output:

```text
-rwxr-xr-x 1 mitu mitu 94M Dec 20 08:30 target/x86_64-unknown-linux-gnu/release/bundle/appimage/crewdeck_0.1.0_amd64.AppImage
-rw-r--r-- 1 mitu mitu 21M Dec 20 08:30 target/x86_64-unknown-linux-gnu/release/bundle/deb/crewdeck_0.1.0_amd64.deb
41819059f4bf2475e02832c7090cb688487e4ddf6a21a77ff7555dd4e7a37d89  target/x86_64-unknown-linux-gnu/release/bundle/appimage/crewdeck_0.1.0_amd64.AppImage
771400bb40b387460afe76a1b87e49e0234c39672759fa27287a13fc572b8e48  target/x86_64-unknown-linux-gnu/release/bundle/deb/crewdeck_0.1.0_amd64.deb
```

## Debian package inspection

```sh
dpkg-deb --info target/x86_64-unknown-linux-gnu/release/bundle/deb/crewdeck_0.1.0_amd64.deb
dpkg-deb --contents target/x86_64-unknown-linux-gnu/release/bundle/deb/crewdeck_0.1.0_amd64.deb | grep -E 'crewdeck($|-cli$)|crewdeck\.desktop|icons'
```

Output:

```text
 new Debian package, version 2.0.
 size 21372310 bytes: control archive=564 bytes.
     278 bytes,     9 lines      control
     517 bytes,     7 lines      md5sums
 Package: crewdeck
 Version: 0.1.0
 Architecture: amd64
 Installed-Size: 66638
 Maintainer: crewdeck
 Priority: optional
 Depends: libwebkit2gtk-4.1-0, libgtk-3-0
 Description: Desktop AI studio
  crewdeck is a desktop AI studio with one first mate coordinating a crew of coding agents.

-rwxr-xr-x 0/0        38260656 2026-12-20 08:30 usr/bin/crewdeck
-rwxr-xr-x 0/0        29694688 2026-12-20 08:30 usr/bin/crewdeck-cli
drwxr-xr-x 0/0               0 2026-12-20 08:30 usr/share/icons
drwxr-xr-x 0/0               0 2026-12-20 08:30 usr/share/icons/hicolor
drwxr-xr-x 0/0               0 2026-12-20 08:30 usr/share/icons/hicolor/128x128
drwxr-xr-x 0/0               0 2026-12-20 08:30 usr/share/icons/hicolor/128x128/apps
-rw-r--r-- 0/0            6851 2026-12-20 08:30 usr/share/icons/hicolor/128x128/apps/crewdeck.png
drwxr-xr-x 0/0               0 2026-12-20 08:30 usr/share/icons/hicolor/32x32
drwxr-xr-x 0/0               0 2026-12-20 08:30 usr/share/icons/hicolor/32x32/apps
-rw-r--r-- 0/0            1140 2026-12-20 08:30 usr/share/icons/hicolor/32x32/apps/crewdeck.png
drwxr-xr-x 0/0               0 2026-12-20 08:30 usr/share/icons/hicolor/256x256@2
drwxr-xr-x 0/0               0 2026-12-20 08:30 usr/share/icons/hicolor/256x256@2/apps
-rw-r--r-- 0/0           14470 2026-12-20 08:30 usr/share/icons/hicolor/256x256@2/apps/crewdeck.png
-rw-r--r-- 0/0             164 2026-12-20 08:30 usr/share/applications/crewdeck.desktop
drwxr-xr-x 0/0               0 2026-12-20 08:30 usr/lib/crewdeck
```

The package was also extracted into a temporary root with `dpkg-deb -x`.
Both executables were present in `usr/bin`, and the extracted CLI printed:

```text
crewdeck-cli 0.1.0
```

## AppImage contents

The AppImage was extracted in a temporary folder with:

```sh
( cd /home/mitu/work/firstmate/data/crewdeck-r2-packaging/linux-check/appimage && /home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/bundle/appimage/crewdeck_0.1.0_amd64.AppImage --appimage-extract )
```

The relevant files were:

```text
-rwxr-xr-x 1 mitu mitu 38297105 Dec 20 08:29 squashfs-root/usr/bin/crewdeck
-rwxr-xr-x 1 mitu mitu 29707385 Dec 20 08:29 squashfs-root/usr/bin/crewdeck-cli
```

The extracted CLI printed:

```text
crewdeck-cli 0.1.0
```

## Headless AppImage start and stop

The AppImage was run under `xvfb-run` with the real AppImage file, not the extracted copy:

```sh
timeout 25s xvfb-run -a -s "-screen 0 1440x900x24" env -u WAYLAND_DISPLAY GDK_BACKEND=x11 CREWDECK_FIRST_MATE_COMMAND='["/usr/bin/false"]' CREWDECK_CREW_COMMAND='["/usr/bin/false"]' /home/mitu/work/firstmate/data/crewdeck-r2-packaging/linux-check/run-appimage-headless.sh /home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/bundle/appimage/crewdeck_0.1.0_amd64.AppImage /home/mitu/work/firstmate/data/crewdeck-r2-packaging/linux-check/data /home/mitu/work/firstmate/data/crewdeck-r2-packaging/linux-check/run
```

The helper started the AppImage in the background, remembered its PID, waited eight seconds, confirmed that exact PID was still alive, sent SIGTERM to that PID, and waited for it.
Its output was:

```text
appimage_pid=433901
alive_after_8s=yes
stopped_by_pid=433901
stop_exit=143
```

The AppImage wrote no stdout.
Its stderr contained only the headless graphics warnings:

```text
libEGL warning: DRI3 error: Could not get DRI3 device
libEGL warning: Ensure your X server supports DRI3 to get accelerated rendering
```

After the stop, `kill -0 433901` failed and the check printed `appimage pid exited`.
The temporary data folder contained `core.lock`, `crewdeck.db`, the SQLite WAL files, and `first-mate-state/devin-config.json`, showing that startup reached the store and first-mate setup path.

## Platform bundling config

After the first explicit-format build, the sidecar was restaged and the bundle step was run again without a `--bundles` list:

```sh
node scripts/build-cli-sidecar.mjs --target x86_64-unknown-linux-gnu
CARGO_BUILD_JOBS=2 node ui/node_modules/@tauri-apps/cli/tauri.js bundle --ci --no-sign --target x86_64-unknown-linux-gnu --config crates/crewdeck-app/tauri.sidecar.conf.json
```

This proved that `tauri.linux.conf.json` alone selected the two Linux formats.
The output was:

```text
prepared target/release/crewdeck-cli-x86_64-unknown-linux-gnu
        Info Patching /home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/crewdeck with bundle type information: appimage
    Bundling crewdeck_0.1.0_amd64.AppImage (/home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/bundle/appimage/crewdeck_0.1.0_amd64.AppImage)
        Info Patching /home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/crewdeck with bundle type information: deb
    Bundling crewdeck_0.1.0_amd64.deb (/home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/bundle/deb/crewdeck_0.1.0_amd64.deb)
    Finished 2 bundles at:
        /home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/bundle/appimage/crewdeck_0.1.0_amd64.AppImage (93.19 MiB)
        /home/mitu/.treehouse/crewdeck-b75324/2/crewdeck/target/x86_64-unknown-linux-gnu/release/bundle/deb/crewdeck_0.1.0_amd64.deb (20.38 MiB)
```

## Cleanup

The extracted temporary root, extracted AppImage tree, temporary data folder, helper script, `.deb`, and `.AppImage` outputs were deleted after the checks.
The compiled Cargo cache was left in place for the normal test run; it is ignored build output in the disposable worktree.
