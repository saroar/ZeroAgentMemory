# How ZeroAgentMemory makes decisions

The project owner stewards the local release candidate and makes final decisions on scope, merges and releases. Contributors can propose changes, reproduce issues and review work independently. This document describes the review process for the project as it grows.

## Technical decisions

1. Describe the user need, alternatives, tradeoffs, migration path and a test that would demonstrate success. Open a [public issue](https://github.com/saroar/ZeroAgentMemory/issues/new/choose) for a feature proposal. Keep security reports [private](SECURITY.md).
2. Invite feedback from affected users and independent reviewers. Give particular attention to scope isolation, offline operation, retention and recovery.
3. Record the decision, rationale and material objections in the change discussion. Update the [architecture](ARCHITECTURE.md) or [roadmap](ROADMAP.md) when the decision changes either.
4. If participants disagree, the owner explains the decision or defers it with the evidence still needed. Anyone can reopen the discussion with new evidence.

## Review and release

- A maintainer checks the patch against its stated purpose, acceptance tests and documentation. Security-sensitive changes need an independent reviewer. A contributor cannot independently approve their own security change.
- Review dependency and automation updates for necessity, provenance, licensing, new permissions and lockfile changes. Keep automatic merging disabled for sensitive changes.
- Resolve blocking findings and repeat affected checks. State remaining risks. The owner decides whether to merge.
- Keep the core freely available under [Apache-2.0](LICENSE) and usable locally without an account. Follow the [release gates](ROADMAP.md), record changes in the [changelog](CHANGELOG.md) and obtain explicit owner approval before publishing artifacts or packages.

The owner can delegate specific responsibilities to maintainers. Record the role, its scope and any changes here. People with a personal interest in a conduct or security report should identify the conflict and seek an uninvolved reviewer.
