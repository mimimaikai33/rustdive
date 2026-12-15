# Contributing

RustDive presses buttons on a stranger's machine. That means changes have to be
reviewable — not that they have to be big. A one-liner with a test is welcome; a
rewrite without a reason is not.

## Before you start

Open an issue first for anything larger than a fix. Not to slow you down, but
because this project has one rule that rules a lot out: **numbers only when they
are measured.** If your change claims to be faster, it needs a number from
before. Better to settle that first than to lose a pull request.

## Setup

```
git clone https://github.com/mimimaikai33/rustdive
cd rustdive
bash scripts/check.sh
bash scripts/package.sh
```

`cargo build` alone is not enough to *use* it: the Accessibility grant attaches
to the program's signature, and an ad-hoc signed binary has a different identity
on every build, so the grant is gone each time. `package.sh` signs with a
Developer ID if one is in your keychain, otherwise with a local certificate it
creates on first use.

Two gotchas worth knowing before they cost you an hour:

- **Use the rustup toolchain, not Homebrew's.** With Homebrew's `rustc`,
  `cargo build --target x86_64-apple-darwin` fails with "can't find crate for
  `core`", because Homebrew's sysroot ships only the host target. Universal
  builds need `~/.cargo/bin/cargo`.
- **The bundle is not the CLI.** The binary inside the bundle is called
  `rustdive-cli`, and it is the one that has the grants. Typing and speech only
  work through the service, because TCC asks the process that posts the event.

## What must be green

```
bash scripts/check.sh
```

That runs `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`
and `cargo test --workspace`. The GitHub workflow in `.github/workflows/ci.yml`
runs the same three, and it is **disabled**: this account does not receive
runners, so every push would show a red X for a reason that has nothing to do
with the change. `check.sh` is the check that counts until that is fixed.

## How decisions are made here

- **Fail closed.** When it is unclear whether an action worked, do not act —
  ask. A silent success is worse than a visible failure.
- **No silent fallback.** When an assertion cannot be checked, the run stops.
  Anyone who disables a check says so in the commit message.
- **Comments explain why.** The code says what happens.
- **No new dependency without need.** The core has 26 crates in the lock file,
  and that is on purpose. A dependency you can replace with 40 lines is one too
  many.
- **English.** Code, comments, output and documentation are English, so that a
  reader anywhere can work on this. Numbers are written with a decimal point.

## Doing one thing well

If you find three bugs, send three pull requests. A review of one change is
worth more than a review of three bundled ones — and an unreviewable pull
request is a dead pull request.

## Security

Do not report a vulnerability in an issue. The way to do it is in
[SECURITY.md](SECURITY.md).

## License

By contributing you agree that your contribution is licensed under Apache-2.0.
