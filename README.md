# RMDE

A persistent Linux desktop over SSH. Disconnect and come back to the same open windows.

## Try it now

[**Download the latest RMDE client**](https://github.com/tcchen2026/RMDE/releases/latest) for Linux, Windows or macOS. **You only need the client.**

1. Open RMDE, enter an SSH alias, `server` or `user@server:port`, and select **Connect**.
2. On first connection, RMDE offers to install its bundled server, much like VS Code Remote SSH. Choose **Install** to put it in `~/.rmde/rmde-server` on your Linux x86-64 host. No root access is needed.

RMDE runs behind SSH and uses its authentication. It opens no additional
network port and exposes no new service before SSH sign-in.

| Client | Install |
| --- | --- |
| [Linux x86-64](docs/guide.md#linux-client-x86-64) | Make `rmde-client-linux-x86_64.AppImage` executable and open it. Requires GTK 4 and OpenSSH. |
| Windows 10 or 11 (x64) | Extract the ZIP and run `rmde-client.exe`. Enable OpenSSH Client in Optional Features if prompted. |
| macOS 13+ (Apple silicon or Intel) | Open the DMG and drag **RMDE** to **Applications**. |

**Disconnect** leaves applications running. **Log Off** closes them.
Use separate Linux accounts for simultaneous desktops.

[Guide and build instructions](docs/guide.md) · [Releases](docs/release.md) · [Apache 2.0](LICENSE) · [Third-party notices](docs/guide.md#license)
