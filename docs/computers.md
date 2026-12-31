# Your other computers

You can connect crewdeck to your other computers that run crewdeck, for example a Mac mini that stays on while your laptop is closed.
Each computer keeps its own crewdeck, with its own assistant, projects, sign-ins and keys.

For now, crewdeck on every other computer refuses the connection, so you cannot add one yet.
The switch that lets your other computers in comes with the next update.

A connected computer shows whether it can be reached, its crewdeck version, its agents, its free disk space and what is missing there.
You cannot see its tasks or send it work from here yet.

## What you need

- The other computer runs Linux or macOS and lets you sign in with SSH.
- Your SSH key signs you in there without a question. crewdeck never asks for a password.
- crewdeck is installed there, and `crewdeck-cli run` is running there. The desktop app cannot answer other computers yet.
- crewdeck there lets your other computers in.
  This is off, and nothing can switch it on yet: the switch comes with the next update.
- Both computers can reach each other, for example in your home network or with the Tailscale app on both.

This computer needs the `ssh` program. Linux, macOS and Windows normally bring it.

On a Mac, start `crewdeck-cli run` in a terminal on that Mac's own desktop, not through SSH.
Claude Code keeps its sign-in in the macOS keychain, which an SSH session usually cannot open.

## Add a computer

1. Open Settings > Computers.
2. Under `Add a computer`, type the address you use with `ssh`, such as `mac-mini` or `me@192.168.1.20`.
   crewdeck suggests the names in your SSH settings (`~/.ssh/config` and the files it includes).
   It does not search the network.
3. Press `Add`.

crewdeck connects, asks the other crewdeck about itself, and then keeps the computer in the list.
If something is wrong, it says what, and nothing is kept.

`Check again` asks once more right away.
`Remove` closes the connection and takes the computer out of the list; nothing changes on that computer.

## How crewdeck connects

crewdeck uses the `ssh` program of this computer with your own SSH settings.
Names, keys, users, ports and hops through another computer (`ProxyJump`) work as they do in a terminal.

It keeps one connection open for each computer while the app is open, and starts `crewdeck-cli connect` at the other end.
That command talks to the crewdeck that is already running there and ends with the connection.
crewdeck opens no network port, on either computer.

When a connection is lost, crewdeck says so and connects again by itself, first after 5 seconds and then at least once a minute.
It notices a computer that vanished without a word after about 15 seconds.

crewdeck looks for `crewdeck-cli` on the `PATH` of the other computer and then inside `crewdeck.app` in `/Applications` or in `~/Applications`.

### An address that looks public

Do not open the SSH port of a computer to the internet for crewdeck: use your home network, or a private network such as Tailscale.
crewdeck cannot stop you from using a public address, so it shows a warning.
The warning is on the row of the computer, whether it is connected or not, and next to the problem when a computer could not be added.

For this it asks `ssh` which address your settings lead to, and looks up names.
It does not check a `ProxyJump` computer on the way.
Private are `10.x`, `192.168.x`, `172.16.x` to `172.31.x`, `100.64.x` to `100.127.x` (Tailscale), `169.254.x`, `127.x`, and IPv6 addresses that start with `fc`, `fd` or `fe80`, and `::1`.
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
| crewdeck is not running there | Start `crewdeck-cli run` there. |
| crewdeck there does not let other computers in | Wait for the next update: it brings the switch. Until then every other computer is refused. |
| The app is open there | Close the app there and start `crewdeck-cli run`. |
| The two versions cannot talk to each other | Update crewdeck on the computer it names. |

After a problem with a host key or a sign-in, or when the `ssh` program is missing on this computer, crewdeck does not try again until you press `Check again`.

## Security

Whoever can sign in to a computer by SSH as you can control crewdeck there, and crewdeck can run programs as you.
Protect that SSH sign-in as you protect the computer.

- crewdeck lets no other computer in until you switch that on there, and this version has no switch for it.
  Until then it answers no question from another computer, also when the SSH sign-in works.
- crewdeck never accepts an unknown or changed host key, also when your SSH settings say `StrictHostKeyChecking no` or `accept-new`, `VerifyHostKeyDNS yes` or `NoHostAuthenticationForLocalhost yes`, and also for a `ProxyJump` computer on the way.
  A `ProxyCommand` of your own that starts another `ssh` follows your own settings.
- SSH agent forwarding, X11 forwarding and port forwarding stay off for this connection, also when your SSH settings turn them on.
- The computer that connects only asks questions.
  It never carries out a request from the other side, and it closes the connection when the other side sends something it did not ask for.
- crewmates and the assistant are not allowed to run `crewdeck-cli connect`.

You can give crewdeck a key of its own that can do nothing else.
Put this in front of the key in `~/.ssh/authorized_keys` on the other computer, with the full path of `crewdeck-cli` there:

```text
restrict,command="/usr/bin/crewdeck-cli connect" ssh-ed25519 ...
```

## Limits

- No other computer can be added yet, because crewdeck lets none in until the next update brings the switch.
- This was tested on Linux only, with an SSH server on the same computer, also through a hop, and with scripted agents.
  It was not tried by hand between two real computers, on macOS, on Windows, or over Tailscale.
- A computer that runs Windows without WSL cannot be added.
- `crewdeck-cli` cannot add a computer; use the desktop app.
- For Claude and Codex, crewdeck shows whether the programs they need are installed, but not whether you are signed in, because that check starts an agent.
