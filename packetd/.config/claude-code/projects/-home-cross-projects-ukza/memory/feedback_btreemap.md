---
name: prefer-btreemap
description: User prefers BTreeMap over HashMap generally — more space efficient and const-constructible
type: feedback
---

Prefer BTreeMap over HashMap generally. BTreeMap is more space efficient and can be constructed in a `const` context. Only use HashMap when there's a clear performance reason (very large collections with pure lookup workloads).

**Why:** HashMap has higher per-entry overhead and cannot be used in const contexts.

**How to apply:** When adding new map types, default to BTreeMap. When reviewing existing code, note HashMap as potential cleanup but don't refactor unless touching the code for another reason.
