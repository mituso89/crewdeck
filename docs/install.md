# Install

crewdeck is packaged for Linux, macOS, and Windows.
The packages are not signed with a developer certificate for now, because signing keys and release publishing are not set up yet.
Only install a package you downloaded from a workflow run or release source you trust.

There are no numbered releases yet.
Download the artifact for your platform from the latest successful [Bundles workflow run](https://github.com/mituso89/crewdeck/actions/workflows/bundles.yml).
Open the newest run with a green check mark and scroll to its Artifacts section:

- Linux: `crewdeck-linux-x86_64`
- macOS: `crewdeck-macos-universal`
- Windows: `crewdeck-windows-x86_64`

GitHub artifact downloads require a signed-in GitHub account with access to the repository.
Workflow artifacts download as zip files, so unzip the artifact first to reach the installer or AppImage.
If no artifact is available, build the packages locally with the instructions at the end of this page.

## Linux

The packages require Ubuntu 22.04, Debian 12, or a newer distribution with equivalent system libraries.

### Debian package

On Debian, Ubuntu, and derived distributions, install the `.deb` with `apt` so the WebKit and GTK dependencies are resolved:

```sh
sudo apt install ./crewdeck_<version>_amd64.deb
```

Replace `<version>` with the version in the downloaded file name.
The package installs both `crewdeck` and `crewdeck-cli`.

### AppImage

Make the AppImage executable and run it:

```sh
chmod +x ./crewdeck_<version>_amd64.AppImage
./crewdeck_<version>_amd64.AppImage
```

Replace `<version>` with the version in the downloaded file name.
The AppImage format uses FUSE; install your distribution's FUSE package if the system reports that FUSE is missing.

## macOS

Open the universal `.dmg` and drag `crewdeck` into Applications.
The same app runs on Apple silicon and Intel Macs.

The app bundle is sealed with an ad-hoc signature, so macOS does not treat the bundle itself as damaged.
It is not Developer-ID signed or notarized yet, so Gatekeeper can warn that Apple cannot check it for malicious software.
For a build you trust, control-click `crewdeck` in Applications, choose Open, and confirm Open in the dialog.
If macOS only offers to move the app to the Bin or cancel, open System Settings, go to Privacy & Security, and use Open Anyway for crewdeck.
If Open Anyway is not available for a build you trust, remove the download quarantine attribute from the installed app:

```sh
cd /Applications
xattr -dr com.apple.quarantine crewdeck.app
```

## Windows

Run the NSIS installer ending in `-setup.exe`.
The installer can download the Microsoft WebView2 runtime when it is not already present.

The installer is unsigned, so Windows SmartScreen can warn that it is an unrecognized app.
For a build you trust, choose More info and then Run anyway.

## Building packages

The only supported way to build packages locally is the bundle npm script:

```sh
cd ui
npm ci
npm run bundle
```

This builds the package for the host platform and includes the matching `crewdeck-cli` sidecar.
To select a Rust target or the universal macOS target, pass it after `--`:

```sh
npm run bundle -- --target universal-apple-darwin
```

Direct `tauri build` and `tauri bundle` invocations are not supported package builds, because they do not run the complete sidecar packaging path.

## Headless CLI

Every desktop package carries the matching `crewdeck-cli` binary inside the application package.
The `.deb` also installs `crewdeck-cli` on `PATH`; see [the CLI reference](cli.md) for its commands.
