# AGENTS.md — SigmaOS-tail

## Build & Test

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

## Rules

- No unsafe code (`#![forbid(unsafe_code)]`).
- No hardcoded secrets — env vars or secret manager only.
- GPL-3.0-or-later. SigmaOS identity only; no upstream project references.
- Single `main` branch; tests follow AAA pattern.
- Component manifest: `COMPONENT.toml`. Interconnect: `tools-sigmaos.sh`.
- NO DEMO & NO STUB — real working code only.
- Fidelity target: byte-identical observable behaviour vs the reference
  tool where applicable.

## Component notes

- tail(1)-compatible file tail printer
- Faithful GNU coreutils 9.4 port: tail.c engine (file_lines/pipe_lines/
  pipe_bytes backward readers, tail_bytes/tail_lines [+]NUM modes,
  dump_remainder/start_bytes/start_lines), -f/-F/--follow follow via
  inotify (wd->file hash, parent-dir watches for Follow_name, move/delete
  re-watch) with polling fallback (tail_forever fstat/recheck loop),
  --pid/--retry/--max-unchanged-stats/-s/-z options, obsolete
  `-NUM[blf]`/`+NUM` forms, xdectoumax suffix parsing, locale quotearg,
  glibc getopt_long port, GNU 9.4 help/version text.
- unsafe confined to src/lib.rs (libc FFI: inotify/poll/fcntl/lseek/
  fstatfs/stdio/locale/strtod); main.rs is forbid(unsafe).
- Differential contract: stdout/stderr/exit byte-identical to GNU tail
  9.4 across fuzz + hand matrices and live follow scenarios.

## Repository Skill

- Read `.agents/skills/sigmaos-tail-maintenance/SKILL.md` before changing code, tests, manifests, or documentation.
- Also load `~/.agents/skills/sigmaos-universal-component-maintenance/SKILL.md` (universal rules for all SigmaOS repos).
- Also load `~/.agents/skills/sigmaos-engineering-principles-extended/SKILL.md` (domain-specific rules).
- Also load `.agents/skills/sigmaos-debian-mint-parity/SKILL.md`, `.agents/skills/sigmaos-testing-and-verification/SKILL.md`, and `.agents/skills/sigmaos-docs-wiki-and-security/SKILL.md`.
