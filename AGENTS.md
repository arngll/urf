# Agent Instructions

Read [CLAUDE.md](CLAUDE.md) in full before starting any task: it holds
the workspace's rules, and they apply to every agent.

This workspace uses **bd** (beads) for issue tracking.  Run `bd prime`
for full workflow context.

## Quick Reference

```bash
bd ready                # Find available work
bd show <id>            # View issue details
bd update <id> --claim  # Claim work
bd close <id>           # Complete work
```

## Non-Interactive Shell Commands

Shell commands like `cp`, `mv` and `rm` may be aliased to `-i`, which
hangs waiting for input.  Use `cp -f`, `mv -f`, `rm -f`, `rm -rf`;
`ssh`/`scp` with `-o BatchMode=yes`; `apt-get -y`.
