# Your other computers

crewdeck can let your other computers use the crewdeck on this computer.
This is off until you turn it on.

This page is about the switch on the computer that is used from elsewhere.
Adding a computer to the list of another crewdeck is not part of this page yet.

## Turn it on

In the desktop app, open Settings > Computers and turn on `Let my other computers in`.
On a computer without a desktop, start `crewdeck-cli run`, then use a second terminal:

```sh
crewdeck-cli let-computers-in on
crewdeck-cli let-computers-in off
crewdeck-cli let-computers-in
```

Without a value, the command only shows the setting.

## What it allows

Anyone who can sign in to this computer over SSH as you can then use this crewdeck from another computer.
They can do what you can do here: send messages, answer cards, merge, and change settings.
So turn it on only when you trust every key that can sign in to your account on this computer.

While it is off, a request from another computer is refused with a sentence that says how to turn it on.
Turning it off works at once, also for a computer that is already connected.

In the desktop app, the switch also lets `crewdeck-cli` on the same computer control the open app.
`crewdeck-cli run` always takes commands from `crewdeck-cli` on the same computer, with the switch on or off.

## How crewdeck protects it

- crewdeck opens nothing to the network: it listens only on this computer, on a random port.
- Every request needs a random token, and crewdeck makes a new one each time it starts to listen.
  It is in the file `cli-control.json` in crewdeck's data folder, which on Linux and macOS only your account can read.
- A program that the assistant or a crewmate started is refused, also when it has the token.
  crewdeck looks at which program opened the connection and at the programs that started it.
- The computer that connects only sends requests and reads answers.
  It never carries out anything the other side sends back.
- Each request has its own number and is carried out once.
  When a connection breaks and the same request is sent again, crewdeck does not do it twice: it answers that it was already done and sends what is true now.
  When crewdeck stopped in the middle of a request, it never starts that request again by itself: it says that the request was not finished, so that you can look first.

## Limits

- crewdeck cannot always see who started a program, for example when that program ran through a service, a container or another user account, or when its parent has already ended.
  It then answers the request, because it cannot tell it apart from yours.
  A crewmate still has to ask you before it runs a command outside its usual ones; see [Permission cards](guide.md#permission-cards).
- The check for programs of crewmates was tried by hand on Linux only; on macOS and Windows only the automated tests ran.
