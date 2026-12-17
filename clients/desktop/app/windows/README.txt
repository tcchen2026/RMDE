RMDE for Windows x64

Extract rmde-client.exe and run it. Enter a server name or an address like
alice@example.org:2222 and select Connect. The Computer list shows recent
connections and Host aliases from your SSH config. RMDE asks for your user
name if the address and SSH config both omit it.

Use an ordinary SSH account on Linux. The EXE includes x64, ARMv6
and ARM64 Linux servers. RMDE detects the remote architecture and
transfers only the matching build. It asks before installing
or updating ~/.rmde/rmde-server in your remote home directory. This needs
no root access and leaves system settings and other users alone.

OpenSSH handles your keys and asks for a password if needed. RMDE keeps
passwords out of connection history.

RMDE uses Windows' own ssh.exe. If it is missing, select Settings in the
prompt. In Optional features, add OpenSSH Client. Select Retry in RMDE
when installation finishes. Only the client feature is needed.

You can also launch RMDE from PowerShell.

    .\rmde-client.exe alice@example.org

Disconnecting leaves your applications running. Use Log Off on the remote
desktop to end the session.

RMDE and the embedded RMDE Mono font use the Apache License 2.0.
RMDE Mono derives from Droid Sans Mono and Droid Sans Fallback
(Copyright 2006-2010 Google Corp.), renamed, subset and rasterized.
