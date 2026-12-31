# Install

crewdeck is packaged for Linux, macOS, and Windows.
The packages are not signed with an Apple or Windows developer certificate for now.
Only install a package you downloaded from a release or workflow run you trust.

## Download a release

Download the installer for your platform from the [latest release](https://github.com/mituso89/crewdeck/releases/latest):

| Platform | File |
| --- | --- |
| Linux, Debian or Ubuntu | `crewdeck_<version>_amd64.deb` |
| Linux, other distributions | `crewdeck_<version>_amd64.AppImage` |
| Linux without a desktop, x64 | `crewdeck-cli_<version>_linux_x64.tar.gz` |
| Linux without a desktop, ARM64 | `crewdeck-cli_<version>_linux_arm64.tar.gz` |
| macOS, Apple silicon and Intel | `crewdeck_<version>_universal.dmg` |
| Windows | `crewdeck_<version>_x64-setup.exe` |

Each release also has a `SHA256SUMS` file.
To check a download, put it in the same folder as `SHA256SUMS` and run the command for your platform:

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

On macOS, use `shasum -a 256 --check --ignore-missing SHA256SUMS`.
On Windows PowerShell, run `Get-FileHash .\crewdeck_<version>_x64-setup.exe` and compare the hash with the line for that file in `SHA256SUMS`.

The [v0.5.0 release notes](releases/v0.5.0.md) describe what is new in this release.

## Update an installed version

The AppImage, the Windows installer and the macOS app can update themselves from Settings > General, after you press the button.
The Debian package cannot: download the new `.deb` and install it with `apt` as below.
[The user guide](guide.md#updating-crewdeck) has the details, including the step from v0.2.0.

A release also has `latest.json` and `crewdeck_<version>_universal.app.tar.gz`.
The app reads them when it updates; you do not need to download them.

## Download a development build

Builds between releases come from the [Bundles workflow](https://github.com/mituso89/crewdeck/actions/workflows/bundles.yml).
Open the newest run with a green check mark and scroll to its Artifacts section:

- Linux: `crewdeck-linux-x86_64`
- Linux without a desktop: `crewdeck-cli-linux_x64` or `crewdeck-cli-linux_arm64`
- macOS: `crewdeck-macos-universal`
- Windows: `crewdeck-windows-x86_64`

GitHub artifact downloads require a signed-in GitHub account with access to the repository.
Workflow artifacts download as zip files, so unzip the artifact first to reach the installer or AppImage.
If no artifact is available, build the packages locally with the instructions at the end of this page.

## Other software needed

crewdeck uses the system `git` command when it adds a project, creates task worktrees, reviews work, and lands or discards it.
Install Git and make sure this command works in a terminal:

```sh
git --version
```

On Debian or Ubuntu, install it with `sudo apt install git`.
An older Git can miss what some features need; see [Landing several tasks together](guide.md#landing-several-tasks-together) and [Moving a task to another computer](guide.md#moving-a-task-to-another-computer) in the user guide for the versions.
On macOS, running `git --version` offers to install Apple's command line developer tools when Git is missing.
On Windows, install [Git for Windows](https://git-scm.com/download/win); the default installer choices make `git` available to other programs.
Open a new terminal after installing Git before checking the command.

crewdeck also needs an agent for the assistant: the [Devin CLI](https://docs.devin.ai/cli) or [Claude Code](https://code.claude.com/docs).
One of them is enough.
You can install it before or after installing crewdeck.
The sign-in steps are in [the user guide](guide.md#signing-in-the-assistants-agent).

An assistant or reviewer on Claude, and projects that use Claude or Codex builder crewmates, also need [Node.js](https://nodejs.org/en/download), because crewdeck starts both agents through `npx`.
Check it with `npx --version`, and sign in to the agent as described in [the user guide](guide.md#claude-and-codex).

Projects that finish with a pull request on GitHub or share cards also need the GitHub CLI; a project on GitLab or Azure DevOps needs an access token instead; see [Pull request](guide.md#pull-request) and [Sharing a card as a link](guide.md#sharing-a-card-as-a-link) in the user guide.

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

### Linux without a desktop

For a server, there is a small download with only `crewdeck-cli`.
It needs no desktop libraries, only the basic system libraries of the distributions above.
There is one for x64 and one for ARM64.

Unpack it and put the program in a folder on your `PATH`, for example:

```sh
tar -xzf crewdeck-cli_<version>_linux_x64.tar.gz
sudo install crewdeck-cli_<version>_linux_x64/crewdeck-cli /usr/local/bin/
crewdeck-cli --version
```

Then read [A computer with no screen](no-screen.md) to start crewdeck now and after each restart.
To update it, repeat these steps with the new download, then run `crewdeck-cli service off` and `crewdeck-cli service on`.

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
On Linux it also needs `squashfs-tools` (`sudo apt install squashfs-tools`), because the last step repairs the start script inside the AppImage.
To select a Rust target or the universal macOS target, pass it after `--`:

```sh
npm run bundle -- --target universal-apple-darwin
```

Direct `tauri build` and `tauri bundle` invocations are not supported package builds, because they leave out the sidecar and the AppImage repair.

## Headless CLI

Every desktop package carries the matching `crewdeck-cli` binary.
On Linux you can also install [the CLI alone](#linux-without-a-desktop).
Where it is depends on the package.

### Debian package

The `.deb` installs `crewdeck-cli` on `PATH` as `/usr/bin/crewdeck-cli`.
Use the command name directly:

```sh
crewdeck-cli --help
```

### AppImage

The AppImage does not put `crewdeck-cli` on `PATH`.
To use it, extract the AppImage once in the folder that contains it:

```sh
./crewdeck_<version>_amd64.AppImage --appimage-extract
./squashfs-root/usr/bin/crewdeck-cli --help
```

Replace `<version>` with the version in the downloaded file name.
Extraction creates the `squashfs-root` folder next to the AppImage.
Use `./squashfs-root/usr/bin/crewdeck-cli` wherever the docs show `crewdeck-cli`.
The leading `./` works while the terminal is in the folder that contains `squashfs-root`.
From another folder, replace the leading `.` with that folder's full path.

### macOS

When the app is in Applications, the CLI is:

```text
/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli
```

Run it with its full path:

```sh
/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli --help
```

If you put the app somewhere other than Applications, replace `/Applications` with that folder.
If `/usr/local/bin` is on your `PATH`, you can optionally link it once:

```sh
sudo ln -s /Applications/crewdeck.app/Contents/MacOS/crewdeck-cli /usr/local/bin/crewdeck-cli
```

After that, use `crewdeck-cli` directly.

### Windows

The default per-user install folder is `%LOCALAPPDATA%\crewdeck`.
The CLI is `%LOCALAPPDATA%\crewdeck\crewdeck-cli.exe`.
In PowerShell, run it with:

```powershell
& "$env:LOCALAPPDATA\crewdeck\crewdeck-cli.exe" --help
```

The initial `&` is PowerShell's command operator.
If you chose a different install folder, use `crewdeck-cli.exe` from that folder instead.

To put the CLI on `PATH` for your Windows account:

1. Open Start and search for `Edit environment variables for your account`.
2. In the user variables list, select `Path` and choose `Edit`.
3. Choose `New` and enter `%LOCALAPPDATA%\crewdeck`.
4. Confirm the dialogs and open a new terminal.

After that, use `crewdeck-cli` directly in the new terminal.

See [the CLI reference](cli.md) for the commands.
