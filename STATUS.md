# SigmaOS-tail — Current Working & Connection Status

## Component

- **Name:** SigmaOS-tail
- **Description:** tail(1)-compatible file tail printer
- **Manifest:** `COMPONENT.toml`
- **Agent rules:** `AGENTS.md`

## Working status

- Implementation: Rust crate (`src/lib.rs` + `src/main.rs`) — faithful port of
  GNU coreutils 9.4 `tail.c` (~3.9k-line lib): `-c`/`-n` `[+]NUM` units with
  full `bkKmMGTPEZYRQ0` suffix parsing (xdectoumax/xstrtoumax), obsolete
  `tail -NUM[blf]`/`+NUM` option forms, `-f`/`--follow={name,descriptor}`/`-F`
  follow via inotify (watch-descriptor hash, parent-dir watches, move/delete
  re-watch) with polling fallback, `--pid`, `--retry`, `--max-unchanged-stats`,
  `-s` sleep interval, `-z` NUL delimiter, multi-file `==> <==` headers,
  pipe/regular-file backward-scan readers (file_lines/pipe_lines/pipe_bytes),
  truncation detection, locale-aware quotearg diagnostics, glibc getopt_long
  emulation (PERMUTE/POSIXLY_CORRECT/RETURN_IN_ORDER), GNU 9.4 help/version.
- Verification gates: `cargo build`, `cargo test`, `cargo clippy -- -D warnings`, `cargo fmt --check` — all green.
- Differential evidence vs GNU coreutils 9.4 `tail`: 400/400 randomized fuzz
  cases + ~90 hand-picked cases byte-identical (stdout/stderr/exit); follow
  modes verified live (-f append, -F rotate/recreate, --pid termination,
  fifo follow, polling fallback, missing-file retry, multi-file headers).

## Contract

- Provides:  `tail`
- Depends on:  
- Interconnect hook: `tools-sigmaos.sh`

## Connection status

- Part of the SigmaOS multi-repository component ecosystem; single `main` branch per repository.
- Cross-component wiring is declared in `COMPONENT.toml` ([contract] provides/depends_on) and exercised through `tools-sigmaos.sh`.
- Gaps and next milestones are tracked in `COMPONENT.toml` ([maturity]) and the project wiki.

## AI agent rules for future development

See `AGENTS.md` — it is the authoritative rule set (build/test gates, no-unsafe, AAA tests,
GPL-3.0-or-later, SigmaOS identity, no upstream references, fail-fast, secure defaults).

<!-- sigmaos-whats-next:begin -->

## What's next

- **Declared maturity:** `Implemented`
- **Test evidence:** cargo test
- Harden edge cases, extend differential tests against the reference behavior, and wire the component into the ISO image / dependent suites.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

<!-- sigmaos-whats-next:end -->
