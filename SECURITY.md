# Security policy

Relay handles access tokens, refresh tokens, app passwords and bot tokens for real accounts, so we
take security reports seriously.

## Reporting a vulnerability

Please **do not open a public issue.** Report it privately through
[GitHub's private vulnerability reporting](https://github.com/Biwara-Solution/Relay/security/advisories/new),
or by email to **contact@biwarasolution.com** with "Relay security" in the subject.

Include what you found, how to reproduce it, and what an attacker could do with it. We will
acknowledge the report within a few working days, keep you informed while we fix it, and credit you
in the release notes if you wish.

## Supported versions

Relay is at 0.1. Security fixes go into a new release; only the latest release is supported, so move
your pin to it.

## What is in scope

- a secret (token, password, upload URL, webhook secret) reaching an error message, a log or a
  response;
- a request sent to a host other than the platform's (for example through a redirect or an upload
  URL the platform did not issue);
- a webhook signature or secret check that can be bypassed;
- a crafted image or platform answer that makes Relay use unbounded memory or time;
- a dependency with a known vulnerability that affects Relay.
