---
name: tailwindcss
description: Select the correct Tailwind CSS guide when building or changing a project's interface.
---

# Select the Tailwind CSS guide

Check the target workspace's `tailwindcss` dependency in `package.json`.
Use the matching lockfile entry to resolve a version range. In a monorepo,
check the package that builds the affected stylesheet.

Read only the guide for the resolved major version using Skill Hub's
`skills_read` with the full URI.

- [Tailwind CSS 3](skill://skillhub/tailwindcss-3/SKILL.md)
- [Tailwind CSS 4](skill://skillhub/tailwindcss-4/SKILL.md)

If the version is ambiguous, ask which version to target. If neither guide
matches, report the gap instead of applying another major version's rules.
