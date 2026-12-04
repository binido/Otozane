---
name: prepare-otozane-pr
description: Prepare an Otozane pull request, including checking issue scope, inspecting the final diff, and recording regression and platform evidence.
---

# Prepare an Otozane PR

1. Read the issue and check recent `main` commits and related pull requests for overlapping work. Link any prerequisite PR and state what remains if this change implements part of the issue.
2. Read the final diff from the PR base. Check that the code, tests, and docs match the behavior being claimed. Keep moving code and changing behavior separately reviewable where possible.
3. For a bug regression test, show the old behavior failing and the fix passing when both can be run. Record commands, fixtures, and platform results. Note when a test body, hardware scenario, or platform remains pending.
4. Draft the description from the [template](../../../.github/pull_request_template.md). Start with what the user gains. Use a Conventional Commit subject and keep release or publication actions within the authorized scope.
5. Verify review comments against the current diff. Resolve confirmed defects and explain findings that do not apply. Recheck the affected paths after changes.
