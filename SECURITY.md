# Security policy

ZeroAgentMemory is under development. No public release has been verified for production use. Use synthetic data for evaluation. The [threat model](THREAT_MODEL.md) lists intended controls and their tests. The [work plan](PLAN.md) tracks incomplete work.

## Reporting a suspected vulnerability

Use [Report a vulnerability](https://github.com/saroar/ZeroAgentMemory/security/advisories/new) on GitHub to contact the maintainers privately. You can also open the repository’s **Security** tab and choose **Report a vulnerability**. Do not put vulnerabilities or sensitive material in public issues, discussions or pull requests. If you cannot access the form, request a private contact without disclosing details.

Include the affected revision, platform, impact and minimal steps using an isolated temporary store. Keep real records, secrets, customer data, machine paths, database files and raw logs out of the report. Avoid changing real data to demonstrate impact.

The maintainer should reproduce the issue in isolation, acknowledge the report privately, assess affected versions, record a regression test, obtain independent review and coordinate a fix and publication date with the reporter. Document affected versions, mitigations and upgrade steps in an advisory before closing the report.

## Checks before distribution

- Verify the pinned [CI workflow](.github/workflows/ci.yml) and [dependency monitoring](.github/dependabot.yml) on the intended hosts. Check the [Actions page](https://github.com/saroar/ZeroAgentMemory/actions) for the exact revision being evaluated.
- Run `cargo audit -D warnings` and `cargo deny check` with current advisory data. Regenerate the [source inventory and notices](THIRD_PARTY.md) on the build host. Reconcile nested notices, generated Unicode data and native SQLite. Retain the evidence with the candidate.
- Run the pinned [CodeQL workflow](.github/workflows/codeql.yml) for Rust and Python. Enable secret scanning, [push protection](https://docs.github.com/en/code-security/how-tos/secure-your-secrets/prevent-future-leaks/enable-push-protection) and private vulnerability reporting. Verify the scanned revision, review alerts and confirm that the maintainers receive private reports.
- Record independent security review and per-platform tests. Publish checksums with the approved release and document the signing identity and verification process. Keep local test artifacts separate from distributed releases.

## Operating assumptions

The launcher controls access. Use an owner-only directory on a trusted local filesystem. A caller with unrestricted shell or filesystem access under the same account is outside the MCP isolation boundary. Do not mount an active store on a network share. Do not grant deletion capability unless the agent needs it.

Keep compilation and dependency downloads separate from the offline runtime. Review lockfile and native library changes deliberately. Run vulnerability and license checks against the final lockfile. Test with fabricated credentials only. See [PRIVACY.md](PRIVACY.md) for retention limits and response to accidental disclosure.
