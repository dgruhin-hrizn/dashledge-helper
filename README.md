# Dashledge Host Helper

A small service for Windows, macOS and Linux that reports a machine's hardware and live readings to [Dashledge](https://github.com/dgruhin-hrizn/dashledge). Dashledge plugins read it over HTTPS, the way they read any server.

It only reads. It never runs commands, changes settings, reads your files or sends data anywhere. Dashledge asks; the helper answers.

> **Status: phase 1, not released.** The API below works on Linux and macOS. GPU, sensors, Windows packages and signed installers come next. See the [design](#design).

## What it reports

| Endpoint | What | Refresh |
| --- | --- | --- |
| `/v1/health` | Helper and API version, uptime. No token needed, nothing about the machine. | live |
| `/v1/system` | Host name, OS, CPU model and cores, memory, boot time, model | 1 min |
| `/v1/live` | CPU overall and per core, load, memory and swap, network and disk throughput | 1 s |
| `/v1/disks` | Each volume: mount, file system, size, used | 30 s |
| `/v1/sensors` | Temperatures, fans, power draw and batteries, each with its label and kind | 2 s |
| `/v1/gpu` | Each GPU: vendor, model, load, memory, temperature, power, and the processes using it | 1 s |

A section the helper can't read on a machine yet is `null`, and `/v1/system` lists it under `missing`.

[`docs/api.md`](docs/api.md) has every field.

## Install

### Linux (systemd)

Each release has a static binary for x64 and Arm64, packaged three ways. Check the download against its `.sha256` file first.

- **Debian, Ubuntu:** `sudo apt install ./dashledge-helper-v<version>-linux-<arch>.deb`
- **Fedora, RHEL, openSUSE:** `sudo dnf install ./dashledge-helper-v<version>-linux-<arch>.rpm`
- **Anything else with systemd:** unpack `dashledge-helper-v<version>-linux-<arch>.tar.gz` and run `sudo ./install.sh` in its folder. It installs to `/usr/local/bin`.

The service runs as its own `dashledge-helper` user, with systemd's sandboxing, and keeps its state in `/var/lib/dashledge-helper`. Removing the package stops the service and keeps the state, so a reinstall keeps every paired Dashledge. `sudo apt purge dashledge-helper` (or `uninstall.sh`) removes the state and the user too.

### macOS

Each release has `dashledge-helper-v<version>-macos.pkg`. It holds one universal binary for Apple Silicon and Intel, signed with the HORIZN INC Developer ID, and it's signed as an installer, notarized by Apple and stapled. Check it against its `.sha256` file, then open it, or run `sudo installer -pkg dashledge-helper-v<version>-macos.pkg -target /`. To check the signature yourself: `pkgutil --check-signature` and `spctl --assess --type install -vv` on the `.pkg`.

It installs `/usr/local/bin/dashledge-helper` and a launchd daemon that runs as its own hidden `_dashledgehelper` user and keeps its state in `/Library/Application Support/Dashledge Helper`. Installing a newer `.pkg` over it keeps that state, so every paired Dashledge keeps working. macOS may ask whether it may accept incoming connections. `sudo /usr/local/share/dashledge-helper/uninstall.sh` removes it, its state and its user.

To install a build of your own, put the binary next to the files in `packaging/macos/` and run `sudo ./install.sh` there.

### Windows

Coming in phase 4.

## Pair Dashledge with it

Each Dashledge install gets its own token. On the machine running the helper:

```sh
sudo dashledge-helper pair --name "office mac"
```

It prints the address, a token, and the helper's CA certificate. The address is a private IPv4 on a wired or Wi-Fi interface, never a VM bridge or VPN tunnel; when the machine has more than one, the others are listed on the `(or)` line. In Dashledge, add a connection for a plugin that reads the helper. Enter the address and the token, and paste the CA certificate under **CA certificate**. The token is shown only once.

```sh
sudo dashledge-helper tokens               # list tokens, when made and last used
sudo dashledge-helper revoke "office mac"  # that Dashledge loses access at once
```

## Configure

The helper runs without a config file. To change something, create `helper.toml`:

| System | Path |
| --- | --- |
| Linux | `/etc/dashledge-helper/helper.toml` |
| macOS | `/Library/Application Support/Dashledge Helper/helper.toml` |
| Windows | `%ProgramData%\Dashledge Helper\helper.toml` |

```toml
port = 7820                    # the default
bind = "0.0.0.0"               # "127.0.0.1" keeps it to this machine; "::" adds IPv6
allow = ["203.0.113.0/24"]     # networks allowed besides loopback, private, link-local and Tailscale
names = ["nas.example.com"]    # more names for the server certificate
```

A file that doesn't parse is ignored: the helper starts with the defaults, and `/v1/health` reports `configProblem`. Restart the service after a change.

## Security

- **Read-only.** Every endpoint is a `GET` that returns the latest sample. There is no code path that runs a program, writes outside the helper's folder, or reads a file a user owns.
- **Tokens.** 256 random bits each. The helper stores only their SHA-256 and compares in constant time.
- **TLS.** The helper makes its own CA at the first start and a fresh server certificate at every start. Dashledge pins that CA for the connection.
- **Who may connect.** Loopback, private, link-local and Tailscale addresses, plus networks you allow. Anyone else's connection is closed before the TLS handshake, so it gets no reply at all.
- **Limits.** 64 connections open at once; more are closed before TLS. A TLS handshake has 5 seconds. 20 requests a second per token, bursts of 40. Wrong tokens count against the caller's address. Replies are under 256 KB. 16 requests are handled at once, and each has 10 seconds.
- **Its own user.** The service runs unprivileged, with systemd's sandboxing on Linux.

Report a vulnerability as [`SECURITY.md`](SECURITY.md) says.

## Build and test

```sh
cargo test
cargo run -- --config /tmp/helper.toml --data-dir /tmp/helper run
cargo run -- --data-dir /tmp/helper pair --name dev
```

## Release

1. Bump `version` in `Cargo.toml`, merge it to `main`.
2. On a Mac with both HORIZN INC Developer ID identities (Application and Installer) and the `ember-notary` notary profile, run `scripts/release-mac.sh`. It clones `main`, tests, builds the macOS `.pkg`, notarizes and staples it, and publishes the release `v<version>`.
3. Publishing starts **Release packages** (`.github/workflows/release.yml`), which attaches the Linux .deb, .rpm and tarball for x64 and Arm64, each with its `.sha256`. Confirm the run passed.

`scripts/release-mac.sh --no-publish` builds and notarizes the current checkout into `dist/` without uploading anything.

## Design

The design, with the threat model and the plan, is in Dashledge's design doc for the Host Helper. Phase 1 is this repository's core: the four endpoints above, tokens, pairing, TLS and limits, with Linux and macOS service files.
