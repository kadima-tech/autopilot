# Security policy

## Reporting a vulnerability

Please do not report security issues in public issues, pull requests or
discussions.

Report them privately through GitHub: open the repository's **Security** tab
and choose **Report a vulnerability**. Include what you found, how to reproduce
it, and what an attacker could do with it. We will acknowledge the report,
keep you updated while we work on a fix, and credit you in the advisory unless
you ask us not to.

## Scope

Autopilot runs coding agents with access to source code, git credentials and
model provider credentials, so we are particularly interested in:

- ways around the API's authentication (`AUTOPILOT_API_TOKEN`, worker
  enrollment, run, lease and MCP client tokens);
- a run reaching repositories, files, credentials or network targets it was
  not granted;
- credentials leaking into logs, transcripts, git config, remote URLs or
  pull requests;
- weaknesses in how credentials are sealed to workers and devices
  (see [docs/worker-encryption.md](docs/worker-encryption.md)).

What an agent does with access you deliberately gave it is not a
vulnerability in Autopilot, but a way for it to exceed that access is.

## Supported versions

Autopilot has no stable release yet. Fixes go to `main`; run the latest
`main` or the newest published image.
