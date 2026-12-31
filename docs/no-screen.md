# A computer with no screen

crewdeck can run on a computer that nobody sits at, such as a Linux server or a Mac mini in a cupboard.
It runs the same assistant and crewmates as the desktop app, without a window.
One command starts it now and after each restart:

```sh
crewdeck-cli service on
```

You then talk to it with the other `crewdeck-cli` commands, for example over SSH; see [Using crewdeck over a private network](private-network.md).

## What you need

- `crewdeck-cli` on that computer.
  Linux has a [small download with only the CLI](install.md#linux-without-a-desktop), for x64 and ARM64.
  On macOS it is inside the app: `/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli`.
- Git and an agent, as in [the install guide](install.md#other-software-needed), signed in on that computer.
- On Linux, systemd.
  All common server and desktop distributions have it.

On Windows without WSL, `service` does not work; use the desktop app.

## The three commands

| Command | What it does |
|---|---|
| `crewdeck-cli service on` | Starts crewdeck now, and again after each restart of the computer |
| `crewdeck-cli service off` | Stops crewdeck and no longer starts it |
| `crewdeck-cli service status` | Says whether it is on, whether it is running, and what is missing |

There is one service for each user of the computer.
It uses the normal data folder of that user; `--data-dir` before `service on` chooses another one.
Only one crewdeck can use a data folder at a time, so close the desktop app or stop `crewdeck-cli run` before `service on`.
While the service is on, the desktop app on that computer shows a notice instead of your tasks.

If `service on` replaces an earlier service and the new crewdeck does not start or does not answer within 60 seconds, the earlier service comes back.
If there was no earlier service, a new crewdeck that starts but does not answer stays installed but stopped.
When the new crewdeck started but did not answer, `service on` prints its last lines, when it can read them, and how to read its full log.
After you fix the cause, run `service on` again.

If crewdeck crashes, the service starts it again after about 30 seconds.
`service off`, a restart and a shutdown stop crewdeck in the normal way; see [What happens after a crash](guide.md#what-happens-after-a-crash) for what goes on afterwards.

The service starts the `crewdeck-cli` that you used for `service on`, so keep that file where it is.
After you replace it with a newer version, or move it, run `service off` and then `service on`.
Both stop running crewmates for a moment, and they go on afterwards.

## Linux

The service is a systemd service of your own user, `crewdeck.service`.
It needs no administrator rights, with one exception.

Without that exception, Linux starts the service only when you sign in, and stops it when you sign out.
An SSH connection counts as signing in, so crewdeck would stop soon after you close it.
`service on` therefore prints the one line that an administrator must run once:

```sh
sudo loginctl enable-linger <your user name>
```

crewdeck never runs it for you.
Afterwards crewdeck starts with the computer, before anyone signs in, and `service status` says `it starts without a login`.
To undo it, run `sudo loginctl disable-linger <your user name>`.

To read what crewdeck printed:

```sh
journalctl --user -u crewdeck.service
```

If `service on` says that systemd does not run services for your user, sign in as that user directly, for example with SSH.
After `su` or `sudo -u`, systemd does not answer.

## macOS

The service is a start item of your desktop login, in `~/Library/LaunchAgents`.
It belongs to the desktop login because agents such as Claude Code keep their sign-in in the keychain, and the keychain opens with that login.

**After a restart, a Mac needs someone to sign in on its desktop before crewdeck starts.**
With FileVault on, the disk must be unlocked first as well.
You can sign in on its own screen or with Screen Sharing.
A lock screen afterwards does no harm: crewdeck goes on.

If you run `service on` over SSH while nobody is signed in on the desktop, crewdeck says so and starts at the next sign-in.
macOS can tell you that a new item runs in the background.
Leave it switched on in System Settings > General > Login Items.

What crewdeck printed is in `~/Library/Logs/crewdeck-cli.log`.

## WSL

Inside WSL, the service works as on Linux, including the line for the administrator.
WSL needs systemd for it; [Microsoft explains how to switch it on](https://learn.microsoft.com/en-us/windows/wsl/systemd).

**Windows stops WSL when nothing uses it, and a service does not count as use.**
[Microsoft says so](https://learn.microsoft.com/en-us/windows/wsl/systemd), and crewdeck cannot change it.
Windows also does not start WSL by itself after a restart.
So keep one small program running in WSL, started by Windows:

1. In Windows, press Windows+R, type `shell:startup` and press Enter.
   The folder of programs that start when you sign in opens.
2. In that folder, create a shortcut with this target, and use the name that `wsl --list` shows for your Linux:

   ```text
   wsl.exe -d Ubuntu --exec sleep infinity
   ```

3. In the properties of the shortcut, set `Run` to `Minimized`.
4. Open the shortcut once now.

WSL stays on as long as that window is open, and starts again when you sign in to Windows.
So a Windows computer also needs a sign-in after a restart.

Newer versions of WSL have a setting that stops the shutdown without a window.
Put this in the file `.wslconfig` in your Windows user folder, then run `wsl --shutdown` once:

```ini
[general]
instanceIdleTimeout=-1
```

[Microsoft lists it](https://learn.microsoft.com/en-us/windows/wsl/wsl-config) with the other settings.
WSL must still be started once after each restart, so keep the shortcut too.

Windows itself must not go to sleep either: set `Sleep` to `Never` in its power settings, because crewdeck cannot keep Windows awake from inside WSL.

## Keeping the computer awake

As in the desktop app, crewdeck stops the computer from going to sleep by itself while a crewmate works and the computer is plugged in; see [Keeping the computer awake](guide.md#keeping-the-computer-awake).

On Linux without a login, crewdeck can hold off only the automatic sleep of systemd.
The sign-in screen of a Linux desktop can have a sleep timer of its own, which crewdeck cannot stop there.
A computer that should always be reachable must not sleep between tasks either.
An administrator switches sleep off for good with:

```sh
sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target
```

On a Mac, use System Settings > Energy, and switch on `Prevent automatic sleeping when the display is off`.

## Good to know

- **Agents.** The service does not read your shell's settings, but crewdeck looks up agent programs as described in [the user guide](guide.md#how-crewdeck-finds-agent-programs).
  Other variables from your shell files, such as a proxy, are not there.
  On Linux, add them with `systemctl --user edit crewdeck.service`.
  Then run `service off` and `service on`, because a running crewdeck does not see the change.
  Your variables stay, because `service off` keeps the file that they are in.
- **Git over SSH.** A key with a passphrase needs an SSH agent, and the service has none.
  Use a key that Git can use without asking, or HTTPS.
- **Saved keys.** A Linux server often has no key store.
  Tokens for code hosts, service keys and hook addresses are then only in memory, so you add them again after each restart; see [When the key store does not work](service-keys.md#when-the-key-store-does-not-work).

## What was tested

- Linux: Ubuntu 24.04 on x64 in a container with systemd, with scripted agents: on, off, status, sign-out, a restart without a login, a crash, and the lock against sleep.
- macOS and Linux: an automatic test switches the service on and off for each change to crewdeck.
- Not tested: a restart of a real Mac, the keychain, and the WSL keep-alive.
