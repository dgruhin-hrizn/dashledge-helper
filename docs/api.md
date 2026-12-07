# Host Helper API, version 1

The helper answers `GET` requests over HTTPS on port 7820. Every endpoint except `/v1/health` needs `Authorization: Bearer <token>`. Replies are JSON with `Cache-Control: no-store`.

- **Units are in the field name:** `Bytes`, `BytesPerSecond`, `percent` (0–100), `Mhz`, `celsius`, `rpm`, `watts`, `minutes`. Times are Unix milliseconds.
- **Unknown is `null`.** A field the machine can't report is `null`, never left out, so a plugin can tell unknown from zero. A list the helper can't read on this machine is `null` too, and an empty list means it read and found nothing: `batteries: []` is a desktop, `batteries: null` is a helper that can't tell.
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
| `missing` | array | Readings this machine can't give yet, each `{reading, tool}`. `reading` is a section such as `disks.smart`, `sensors.fans` or `gpu`; `tool` names what would supply it, or is `null` when the helper has no reader for it on this platform yet. |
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

## Sensors

```http
GET /v1/sensors
```

Refreshes every 2 seconds. Each list holds at most 64 entries, in the order the hardware gives them. A `label` is the hardware's own name for the sensor, at most 64 characters.

| Field | Type | |
| --- | --- | --- |
| `temperatures[]` | array or `null` | Each: `label`, `kind`, `celsius`, `criticalCelsius` (where the hardware says it's too hot; `null` when it doesn't say) |
| `fans[]` | array or `null` | Each: `label`, `rpm`, `minRpm`, `maxRpm`. From hwmon on Linux; `null` on macOS and Windows for now. `rpm` 0 is a stopped fan, which many are when cool |
| `power[]` | array or `null` | Each: `label`, `kind`, `watts`. From hwmon on Linux (amdgpu and some CPUs and boards report it); `null` on macOS and Windows for now |
| `batteries[]` | array or `null` | Each: `label`, `percent`, `charging`, `pluggedIn`, `minutesToEmpty`, `minutesToFull`, `cycleCount`, `healthPercent` (full-charge capacity against design capacity) |
| `sampledAt` | number | |

`kind` is one of `cpu`, `gpu`, `memory`, `disk`, `battery`, `board`, `system` or `other`, so a plugin can pick "the CPU temperature" without knowing every vendor's labels. When several sensors share a kind, take the highest reading for a single number.

## GPUs

```http
GET /v1/gpu
```

Refreshes every second.

Where each platform's readings come from:

- **macOS:** each IOKit `IOAccelerator`'s performance statistics, which any user may read. Apple silicon reports model, cores, load and the memory the GPU has in use. Temperature, power and per-process use need root, so they stay `null`.
- **Linux:** NVIDIA GPUs from the driver's `nvidia-smi` (load, memory, temperature, power and processes; processes refresh every 5 seconds). AMD GPUs from amdgpu's sysfs files (load, VRAM, temperature, power). Intel GPUs are listed with empty readings. A virtual machine's display adapter isn't a GPU and is left out. NVIDIA, then AMD, then Intel, so `gpus[0]` is the one doing the work.
- **Windows:** NVIDIA GPUs from `nvidia-smi`. Other vendors come later.

`nvidia-smi` runs from its fixed install path with an argument list, an empty environment and a 3-second limit. When it fails, the helper waits a minute before asking again.

| Field | Type | |
| --- | --- | --- |
| `gpus[]` | array or `null` | One per GPU |
| `gpus[].vendor` | `"apple"`, `"nvidia"`, `"amd"`, `"intel"` or `"other"` | |
| `gpus[].model` | string or `null` | `Apple M5 Max`, `NVIDIA GeForce RTX 4090` |
| `gpus[].cores` | number or `null` | GPU cores where the vendor counts them (Apple) |
| `gpus[].utilizationPercent` | number or `null` | 0–100 |
| `gpus[].memoryUsedBytes`, `memoryTotalBytes` | number or `null` | |
| `gpus[].sharedMemory` | boolean or `null` | `true` when the GPU uses the machine's own memory, as on Apple silicon; its memory then counts in `/v1/live`'s memory too, and `memoryTotalBytes` is the machine's memory |
| `gpus[].celsius`, `watts` | number or `null` | |
| `gpus[].processes[]` | array or `null` | The processes using it, most memory first, at most 32: `name` (the executable's file name only, never its path or arguments) and `memoryBytes` |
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
