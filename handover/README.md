# Handover, December 2026

What a new session needs to continue the work of a long one that ran from October to December 2026. It only has what
isn't documented in the repository: open work, decisions, and proposals that were rejected. None of it ships, the
branch isn't meant to be merged.

| Page                                  | What it covers                                                                                    |
|---------------------------------------|---------------------------------------------------------------------------------------------------|
| [Client database](client-database.md) | The database, running shards on it, gaps that sharding will hit, sizes, state, Miri time in CI    |
| [Sharding](sharding.md)               | Decisions and findings about intermediate shards, a proposed order of work, simulations           |
| [Other areas](other-areas.md)         | Shard blocks in consensus, node tasks, execution, wallet, Merkle trees, RISC-V, tests of the node |

Read `CONTRIBUTING.md`, the skills in `.agents/skills/` and the book's `Consensus/` chapters first. They were extended a
lot since October, and most lessons of this session are in them.

## State

Everything the session worked on is merged, no branch of it is pending. Statements here were checked against `main` at
16d911ce (2026-12-28), unless they say otherwise.

The history before 2026-11-23 was not searched. Work lists from then on were recovered, and older items that were still
open are in them. The original design documents and notes are lost.

## What to work on next

1. **Sharding.** This is where the project is going (see the status update of 2026-12-24), and most open items belong to
   it. It starts with decisions that the book marks with `TODO` comments, see [what to work on
   next](client-database.md#what-to-work-on-next) and the newer [findings and order](sharding.md).
2. **Gaps in the database for shards.** A shard with old data can't be Snap synced, and the fork choice is fixed to
   block numbers. Both should be decided along with sync and the fork choice rule, see
   [gaps](client-database.md#gaps-in-the-database-that-sharding-will-hit).
3. **Chain state.** It doesn't exist yet and unblocks several items: the maximum block size, `recent_segments`, the
   highest local segment indices of shards for Snap sync.
4. **A fresh search for bugs and cleanups.** The last one was on 2026-11-26 and all its findings are resolved. Since
   then the database, block sealing, farm commitments, the replot schedule and Proof-of-Space changed a lot.
5. **Small things:** see [the database](client-database.md#what-to-work-on-next) and [other
   areas](other-areas.md#small-things).

## Branches on the fork

Two old prototypes that this session looked at and dropped from its work list are still there:

| Branch                               | State                                                                         |
|--------------------------------------|-------------------------------------------------------------------------------|
| `claude/interpreter-codegen-on-main` | Instruction fusion prototype, see [RISC-V](other-areas.md#risc-v)             |
| `claude/threaded-dispatch-table`     | Picks threaded handlers from a table, closed, only of interest for PGO builds |
