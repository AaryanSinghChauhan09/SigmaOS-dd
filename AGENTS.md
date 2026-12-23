# AGENTS.md — SigmaOS-dd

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

- dd(1)-compatible low-level file copy: faithful port of GNU coreutils
  9.4 dd.c — scanargs operand parser (if/of/conv/iflag/oflag/status/
  ibs/obs/bs/cbs/skip|iseek/seek|oseek/count with xstrtoumax suffixes
  bcEGkKMPQRTwYZ0 + B/iB two-suffix rule + recursive 'NxM' multipliers
  and the "0x zero multiplier" warning), EBCDIC/ASCII translation
  tables, conv={ascii,ebcdic,ibm,block,unblock,lcase,ucase,sparse,
  swab,noerror,nocreat,excl,notrunc,sync,fdatasync,fsync}, iflag/oflag
  symbol tables with private flag bits disjoint from O_*, iread/
  iread_fullblock/iwrite with O_DIRECT EINVAL workaround and sparse
  lseek, skip() lseek→SEEK_END→read fallback, conv=block/unblock
  record padding, swab carry byte, SIGINT/SIGUSR1(stats) handlers,
  human_readable stats (integer fast path + float fallback),
  status={none,noxfer,progress}, fd_reopen dup2-onto-0/1 semantics,
  output O_RDWR→O_WRONLY fallback + seek ftruncate, conv=excl/
  nocreat/notrunc open flags.
- Divergence: cleanup() skips the final close(0)/close(1) — unobservable
  in the CLI (process exits immediately) but keeps run() usable
  in-process for tests.
- Differential contract: stdout/stderr(minus xfer timing)/exit +
  output-file bytes byte-identical to GNU dd 9.4.

## Repository Skill

- Read `.agents/skills/sigmaos-dd-maintenance/SKILL.md` before changing code, tests, manifests, or documentation.
- Also load `~/.agents/skills/sigmaos-universal-component-maintenance/SKILL.md` (universal rules for all SigmaOS repos).
- Also load `~/.agents/skills/sigmaos-engineering-principles-extended/SKILL.md` (domain-specific rules).
- Also load `.agents/skills/sigmaos-debian-mint-parity/SKILL.md`, `.agents/skills/sigmaos-testing-and-verification/SKILL.md`, and `.agents/skills/sigmaos-docs-wiki-and-security/SKILL.md`.
