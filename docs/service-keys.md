# Service keys

A service key is a password-like text that another service gives you, for example a personal access token for GitLab or Azure DevOps.
You save it in crewdeck once, and crewdeck uses it itself when it talks to that service for you.
crewdeck never gives a key to the assistant or a crewmate, and it never writes one to a card, a log, a task record or its data folder.

crewdeck uses these keys for the GitLab servers and Azure DevOps organizations in Settings > Code hosts.
Add such a token there, not here: crewdeck then saves the key itself, under the right service and name; see [Code hosts](code-hosts.md).
The addresses and signing keys of your [hooks](hooks.md) are kept in the same place, and crewdeck adds and deletes them together with the hook.

## In the desktop app

Open Settings > Service keys.
To add a key, fill in the service, a name you will recognise and the key, then press `Save`.
The list then shows the service, the name and the date, never the key again.
`Replace` saves a new value under the same name, and `Delete` removes the key after a second press.

## On a computer without a desktop

Start the core with `crewdeck-cli run`, then use a second terminal.

To add a key that is in a file:

```sh
crewdeck-cli service-key add --service "Example" --name work < token.txt
```

To paste a key without showing it, in bash or zsh:

```sh
read -rs KEY
printf %s "$KEY" | crewdeck-cli service-key add --service "Example" --name work
unset KEY
```

After `read -rs KEY`, paste the key and press Enter; nothing appears on the screen.
The key is never an argument of the command, because other programs can see those and the shell remembers them.

To see the saved keys, and to delete one by its id:

```sh
crewdeck-cli service-key list
crewdeck-cli service-key delete <KEY_ID>
```

To change a value, delete the key and add it again under the same name.
The assistant and crewmates are not allowed to use these commands.
They also work with the open desktop app while `Let my other computers in` is on; while it is off, use Settings there instead.
[The CLI reference](cli.md#service-key) has the exact output.

## Rules for a key

- A key is one line of up to 1,280 characters.
- The service and the name have up to 100 characters each.
- A name can be used once for each service.
  Capital letters make no difference, so `Work` and `work` are the same name.

A connection remembers its key by service and name.
So when you delete a key and add it again under the same service and name, the connection finds the new one.

## Where the keys are kept

The keys are kept in the key store of your system:

| System | Key store |
|---|---|
| Linux | The Secret Service of your desktop, such as GNOME Keyring or KWallet |
| macOS | Keychain |
| Windows | Windows Credential Manager |
| Linux inside WSL | Windows Credential Manager, reached through the Windows PowerShell that comes with Windows 10 and 11 |

In crewdeck's own data folder are only the service, the name and the dates.
So a copy of the data folder does not carry your keys to another computer.
There, the list still shows each key, but its value is missing: use `Replace` in Settings, or delete the key and add it again with `crewdeck-cli service-key`.

## When the key store does not work

If the key store cannot be used, crewdeck keeps the key in memory and says so in the list, with the reason.
This is normal on a Linux server, which often has no key store.
Such a key is gone when crewdeck or `crewdeck-cli run` stops, and you have to add it again.
crewdeck never writes it to a file instead.

If the key store was found but could not be used, for example because it was locked, `Replace` in Settings moves the key there once it works.
On Linux outside WSL, crewdeck looks for a key store only once, when it first needs one.
If no key store was running then, start the key store, restart crewdeck and add the key again.

A crewmate's command that plainly reads one of these key stores is refused; see [What workers can read](guide.md#what-workers-can-read).
