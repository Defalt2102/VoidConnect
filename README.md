# VoidConnect

See and control your Windows servers from one window.

- **VoidConnect** is the client. It goes on your laptop.
- **VoidConnect-Receiver** goes on every server. It runs as a service, so it's there after a restart and shows the sign-in screen too.
- The **relay** brings both together when they're in different networks. It's built into the receiver, so one of your servers can do it. `voidconnect-relay` is the same thing on its own.

## Set it up

### 1. The first server becomes the relay

Take the one with a public address, or where you can open ports. Start `VoidConnect-Receiver.exe`, allow the administrator question, and choose **1**.

It shows a relay key, an ID and a code. Leave the window open.

If a router or a cloud firewall is in front of the server, open these ports there. The Windows firewall is taken care of.

| Port | For |
| --- | --- |
| UDP 47801 | Relay |
| UDP 47810 to 48009 | Passing connections on |

### 2. The second server

Start `VoidConnect-Receiver.exe`, choose **2**, and enter the public address of the first server and the relay key. No ports have to be opened here.

### 3. The laptop

Run the VoidConnect setup. In **Settings**, enter the same relay address and relay key. Then **Add server** with the ID and code of each one.

A code works once and for 15 minutes. For a new one, start the receiver on the server again and choose **1**.

### Many servers at once

**Add server**, then **Several at once** shows a command. Run it as administrator on each new server. They appear in the list by themselves, tick them and add them together. The command contains the relay key and the pairing code, so treat it like a password.

## Shortcuts

| Keys | What they do |
| --- | --- |
| Ctrl+K, or Ctrl+Alt+K inside a server | Go to a server by name |
| Ctrl+Alt+1 to 9 | Open server 1 to 9 |
| Ctrl+Alt+Left, Right | Server before, after |
| Ctrl+Alt+G | Side by side |
| Ctrl+Alt+O | Overview |
| Ctrl+Alt+F | Files |
| Ctrl+Alt+Enter | Full screen |

Drop files on a server's screen to upload them. In full screen, move the mouse to the top edge for the toolbar.

## How it's protected

- Every connection is encrypted with TLS 1.3 between client and server. The relay passes packets on and can't read them.
- Both sides recognise each other by their keys. A pairing code only introduces them and is never sent.
- A paired client can do everything someone at the server's keyboard can. Remove a lost laptop on each server: start the receiver, choose **2**. That ends its connection within seconds.
- Files are read and written with the rights of whoever is signed in on the server.
- The client's keys are encrypted for your Windows account. The receiver's are in a folder only administrators can open.

## Good to know

- Everything runs over UDP. Networks that block it, like some hotels and offices, can't connect.
- It shows the server's own screen, not a Remote Desktop session. Someone connected by Remote Desktop has a separate one.
- Ctrl+Alt+Del only works if the server's Windows policy "Disable or enable software Secure Attention Sequence" allows it for services.
- Waking a server needs another one of the same group that's online in the same network.
- Sound isn't transferred.

## Build it

On Windows, one script installs what's missing, runs the tests, and puts the receiver and the client setup in **VoidConnect Setup** on the desktop:

```powershell
powershell -ExecutionPolicy Bypass -File build.ps1
```

By hand, Rust and the Microsoft C++ Build Tools are needed.

```powershell
cargo test --workspace
```

```powershell
cargo build --release --workspace
```

The relay also builds on Linux: `cargo build --release -p vc-relay`. It keeps its key in the folder given as its first argument.
