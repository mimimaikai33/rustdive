# Release

A list you work top to bottom. No marketing.

## One-time setup

- [ ] A Developer ID Application certificate in the keychain. Without it there
      is no stable identity, and without identity no grants that survive an
      update. `scripts/package.sh` falls back to a local `rustdive-dev`
      certificate — fine for your own machine, not for a release.
- [ ] A notarization profile in the keychain. Never put credentials in the
      repository, not even in a `.env`:

      xcrun notarytool store-credentials rustdive-notary \
        --apple-id "you@example.com" --team-id "ABCDE12345" \
        --password "app-specific-password"

      This needs an **active** Apple Developer membership. Without one,
      `notarytool` answers `403` with "A required agreement is missing or has
      expired", and `scripts/release.sh` correctly declines to notarize.
- [x] `LICENSE` is present (Apache-2.0, full text). `Cargo.toml` and `NOTICE`
      name the same license.
- [ ] Tools: a Rust toolchain (no Swift needed), plus `hdiutil`, `ditto`, `shasum`.

## Before cutting

- [ ] Raise `version` in `Cargo.toml` (`[workspace.package]`).
- [ ] `bash scripts/check.sh` — fmt, clippy, the whole test suite.
- [ ] Set the tag. A human does that, not a script.

## Cutting

```
./scripts/release.sh
```

Builds through `package.sh`, signs inside out, creates the `.dmg`, notarizes
and staples *if* a profile exists, rebuilds the zip, bakes the version into
`install.sh`, and writes `dist/SHA256SUMS`. `~/Applications` is left alone.

Without a notarization profile the artifacts carry `-unnotarized` in their
names. That is deliberate: nobody should ship an unverified image believing it
was checked.

## Publishing

```
bash scripts/publish.sh            # creates repo, topics and release; refuses an existing tag
bash scripts/publish.sh --dry-run  # everything except the network writes
```

`publish.sh` never overwrites an existing release tag. If `v<version>` is
already published it stops and names the tag: raise the version and cut a new
release (see Rollback).

## After publishing, by hand

- [ ] Download the `.dmg` on a **different account**, not by opening it from
      your own directory. Only a download carries the quarantine attribute, and
      only then does Gatekeeper actually ask.
- [ ] Run `install.sh` from the release URL and confirm it verifies the
      checksum and the signature before it installs.
- [ ] Run `doctor`, then perform one real task.
- [ ] Go through all four dialogs: Accessibility, Screen Recording, Microphone,
      Speech Recognition. Each one is a place where a stranger gives up.
- [ ] Trigger one native Safari page read and one Mail action; Safari metadata
      and Mail can show the Automation prompt and list RustDive under Privacy & Security.

## What notarization cannot do

It permits launching. It does not grant permissions. Accessibility and Screen
Recording are granted by a human in a system dialog, and no script can get ahead
of that. Anyone who works around it does not have a release, they have a finding.

## What never changes

`CFBundleIdentifier` and the Developer ID. The system's grants hang on both.
Changing either means every user re-grants everything. This is also written as a
comment in `packaging/Info.plist.in`.

## What is in the Info.plist, and what is not

Four areas, four keys:

| Area | Key | State |
|---|---|---|
| Microphone | `NSMicrophoneUsageDescription` | present |
| Speech recognition | `NSSpeechRecognitionUsageDescription` | present |
| Screen Recording | none | there is none; the dialog comes from the system |
| Automation | `NSAppleEventsUsageDescription` | present — Safari window/tab metadata and Mail scripting use Apple Events; page content and input use native AX/CGEvent, never JavaScript from Apple Events |

Adding `NSScreenCaptureUsageDescription` adds a key that does not exist. It has
no effect, but in a review it looks like a promise.

## Rollback

Withdraw a release, do not overwrite it: a second artifact under the same name
is verifiable for nobody. A new patch release with a raised version is the only
clean way back.
