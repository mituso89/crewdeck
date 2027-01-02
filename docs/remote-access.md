# Turning remote access off for an organization

An administrator can turn off everything in crewdeck that reaches another computer, with one setting: `remoteAccess: false`.
A person who uses crewdeck on that computer cannot turn it on again in crewdeck.
Without the setting, remote access is allowed.

## What it stops

- Connections from this computer to [other computers](computers.md), also an update with `Update there`.
- Requests from other computers to this one, also when `Let my other computers in` is on.
- The door in the desktop app that `Let my other computers in` opens.
  So `crewdeck-cli` on the same computer cannot control the open app either; it can still control `crewdeck-cli run`.
- [Live copies](live-copy.md) in both directions, and `Take over`.
- Projects and messages on [another computer](runs-on.md): crewdeck refuses them with the reason.
- Moving a task to or from another computer, both [straight to it](move-to-a-computer.md) and [through GitHub](guide.md#moving-a-task-to-another-computer).

Everything else works as before, such as pull requests, code hosts and hooks.

Three things stay on this computer as they are:

- The last live copy of another computer.
  It is not updated any more, and you can still turn it off, which deletes it.
- Work that this computer [took over](live-copy.md#take-over) earlier.
  It goes on here, and its tasks can still move to your own crewdeck on this computer, but crewdeck cannot tell the old computer about the take over until remote access is allowed again.
- Messages that already [waited for another computer](runs-on.md#when-that-computer-is-out-of-reach).
  They are sent when remote access is allowed again, so cancel the ones that you no longer want to send.

## Linux and macOS

The setting is in a file that only an administrator can change:

| System | File |
|---|---|
| Linux, also inside WSL | `/etc/crewdeck/policy.json` |
| macOS | `/Library/Application Support/crewdeck/policy.json` |

On Linux:

```sh
sudo install -d -m 755 /etc/crewdeck
echo '{ "remoteAccess": false }' | sudo tee /etc/crewdeck/policy.json
sudo chmod 644 /etc/crewdeck/policy.json
```

On macOS:

```sh
sudo install -d -m 755 "/Library/Application Support/crewdeck"
echo '{ "remoteAccess": false }' | sudo tee "/Library/Application Support/crewdeck/policy.json"
sudo chmod 644 "/Library/Application Support/crewdeck/policy.json"
```

To allow remote access again, delete the file or write `true`.

## Windows

The setting is a machine policy in the registry, which only an administrator can change:

| Key | Name | Type | Value |
|---|---|---|---|
| `HKEY_LOCAL_MACHINE\SOFTWARE\Policies\crewdeck` | `RemoteAccess` | `REG_DWORD` | `0` turns remote access off, `1` allows it |

In a terminal that runs as administrator:

```bat
reg add HKLM\SOFTWARE\Policies\crewdeck /v RemoteAccess /t REG_DWORD /d 0 /f
```

The tools that manage your Windows computers can set the same value.
crewdeck brings no template for Group Policy.

## crewdeck inside WSL

crewdeck inside WSL reads the file of its Linux system and also asks Windows for the machine policy.
Each of the two can turn remote access off, and neither can overrule the other.
So one policy in Windows also covers crewdeck in WSL.

**A person with full rights inside WSL can get around this.**
Inside WSL they can change every file and program, and so also what crewdeck hears from Windows.
If that matters to your organization, control who may use WSL, or block the network connections themselves.

crewdeck asks Windows through Windows PowerShell.
If WSL is set not to start Windows programs (WSL calls this interop), or no Windows drive is mounted, crewdeck cannot ask, and remote access is off.

## When the policy cannot be read

If the setting is there but crewdeck cannot read or understand it, remote access is off, and crewdeck says why.
This is the case when:

- crewdeck may not open the file or its folder
- the file is not valid JSON, holds another name than `remoteAccess`, or has a value other than `true` or `false`
- the Windows value is not a `REG_DWORD` with `0` or `1`
- Windows does not answer crewdeck in WSL

A file or a registry key that does not exist is not a problem: then nothing was set.

## What a person sees

- Settings > Computers shows `Remote access is off` with the reason, in place of the form that adds a computer.
  `Let my other computers in` stays below it, but it can only be turned off.
  When it is off, the switch does not work, and the row says why.
  The search in Settings shows the same.
  Computers that were added before stay in the list, not connected, and `Remove` still works.
- A computer that was connected shows the reason too, on both sides.
- `Keep a live copy here` can only be turned off, and there is no `Take over`.
- A message to a project on another computer stays in the message box, and crewdeck shows the reason.
- `Move to a computer` shows the other computers as out of reach.
  `Through GitHub` and `Moved tasks` show the reason and send nothing.
- `crewdeck-cli let-computers-in` says that other computers are not let in, and also why when the setting is still on.

crewdeck also follows a change while it runs, without a restart.
It looks again about every 10 seconds; inside WSL it asks Windows again after 5 minutes, or after 30 seconds when Windows gave no answer.
An open connection is then closed.
A request that is already being carried out is not stopped.

## Limits

- When another computer keeps a live copy of this one and remote access is off on one of the two, [nothing leaves this computer](live-copy.md#before-it-has-heard-from-this-computer) after the next start of crewdeck, such as a push or a pull request.
  If that computer did not take over, press `Forget this copy` in Settings > Computers here.
- While remote access is off on a computer that took over work, the old computer does not hear of the take over.
  If crewdeck there never stopped, for example because only the network was down, both can push for the same tasks, so quit it there.
- It controls crewdeck, not SSH.
  Someone who can sign in to this computer with SSH can still run `crewdeck-cli` there by hand, as in a terminal on the computer itself.
  Use the settings of your SSH server against that.
- A person with administrator rights on the computer can change the policy.
- What another computer showed here before, and its live copy, stay on this computer until you press `Remove`.
- A move that was interrupted can only be finished when remote access is allowed again.
  Until then the task stays locked where it was.
  If this computer was sending it straight to another one, you can press `Keep it here`; first read [when to do that](move-to-a-computer.md#when-the-move-does-not-finish).
- crewdeck before version 0.7 does not know this setting.
- Tested by hand on Linux inside WSL, with a file in a test folder and without a policy in Windows.
  Reading the Windows policy was tested by automated tests, with a registry key of the test user.
  Not tested by hand: macOS, Windows without WSL, and a policy that a management tool set.
