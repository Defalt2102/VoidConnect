# VoidConnect

See and control your Windows servers from one window.

- **VoidConnect** is the client. It goes on the computers you connect from.
- **VoidConnect Server** goes on every computer you connect to. It runs as a service, so it's there after a restart and shows the sign-in screen too.
- The **relay** brings both together when they're in different networks. One of your servers does it on the side. `voidconnect-relay` is the same thing on its own, also for Linux.

## Set it up

`build.ps1` makes the setups in **VoidConnect Setup** on the desktop. None of them asks anything except the administrator question of Windows.

1. **VoidConnect Relay Server Setup** on `voidconnect.nuggetguild.com`. It becomes a normal server and the meeting point for all others. If that one runs Linux, use `sudo bash "VoidConnect Relay Linux Setup.sh"` there instead. It's only the meeting point then.
2. **VoidConnect Server Setup** on every other server. No ports have to be opened there.
3. **VoidConnect Client Setup** on your laptop.

If a router or a cloud firewall is in front of the relay, open these ports there. The Windows firewall is taken care of.

The name only has to point to the server. The relay doesn't use HTTP, so it needs no web server settings and no SSL certificate. With Cloudflare, set the name to "DNS only".

| Port | For |
| --- | --- |
| UDP 47801 | Relay |
| UDP 47810 to 48009 | Passing connections on |

## Connect

The server shows its ID and password after the setup. You find them again in its start menu under **VoidConnect Server**. Enter both in VoidConnect and press **Connect**. The server then stays in your list, and nothing connects until you choose one. Closing the tab ends the connection.

A server has two kinds of password, and either one works:

- The **changing** one is new after every start of the server, or when you press **New password**.
- **Your own** is one you set in the server's window. It always works, so use it for servers you need after a restart.

Whoever came in with a password has to enter the new one once it changes. The other password isn't affected.

### Many servers at once

Run this as administrator on each one to set your own password right away:

```powershell
& '.\VoidConnect Server Setup.exe' install --relay ADDRESS --relay-key KEY --password PASSWORD
```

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
- Both sides recognise each other by their keys. A password only introduces them and is never sent. After five wrong ones the server makes everybody who isn't known wait, longer each time.
- A known client can do everything someone at the server's keyboard can. After losing a laptop, change both passwords on each server. That ends its connection within seconds.
- The setups contain the key of your relay. It lets someone find your servers, but not get in without a password.
- Files are read and written with the rights of whoever is signed in on the server.
- The client's keys are encrypted for your Windows account. The receiver's are in a folder only administrators can open.

## Good to know

- Everything runs over UDP. Networks that block it, like some hotels and offices, can't connect.
- It shows the server's own screen, not a Remote Desktop session. Someone connected by Remote Desktop has a separate one.
- Ctrl+Alt+Del only works if the server's Windows policy "Disable or enable software Secure Attention Sequence" allows it for services.
- Waking a server needs a connection to another one of the same group in the same network.
- Sound isn't transferred.

## Build it

On Windows, one script installs what's missing, puts the setups in **VoidConnect Setup** on the desktop, and removes what was only needed for building. The relay is `voidconnect.nuggetguild.com`, unless you give another one with `-Relay ADDRESS`:

```powershell
powershell -ExecutionPolicy Bypass -File build.ps1
```

`-Test` also runs the tests. `-Keep` leaves the build files, so the next build is much faster. Git, Rust and the C++ Build Tools stay installed. So does the key of the relay, in `%LOCALAPPDATA%\VoidConnect-build`: a new one would lock out everything that's already installed.

If a server setup fails, it says why. What it did is in `%TEMP%\VoidConnect-setup.log`.

By hand, Rust and the Microsoft C++ Build Tools are needed.

```powershell
cargo test --workspace
```

```powershell
cargo build --release --workspace
```

Built that way, the relay has to be entered on each side, unless `VOIDCONNECT_RELAY` and `VOIDCONNECT_RELAY_KEY` are set.

The relay also builds on Linux: `cargo build --release -p vc-relay`. It keeps its key in the folder given as its first argument.
