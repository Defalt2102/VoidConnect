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

The name only has to point to the server, and needs no SSL certificate. With Cloudflare, set it to "DNS only".

| Port | For |
| --- | --- |
| UDP 47801 | Relay |
| UDP 47810 to 48009 | Passing connections on |
| TCP 443, TCP 80, UDP 443 | The same through networks that block the others, like hotels and offices |

### If the relay's server already has a web server

Then the web server has the ports 80 and 443, and has to pass VoidConnect on. The Linux setup adds that to nginx by itself if it can. Otherwise, add this to nginx and reload it:

```nginx
server {
  listen 80;
  # listen 443 ssl;  with any certificate, also one you made yourself
  server_name voidconnect.nuggetguild.com;
  location = /voidconnect {
    proxy_pass http://127.0.0.1:47801;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_buffering off;
    proxy_read_timeout 1h;
    proxy_send_timeout 1h;
  }
}
```

`proxy_pass` takes the address of the relay if that's another computer, or if nginx runs in a container. Do it for port 443 too, as some networks only allow that one. VoidConnect recognises the relay by its key, so the certificate doesn't have to be a real one.

To check, open `http://voidconnect.nuggetguild.com/voidconnect` in a browser. It says "The VoidConnect relay is on."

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

### Resolution

The toolbar of a server has a button for the resolution of its display. **Fits this window** takes the size that suits your window best. The change lasts until the server restarts or you choose **Back to the server's own**. A server without a monitor only offers what its graphics driver does.

### If it feels slow

The toolbar shows the delay and the way. **Direct** is the shortest one. **Via relay** goes through the relay's internet line both ways, so its upload speed counts. **Via relay, TCP 443** means that the network you're in blocks everything better. For a thin line, choose **Slow connection** under picture quality.

## Updates

GitHub builds every change on `main`, and then waits for your approval. After that the new version is a release, and everything that's installed updates itself from there:

- **Servers** look every hour and update when nobody is connected. In VoidConnect, **Update** in a server's menu does it right away, and **Update servers** in the overview does it for all.
- **VoidConnect** looks at the start and every hour. It updates by itself if you aren't connected to anything, otherwise it shows a button.
- The **relay on Linux** looks every six hours and builds itself anew.

A server is back after a few seconds, with the same ID and the same passwords. If a new version doesn't keep running, the one before comes back by itself.

Updates are signed, and without the right signature nothing is installed. The releases don't contain the key of your relay. Versions from before there were updates need the new setup once.

### Set up the approval

Once, in the settings of the repository on GitHub:

1. **Environments**, then the environment `release`. Create it if it isn't there.
2. Tick **Required reviewers**, add yourself, and save. Do this before the next step, or updates go out without asking.
3. Under **Deployment branches and tags**, only allow `main`.
4. This puts the key for updates into the clipboard, on the computer that ran `build.ps1`:

   ```powershell
   [Convert]::ToBase64String([IO.File]::ReadAllBytes("$env:LOCALAPPDATA\VoidConnect-build\update.key")) | Set-Clipboard
   ```

   Add it under **Environment secrets** with the name `UPDATE_KEY`.

A newer change replaces one that still waits. `build.ps1` can publish too, without the approval. The setups it made can be used again for any number of new computers, as they update themselves.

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

The clipboard is shared with the server in front, in both directions: text, pictures, files and folders. Copy on one side and paste on the other. Files are carried over first, so wait for "ready to paste". Above 100 MB it asks before. Pictures and files you copy on your own computer only go to a server once you're back in its window. Files you cut are copied, too. Attachments straight from a mail program or a ZIP folder have to be saved first. Settings > **Shared clipboard** turns all of this off.

Drop files on a server's screen to upload them. In full screen, move the mouse to the top edge for the toolbar.

## How it's protected

- Every connection is encrypted with TLS 1.3 between client and server. The relay passes packets on and can't read them.
- Both sides recognise each other by their keys. A password only introduces them and is never sent. After five wrong ones the server makes everybody who isn't known wait, longer each time.
- A known client can do everything someone at the server's keyboard can. After losing a laptop, change both passwords on each server. That ends its connection within seconds.
- The setups contain the key of your relay. It lets someone find your servers, but not get in without a password.
- Files are read and written with the rights of whoever is signed in on the server.
- The client's keys are encrypted for your Windows account. The receiver's are in a folder only administrators can open.

## Good to know

- Networks with a sign-in page only let VoidConnect through after you've signed in there with a browser.
- It shows the server's own screen, not a Remote Desktop session. Someone connected by Remote Desktop has a separate one.
- Ctrl+Alt+Del only works if the server's Windows policy "Disable or enable software Secure Attention Sequence" allows it for services.
- Waking a server needs a connection to another one of the same group in the same network.
- Sound isn't transferred.

## Build it

On Windows, one script installs what's missing, puts the setups in **VoidConnect Setup** on the desktop, and removes what was only needed for building. The relay is `voidconnect.nuggetguild.com`, unless you give another one with `-Relay ADDRESS`:

```powershell
powershell -ExecutionPolicy Bypass -File build.ps1
```

`-Test` also runs the tests. `-Keep` leaves the build files, so the next build is much faster. Git, Rust and the C++ Build Tools stay installed. So do two keys, in `%LOCALAPPDATA%\VoidConnect-build`. Make a copy of that folder and keep it private: without `relay.json`, new setups don't find what's installed, and without `update.key`, installed versions don't accept updates any more.

The first time, a GitHub window opens for the sign-in, because the script publishes the update. `-NoPublish` leaves that out.

If a server setup fails, it says why. What it did is in `%TEMP%\VoidConnect-setup.log`.

By hand, Rust and the Microsoft C++ Build Tools are needed.

```powershell
cargo test --workspace
```

```powershell
cargo build --release --workspace
```

Built that way, the relay has to be entered on each side, and nothing updates itself.

The relay also builds on Linux: `cargo build --release -p vc-relay`. It keeps its key in the folder given as its first argument.
