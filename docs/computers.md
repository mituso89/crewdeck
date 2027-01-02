# Your other computers

You can connect crewdeck to your other computers that run crewdeck, for example a Mac mini that stays on while your laptop is closed.
Each computer keeps its own crewdeck, with its own assistant, projects, sign-ins and keys.

A connected computer shows whether it can be reached, its crewdeck version, its agents, its free disk space and what is missing there.
Its tasks and cards appear in this window too; see [One window for all your computers](one-window.md).
This computer can also keep a copy of its crewdeck, and go on with its work when it breaks; see [Live copy and take over](live-copy.md).

## What you need

- The other computer runs Linux or macOS and lets you sign in with SSH.
- Your SSH key signs you in there without a question. crewdeck never asks for a password.
- crewdeck is installed there and running, as the desktop app or as `crewdeck-cli run`.
- crewdeck there [lets your other computers in](#let-your-other-computers-in). This is off until you turn it on.
- Both computers can reach each other, for example in your home network or with the Tailscale app on both.

This computer needs the `ssh` program. Linux, macOS and Windows normally bring it.

On a Mac, start crewdeck on that Mac's own desktop, not through SSH.
Claude Code keeps its sign-in in the macOS keychain, which an SSH session usually cannot open.

## Let your other computers in

Do this on the computer that you want to reach.

In the desktop app, open Settings > Computers and turn on `Let my other computers in`.
On a computer without a desktop, start `crewdeck-cli run`, then use a second terminal:

```sh
crewdeck-cli let-computers-in on
crewdeck-cli let-computers-in off
crewdeck-cli let-computers-in
```

Without a value, the command only shows the setting.

Anyone who can sign in to this computer over SSH as you can then use this crewdeck from another computer.
They can do what you can do here: send messages, answer cards, merge, and change settings.
So turn it on only when you trust every key that can sign in to your account on this computer.

While it is off, a request from another computer is refused with a sentence that says how to turn it on.
Turning it off works at once, also for a computer that is already connected; that computer shows it within half a minute.

In the desktop app, the switch also lets `crewdeck-cli` on the same computer control the open app.
`crewdeck-cli run` always takes commands from `crewdeck-cli` on the same computer, with the switch on or off.

## Add a computer

1. Open Settings > Computers.
2. Under `Add a computer`, type the address you use with `ssh`, such as `mac-mini` or `me@192.168.1.20`.
   crewdeck suggests the names in your SSH settings (`~/.ssh/config` and the files it includes).
   It does not search the network.
3. Press `Add`.

crewdeck connects, asks the other crewdeck about itself, and then keeps the computer in the list.
If something is wrong, it says what, and nothing is kept.

`Check again` asks once more right away.
`Remove` closes the connection, takes the computer out of the list and deletes [what it last showed here](one-window.md#what-is-kept-on-this-computer), the messages that still wait for it and its [live copy](live-copy.md).
The tasks, projects and settings on that computer stay as they are.
When this computer kept a live copy of it and cannot reach it at that moment, crewdeck there does not hear that the copy is gone; see [Before it has heard from this computer](live-copy.md#before-it-has-heard-from-this-computer).

## How crewdeck connects

crewdeck uses the `ssh` program of this computer with your own SSH settings.
Names, keys, users, ports and hops through another computer (`ProxyJump`) work as they do in a terminal.

It keeps one connection open for each computer while the app is open, and starts `crewdeck-cli connect` at the other end.
That command talks to the crewdeck that is already running there and ends with the connection.
crewdeck opens nothing to the network, on either computer.

When a connection is lost, crewdeck says so and connects again by itself, first after 5 seconds and then at least once a minute.
It notices a computer that vanished without a word after about 15 seconds.

crewdeck looks for `crewdeck-cli` on the `PATH` of the other computer, then inside `crewdeck.app` in `/Applications` or in `~/Applications`, and then in `/usr/local/bin`.
Text that the login shell there prints first does no harm.

### An address that looks public

Do not open the SSH port of a computer to the internet for crewdeck: use your home network, or a private network such as Tailscale.
crewdeck cannot stop you from using a public address, so it shows a warning.
The warning is on the row of the computer, whether it is connected or not, and next to the problem when a computer could not be added.

For this it asks `ssh` which address your settings lead to, and looks up names.
It does not check a `ProxyJump` computer on the way.
[Using crewdeck over a private network](private-network.md#warning-an-address-that-looks-public) lists the addresses that count as private, and says what to do about any other one.
A name that also has a private address gives no warning, because many home computers have a public IPv6 address too.
When the lookup fails or takes longer than 5 seconds, there is no warning.
No warning is no proof: a router can still forward a port from the internet to a private address.

## When it does not connect

| What crewdeck says | What to do |
|---|---|
| It does not know the host key | Run the `ssh` command it shows in a terminal. Compare the fingerprint, and answer yes only if it is right. Then press `Add` or `Check again`. |
| The host key is not the one this computer knows | The computer may have been set up again, or someone may be in between. Run the command to see the details, and remove the old key only when you know why it changed. |
| It refused the sign-in | Run the command. If it asks for a password, add your key there with `ssh-copy-id`. If it asks for the passphrase of your key, load the key with `ssh-add`. If it says that there were too many authentication failures, name the one key for that computer in your SSH settings with `IdentityFile` and `IdentitiesOnly yes`. |
| It cannot be reached | Check that the computer is on, and that your network or Tailscale is connected. |
| `crewdeck-cli` was not found there | Install crewdeck there; see [Headless CLI](install.md#headless-cli). |
| crewdeck is not running there | Start the crewdeck app or `crewdeck-cli run` there. |
| crewdeck there does not let other computers in | Turn on [`Let my other computers in`](#let-your-other-computers-in) there. |
| Remote access is turned off, here or there | An administrator of that computer decided this, or its policy cannot be read; see [Turning remote access off for an organization](remote-access.md). |
| The two versions cannot talk to each other | Update crewdeck on the computer it names; see [Versions and updates](#versions-and-updates). |

After a problem with a host key or a sign-in, or when the `ssh` program is missing on this computer, crewdeck does not try again until you press `Check again`.

## Versions and updates

Both sides compare one number, the version of the connection, before they send anything else.
It changes only when two crewdecks could misunderstand each other, so most updates do not need the same version on all computers.

When the numbers do not fit, crewdeck does not connect, and the row of the computer names the one to update.
That is always the computer with the older crewdeck.

| What is older | What you do |
|---|---|
| crewdeck on this computer | Update it in Settings > General; see [Updating crewdeck](guide.md#updating-crewdeck). |
| The desktop app there, as an AppImage or a macOS app | Press `Update there`. |
| The desktop app there, from the Debian package | Run the command that the row shows in a terminal there, then stop crewdeck there and start it again. |
| Only `crewdeck-cli` there | Run the command that the row shows in a terminal there. |

The same is shown under `Add a computer` when a computer could not be added for this reason.

`Update there` uses [the updater of the app](guide.md#updating-crewdeck) on that computer, with the same checks as a press there.
The app there downloads its newest release, closes and opens again, and this computer then connects by itself.
Crewmates there stop with it and go on after the restart.
When that release is newer than crewdeck here, the row can then name this computer as the one to update.
When the connection is lost before the install starts, the row says so, and the update may still go on there.
Nothing is ever updated without a press.

The command downloads the version that runs on this computer from crewdeck's releases on GitHub and puts it in the place of the old one.
It fits how crewdeck was installed there: the Linux download with only the CLI, the Debian package, or the macOS app in one of the two Applications folders.
When crewdeck runs there as [a service](no-screen.md) on its default data folder, the command also starts it again; otherwise the row tells you to do it.
This computer writes the command itself and takes no text for it from the other computer.

- crewdeck there must be running and must [let your other computers in](#let-your-other-computers-in), also for an update.
- A `crewdeck-cli` that you took out of an AppImage is a file of its own, which `Update there` does not replace.
  When the app there is up to date and only that file is older, the row names `crewdeck-cli` on that computer and shows the command for it; the app does not have to be started again.
  When crewdeck on this computer is older than that app too, update this computer first; the row shows the command after that.
- After you put a new `crewdeck-cli` in place, the old crewdeck goes on until it is started again.
  When the two have different versions of the connection, this computer does not connect to them, and the row says what to do.
- For any other kind of install, and for a crewdeck from before version 0.7, install the newer version there by hand; see [Install](install.md).

### Data from a newer crewdeck

crewdeck's data can be opened by the version that wrote it or a newer one, never by an older one.
This is also true for a copy of the data on another computer.
An older crewdeck opens nothing and changes nothing: the desktop app says so in its window and offers the update, and `crewdeck-cli` says so in one line.

## Security

Whoever can sign in to a computer by SSH as you can control crewdeck there, and crewdeck can run programs as you.
Protect that SSH sign-in as you protect the computer.

- crewdeck lets no other computer in until you [turn that on](#let-your-other-computers-in) there.
  Until then it answers no question from another computer, also when the SSH sign-in works.
- crewdeck never accepts an unknown or changed host key, also when your SSH settings say `StrictHostKeyChecking no` or `accept-new`, `VerifyHostKeyDNS yes` or `NoHostAuthenticationForLocalhost yes`, and also for a `ProxyJump` computer on the way.
  A `ProxyCommand` of your own that starts another `ssh` follows your own settings.
- SSH agent forwarding, X11 forwarding and port forwarding stay off for this connection, also when your SSH settings turn them on.
- A computer that connects can ask for a [copy](live-copy.md) of the whole database, and can say that it took over the work, which stops crewdeck there.
- The computer that connects only sends its own questions and requests and reads the answers.
  It never carries out a request from the other side, and it closes the connection when the other side sends something it did not ask for.
- crewmates and the assistant are not allowed to run `crewdeck-cli connect`.
- The crewdeck that answers listens only on its own computer, on a random port.
- Every request needs a random token, and crewdeck makes a new one each time it starts to listen.
  It is in the file `cli-control.json` in crewdeck's data folder, which on Linux and macOS only your account can read.
- A program that the assistant or a crewmate started is refused, also when it has the token.
  crewdeck looks at which program opened the connection and at the programs that started it.
- Each request has its own number and is carried out once.
  When a connection breaks and the same request is sent again, crewdeck does not do it twice: it answers that it was already done and sends what is true now.
  When crewdeck stopped in the middle of a request, it never starts that request again by itself: it says that the request was not finished, so that you can look first.

You can give crewdeck a key of its own that can do nothing else.
Put this in front of the key in `~/.ssh/authorized_keys` on the other computer, with the full path of `crewdeck-cli` there:

```text
restrict,command="/usr/bin/crewdeck-cli connect" ssh-ed25519 ...
```

## When a crewmate uses SSH

A shell command that a crewmate runs on this computer can use your SSH sign-in, so it can reach your other computers as you.
crewdeck has its own rule for `ssh`, `scp`, `sftp` and `rsync` over SSH, for the computers in Settings > Computers and for every other computer:

- The permission card starts with a warning that the command can control that computer as you.
- You can only allow it once. Such a command can never be remembered.
- A command that plainly runs `crewdeck` or `crewdeck-cli` on the other computer is refused without a card, and the crewmate is told why once.
  Give such orders yourself.

This is best effort, like the other rules for shell commands.
crewdeck reads the command, not what it starts: SSH inside a script, a `make` target or another program gives no warning, and neither does `git` over SSH.
A command that starts crewdeck on the other computer in a way crewdeck does not recognise, for example through a pipe, text sent to `ssh` in a here-document or a here-string, a variable or a script there, gets the card with the warning instead of the refusal.
So read every card before you allow it.

## Limits

- This was tested on Linux only, with an SSH server on the same computer, also through a hop, and with scripted agents.
  It was not tried by hand between two real computers, on macOS, on Windows, or over Tailscale.
- `Update there` was tried on Linux only.
  It was not tried with the macOS app, and the commands for macOS and the Debian package were not run.
- A computer that runs Windows without WSL cannot be added.
- `crewdeck-cli` cannot add a computer; use the desktop app.
- For Claude and Codex, crewdeck shows whether the programs they need are installed, but not whether you are signed in, because that check starts an agent.
  `Show sign-ins` does that check; see [Sign-ins on another computer](runs-on.md#sign-ins-on-another-computer).
- crewdeck cannot always see who started a program, for example when that program ran through a service, a container or another user account, or when its parent has already ended.
  It then answers the request, because it cannot tell it apart from yours.
  A crewmate still has to ask you before it runs a command outside its usual ones; see [Permission cards](guide.md#permission-cards).
- The check for programs of crewmates was tried by hand on Linux only; on macOS and Windows only the automated tests ran.
