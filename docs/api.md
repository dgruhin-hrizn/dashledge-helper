# Host Helper API, version 1

The helper answers `GET` requests over HTTPS on port 7820. Every endpoint except `/v1/health` needs `Authorization: Bearer <token>`. Replies are JSON with `Cache-Control: no-store`.

- **Units are in the field name:** `Bytes`, `BytesPerSecond`, `percent` (0–100), `Mhz`. Times are Unix milliseconds.
- **Unknown is `null`.** A field the machine can't report is `null`, never left out, so a plugin can tell unknown from zero.
- **`sampledAt`** is when the helper took the reading. It samples on its own clock and serves the latest one, so polling faster than the refresh below only returns the same sample.
- **Version 1 only grows.** New fields may appear; none is removed or changes meaning. A breaking change is a new `/v2/`, and `/v1/` stays at least a year after it.

Recorded replies from real machines are in [`recorded/`](recorded/). Plugin tests should run against them.

## Before anything else: check the version

```http
GET /v1/health
```

No token needed. It says nothing about the machine.

| Field | Type | |
| --- | --- | --- |
| `status` | `"ok"` | |
| `helperVersion` | string | The helper's own version, such as `0.1.0` |
| `apiVersion` | number | `1`. A plugin should check this before reading anything else. |
| `uptimeSeconds` | number | Since the helper started |
| `configProblem` | string or `null` | Why the helper is running on defaults, when `helper.toml` couldn't be used |

## The machine

```http
GET /v1/system
```

Refreshes every minute.

| Field | Type | |
| --- | --- | --- |
| `hostName` | string or `null` | |
| `model` | string or `null` | Such as `Mac17,6`, or the board or VM product name |
| `os.name` | string or `null` | `Darwin`, `Fedora Linux`, `Windows` |
| `os.version` | string or `null` | `27.2.1`, `45` |
| `os.longVersion` | string or `null` | `macOS 27.2.1`, `Linux (Fedora Linux 45)` |
| `os.kernel` | string or `null` | |
| `os.arch` | string | `arm64`, `aarch64`, `x86_64` |
| `os.distribution` | string | `macos`, `fedora`, `ubuntu`, `windows` |
| `cpu.brand` | string or `null` | `Apple M5 Max` |
| `cpu.vendor` | string or `null` | |
| `cpu.physicalCores` | number or `null` | |
| `cpu.logicalCores` | number | |
| `cpu.frequencyMhz` | number or `null` | |
| `memory.totalBytes` | number | |
| `bootTime` | number or `null` | Unix ms |
| `missing` | array | Readings this machine can't give yet, each `{reading, tool}`: the tool that would supply it |
| `sampledAt` | number | |

## Live readings

```http
GET /v1/live
GET /v1/live?fields=cpu,memory
```

Refreshes every second. `fields` keeps only the named top-level sections; `sampledAt` always stays.

| Field | Type | |
| --- | --- | --- |
| `cpu.percent` | number | All cores, 0–100 |
| `cpu.cores` | number[] | Each logical core, 0–100 |
| `cpu.load` | `{one, five, fifteen}` or `null` | Load average; `null` on Windows |
| `memory.totalBytes`, `usedBytes`, `availableBytes` | number | |
| `memory.swapTotalBytes`, `swapUsedBytes` | number | |
| `network[]` | array | Each interface: `name`, `receivedBytesPerSecond`, `transmittedBytesPerSecond`, sorted by name |
| `disk.readBytesPerSecond`, `writtenBytesPerSecond` | number | All devices together |
| `sampledAt` | number | |

## Volumes

```http
GET /v1/disks
```

Refreshes every 30 seconds. One entry per device, at its shortest mount point.

| Field | Type | |
| --- | --- | --- |
| `volumes[].mount` | string | `/`, `/Volumes/Backup`, `C:\`. An account name in the path is left out: `/run/media/<user>/USB` reads `/run/media/USB`, and a mount in a home folder starts with `~`. |
| `volumes[].fileSystem` | string | `apfs`, `btrfs`, `NTFS` |
| `volumes[].kind` | `"ssd"`, `"hdd"` or `"unknown"` | |
| `volumes[].removable` | boolean | |
| `volumes[].totalBytes`, `availableBytes`, `usedBytes` | number | |
| `volumes[].smart` | `null` | Disk health, once smartmontools support lands |
| `sampledAt` | number | |

## Errors

Errors are JSON with a fixed `code` and fixed text. They never contain a path, a host or a token.

```json
{"code": "unauthorized", "message": "A valid token is needed. Pair Dashledge with this helper first."}
```

| Status | `code` | When |
| --- | --- | --- |
| 401 | `unauthorized` | No token, a wrong one, or a revoked one |
| 403 | `forbidden` | The caller's address isn't loopback, private, link-local, Tailscale or allowed in `helper.toml`. Such a caller is normally turned away before TLS and sees only a closed connection; this reply is the second check. |
| 404 | `not_found` | No such endpoint (with a valid token) |
| 408 | — | The request took more than 10 seconds |
| 429 | `rate_limited` | More than 20 requests a second for the token, after a burst of 40. `Retry-After: 1` |
| 500 | `internal` | The reply couldn't be built |

## Limits

- 64 connections open at once. More, and connections from addresses that may not use the helper, are closed before the TLS handshake.
- A TLS handshake has 5 seconds.
- 20 requests a second per token, bursts of 40. Wrong tokens count against the caller's address.
- Replies are under 256 KB.
- 16 requests handled at once; more wait their turn. Each has 10 seconds.
- Request bodies over 1 KB are refused.

## In a Dashledge plugin

The helper is an ordinary bearer-token server, so a plugin reads it like any other:

```json
"sources": {
  "auth": "bearer",
  "test": ["v1/system"]
}
```

**Test** reads `v1/system`, which needs the token, so it checks the token as well as the address. The user enters the address and token from `dashledge-helper pair`, and pastes the helper's CA certificate under **CA certificate**. Dashledge adds the token and checks the certificate; the plugin never sees either.
