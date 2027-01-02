# Using crewdeck over a private network

You can use the crewdeck on one computer from another one, for example the one on a Mac mini from your laptop.
All it needs is an SSH address that works.

## crewdeck opens no port

crewdeck does not listen on your network, and it opens nothing to the internet.
It has two small servers for its own programs.
Both listen only on `127.0.0.1`, which other computers cannot reach, and both ask for a random key that changes with each start.

You can check it on the computer where crewdeck runs.
Every line must show `127.0.0.1`:

```sh
ss -ltnp | grep crewdeck
```

On macOS, use `lsof -nP -iTCP -sTCP:LISTEN | grep crewdeck`.

This is about crewdeck itself.
A crewmate can start a program that opens a port, such as a test server of your project.

## All you need is SSH

If this works without a question, you are ready:

```sh
ssh mac-mini
```

crewdeck adds no sign-in, no pairing and no key of its own.
Commands for the crewdeck on the other computer go through the same connection:

```sh
ssh mac-mini /Applications/crewdeck.app/Contents/MacOS/crewdeck-cli tasks
```

On Linux, the command is usually just `crewdeck-cli`.
To keep crewdeck running there, see [A computer with no screen](no-screen.md).

**Whoever can sign in there over SSH as you can control your crewdeck, and so run programs as you.**
Protect that sign-in: use SSH keys, and remove the key of a computer that you no longer use from `~/.ssh/authorized_keys`.

## Which network to use

- **At home or in the office:** the normal network is enough.
  Use the name or the address of the computer.
- **Away from home:** use a private network such as Tailscale, WireGuard or a company VPN.
  With Tailscale, install its normal app on both computers, sign in, and use the Tailscale name or address in SSH.

Tailscale is not built into crewdeck, and crewdeck does not know whether you use it.
It only sees an SSH address.

## Warning: an address that looks public

Do not open the SSH port of your computer to the internet for crewdeck.
Strangers try such ports all day, and one weak password would give them your crewdeck, your code and your sign-ins.

To see the address behind a name in your SSH settings:

```sh
ssh -G mac-mini | grep -E '^(hostname|proxyjump) '
```

If `hostname` shows a name, look up its address: `getent hosts <name>` on Linux, `dscacheutil -q host -a name <name>` on macOS.
If there is a `proxyjump` line, check that computer too.

An address in this table is private:

| Address | Where it comes from |
|---|---|
| `10.…`, `192.168.…`, and `172.16.…` to `172.31.…` | Home and company networks, VPNs |
| `100.64.…` to `100.127.…` | Tailscale; some internet providers use it too |
| `169.254.…`, `fe80:…` | A direct cable between two computers |
| `fc…` and `fd…` with colons, such as `fd12:3456::1` | Private IPv6 networks, Tailscale |
| `127.…`, `::1` | This computer |

**Any other address looks public.**
Then stop and check before you use it:

- If you forwarded a port in your router, remove that rule and use a private network instead.
- If it is a rented server, allow SSH only from your private network, or at least only with keys.

A private address alone is no proof: a router can still forward a port from the internet to it.
crewdeck cannot see that, and it cannot stop you from using a public address.
For a computer in Settings > Computers, crewdeck checks the address that you typed for you, but not a `ProxyJump` computer on the way; see [Your other computers](computers.md#an-address-that-looks-public).

## What was tested

- That crewdeck listens only on `127.0.0.1`: on Linux, with the service on.
- Commands over SSH: on Linux, over a connection from a computer to itself.
- Not tested: Tailscale, WireGuard, a company VPN, and SSH to a Mac.
