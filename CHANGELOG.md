# Changelog

## 1.0.0

- `list`, `backup`, `update` and `restore` commands.
- Update one, several, all or only broken NSSM services.
- Administrator check for `update` and `restore` (skipped for `--dry-run`), with `--elevate` to request a UAC prompt.
- Structured logging with an audit log file.
- Unit, mocked integration, CLI process and unmocked end-to-end tests; GitHub Actions CI and release workflows.
