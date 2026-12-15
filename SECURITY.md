# Security

RustDive drives a machine. A bug here is not a crash, it is an action nobody
wanted. That is why this file is near the top of the repository and not in an
appendix.

## Reporting

Use GitHub: the **Security** tab, **Report a vulnerability**. That opens a
private advisory — private by default, and it stays private until a fix exists.
Do not open a public issue for a vulnerability.

There is no bug bounty and no SLA. There is one commitment: a report is
acknowledged, and a bug that allows an action without consent is fixed before
anything else.

## What counts as serious

- An action is executed without the human having granted it.
- The gate can be bypassed, bent, or flipped to "allow" when in doubt. It is
  built fail-closed; any deviation from that is a finding.
- A synthetic input does not carry the agent tag, or a human input is treated as
  agent input. Both invert the precedence rule.
- The journal can be altered without breaking the BLAKE3 chain.
- Something leaves the machine that the documentation does not name. At runtime
  there is no network and no telemetry; the only outbound paths are the
  embedding endpoint (local unless you point it elsewhere, see below) and the
  timestamp request while signing a build.
- A program can be granted Accessibility or Screen Recording without a user
  dialog.

## Outbound traffic, precisely

Nothing opens a connection at runtime unless you ask for it:

- **Embedding endpoint.** `127.0.0.1:11434` by default. `RUSTDIVE_EMBED_URL`
  can point it at another host — that is a deliberate feature for running the
  model on your own machine across a tailnet. If you set it, element labels (the
  visible text of your windows) are sent there. `rustdive status` names the
  endpoint.
- **Signing.** `codesign --timestamp` asks Apple's timestamp service while
  *building* a release. Not at runtime.

## Prompt injection

Text on screen can instruct a model. RustDive has no language model in the
decision path for this reason among others, but when an external model is
plugged in, injected instructions are the most likely attack, not a theoretical
one.

Prompt injection through window content is a welcome report when it can force an
action without `--confirm`. It is a real finding, not a "won't fix".

## What this project will not do

- Ship a certificate that other people sign with. A published self-signed
  certificate is a key that lets anyone sign a binary that inherits existing
  grants on other machines.
- Remove a quarantine attribute on the user's behalf. That is not verifying, it
  is disabling the check.
- Add telemetry, crash reporting, or a field that phones home. If that ever
  changes, it changes here first, in this file, before it changes in the code.
