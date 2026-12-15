# nssm-windows-service-updater (nwsu)

[![CI](https://github.com/indraginanjar/nssm-windows-service-updater/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/indraginanjar/nssm-windows-service-updater/actions/workflows/ci.yml)

Repair NSSM Windows services after `nssm.exe` moved.

Tools such as Grafana often upgrade by deleting the old `nssm.exe` folder and installing a new one. Every NSSM service that still points to the old folder then fails to start. `nwsu` finds those services, backs up their configuration, removes them, and re-creates them with a `nssm.exe` you choose. You can update one service, several, or all of them.

Windows only. `update` and `restore` need Administrator rights (see [Administrator rights](#administrator-rights)).

## Install

Download `nwsu-<version>-windows-x64.zip` from the Releases page, or build from source:

```
cargo build --release      # produces target\release\nwsu.exe
```

## Quick start

Open an elevated PowerShell, then:

```powershell
# 1. See which services are broken (their nssm.exe is gone)
nwsu list

# 2. Preview the fix. Nothing is changed.
nwsu update --broken --nssm "C:\Program Files\GrafanaLabs\svc-13.4.0.0\nssm.exe" --dry-run

# 3. Apply it (asks for confirmation; add --yes to skip)
nwsu update --broken --nssm "C:\Program Files\GrafanaLabs\svc-13.4.0.0\nssm.exe"
```

Pick which services to update:

| Selector | Meaning |
| --- | --- |
| `name1 name2 ...` | the named services (case-insensitive) |
| `--broken` | services whose `nssm.exe` no longer exists |
| `--all` | every registered NSSM service |

Services that already use the new `nssm.exe` are skipped unless you pass `--force`.

## Commands

| Command | What it does | Admin? |
| --- | --- | --- |
| `nwsu list [--broken]` | Lists NSSM services, their `nssm.exe` path, and whether that file exists. | no |
| `nwsu backup <selector>` | Writes one JSON file per service. Services are not touched. | no |
| `nwsu update <selector> --nssm PATH` | Backs up, removes and re-creates services. | yes |
| `nwsu restore <file.json>` | Re-creates one service from a backup file. | yes |

`update` options: `--dry-run`, `--yes` (no prompt), `--no-start` (do not restart services that were running), `--force`, `--backup-dir DIR`. `--nssm` defaults to `nssm.exe` on `PATH`.

`restore` options: `--nssm PATH` (default: the nssm recorded in the backup, else `PATH`), `--replace` (delete an existing service first), `--no-start`.

Global options: `--elevate`, `-v`/`-vv`/`-vvv`, `--log-file`, `--no-log-file`, `--log-format text|json`. See [Administrator rights](#administrator-rights) and [Logging](#logging).

## What `update` does, per service

1. Saves the whole registry key `HKLM\SYSTEM\CurrentControlSet\Services\<name>` (including NSSM's `Parameters` tree) to `<backup-dir>\<name>-<timestamp>.json`. If this fails, nothing else happens for that service.
2. Stops the service (waits up to 30 s) and deletes it with `sc.exe`. This works even though the old `nssm.exe` is gone.
3. Runs `<new nssm> install <name> <Application>`. Retries for up to 10 s while Windows finishes deleting the old service.
4. Replaces the new service's `Parameters` tree with the backed-up one and re-applies service settings (display name, description, start type, dependencies, failure actions). `ImagePath` stays the new nssm.
5. Starts the service if it was running before.

One failing service does not stop the others. If a service fails after step 2, the message names the backup file. Retry with:

```powershell
nwsu restore C:\ProgramData\nwsu\backups\<name>-<timestamp>.json --nssm "C:\path\to\nssm.exe" --replace
```

Backups default to `%ProgramData%\nwsu\backups`.

## Administrator rights

`update` (without `--dry-run`) and `restore` change services, so they need an elevated process. `nwsu` checks this first, before it reads or writes anything, so a refused run leaves no backup files behind.

- **Not elevated, no `--elevate`:** exits at once with `this command needs Administrator rights...`.
- **With `--elevate`:** shows a UAC prompt and re-runs the same command in an elevated console window. Answer the y/N question and read the output there. The window waits for Enter before closing. The original console exits with the elevated run's result.
- **UAC rejected or unavailable:** exits at once with `could not get Administrator rights...`.

```powershell
nwsu update --broken --nssm "C:\path\to\nssm.exe" --elevate
```

`list`, `backup` and `update --dry-run` never need Administrator rights, and `--elevate` is ignored when you are already elevated.

## Logging

- **Console (stderr):** warnings and errors by default. `-v` adds info, `-vv` debug, `-vvv` trace. The `RUST_LOG` variable overrides this.
- **Audit log file:** every run appends to `%ProgramData%\nwsu\logs\nwsu.log` at info level or higher, so each backup, stop, delete, install and start is recorded. Change the path with `--log-file`, disable with `--no-log-file`, and use `--log-format json` for one JSON object per line.

## Limits

- A service that ran under a user account needs its password again, because NSSM does not store it in a recoverable form. `nwsu` prints the command to run: `nssm set <name> ObjectName <account> <password>`. Built-in accounts (LocalSystem, `NT AUTHORITY\*`, `NT SERVICE\*`) are restored.
- The service security descriptor (`Security` subkey) is saved in the backup but not re-applied.
- Only services whose `ImagePath` is an `nssm*.exe` and that have `Parameters\Application` are detected.

## Development

See [CONTRIBUTING.md](CONTRIBUTING.md) for the architecture, the test layers and how to run them.

```
cargo test                                   # unit, mocked integration, CLI process tests
cargo clippy --all-targets -- -D warnings
```

## License

MIT OR Apache-2.0. The MIT text is in [LICENSE-MIT](LICENSE-MIT).
