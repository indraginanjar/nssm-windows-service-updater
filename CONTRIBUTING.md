# Contributing

## Architecture

```
src/main.rs      parse args, init logging, run with RealSystem
src/cli.rs       argument definitions and command execution (takes a System, writer, reader)
src/service.rs   discovery, backup files, remove / re-create logic (takes a System)
src/system.rs    `System` trait + `RealSystem` (registry, sc.exe, nssm.exe)
src/mock.rs      `MockSystem`: in-memory System for tests
src/registry.rs  lossless JSON dump / restore of a registry key tree
src/logging.rs   stderr + audit log file setup (tracing)
src/elevation.rs  Administrator check and UAC re-launch (Win32)
```

All machine access goes through the `System` trait. Everything above it is plain logic and can be tested without a real machine. Add a new OS interaction as a `System` method, implement it in `RealSystem` and `MockSystem`.

## Test layers

| Layer | Where | Touches the machine? | Runs in `cargo test`? |
| --- | --- | --- | --- |
| Unit | `#[cfg(test)]` modules in `src/` | no | yes |
| Mocked integration | `tests/mocked.rs` (full CLI flow on `MockSystem`) | no | yes |
| CLI process | `tests/cli_process.rs` (real `nwsu.exe`, read-only) | reads the registry | yes |
| Unmocked end-to-end | `tests/e2e_real.rs` | yes: creates real services | no (`#[ignore]`) |

### Running the end-to-end tests

They create services named `nwsu-e2e-<pid>-*` and delete them afterwards. Use an elevated shell and a real `nssm.exe`:

```powershell
$env:NWSU_E2E_NSSM = "C:\path\to\nssm.exe"
cargo test --test e2e_real -- --ignored --test-threads=1 --nocapture
```

CI runs them on `windows-latest` (installs nssm with Chocolatey).

### Coverage

```
cargo install cargo-llvm-cov
cargo llvm-cov
```

CI publishes the summary and an `lcov.info` artifact for every run.

## Before opening a pull request

```
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
```

## Releasing

Update the version in `Cargo.toml` and `CHANGELOG.md`, then push a tag such as `v0.2.0`. The release workflow builds `nwsu.exe` and attaches a zip to the GitHub release.
