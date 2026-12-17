# RMDE host

`rdehost/` is the host: a headless Wayland compositor in Rust that runs the
user's apps and sends their windows to `rdeclient` over SSH. Its design is
[HOST.md](docs/HOST.md); the Smithay notes are in
[rdehost/README.md](rdehost/README.md).

| Path | Contents |
| --- | --- |
| `rdehost/` | The host crate and its tests |
| `docs/` | Host design, `windows-v1` protocol, base transport and archived codec experiments |
| `deploy/` | Client payload, AppImage, optional Debian package and release scripts, optional SSH and service examples |
| `examples/` | GTK and Wayland test apps, including the storm window |
| `theme/` | The RMDE GTK theme |
| `tests/` | App list for probes, and the Python reference decoder (tests only) |
| `tools/` | Development tools: app probe, snapshot, local transport, `stop_python_host.py` |

Build and test from the repository root (`make host-build`, `make
host-test`, `make host-static`); see the [build guide](../docs/guide.md#build-from-source).

See [WINDOW_PROTOCOL.md](docs/WINDOW_PROTOCOL.md) for the window protocol
and [PROTOCOL.md](docs/PROTOCOL.md) for the base transport. Original
attribution is retained in `LICENSE`, `NOTICE`, and `licenses/`.
