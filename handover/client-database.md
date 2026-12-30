# Client database and running shards on it

This page is part of a [handover](README.md). What came out of the work on `ab-client-database` from November and
December 2026 that is not documented in the repository, and what is left to do.

How the database works is documented and not repeated here:

- crate documentation of `ab-client-database`: format, replay, worker, opening and closing of shards, design
  constraints, minimum size;
- documentation of `ClientDatabaseOptions`: the lifecycle of a block, orphaned blocks, retention;
- the book's `Consensus/` chapters: confirmation, shards, rotations and parameters.

References to code are to `main` at 16d911ce (2026-12-28). Paths of crates are relative to `crates/node/`, paths of
pages to `website/book/src/Consensus/`. Statements are marked where it matters:

- **decided**: the maintainer decided it;
- **not discussed**: found while writing this, the maintainer hasn't decided anything about it;
- **analysis**: reasoning that was neither decided nor tested;
- everything else was checked in the code or measured.

## Contents

1. [Start here](#start-here)
2. [What to work on next](#what-to-work-on-next)
3. [Running shards in the node](#running-shards-in-the-node)
4. [Gaps in the database that sharding will hit](#gaps-in-the-database-that-sharding-will-hit)
5. [How much space shards need](#how-much-space-shards-need)
6. [State and the ephemeral page groups](#state-and-the-ephemeral-page-groups)
7. [Decisions and rejected alternatives](#decisions-and-rejected-alternatives)
8. [Known limitations that were accepted](#known-limitations-that-were-accepted)
9. [Testing and CI](#testing-and-ci)
10. [What should move into the repository](#what-should-move-into-the-repository)

## Start here

All database work is merged, nothing is pending on a branch:

| PR   | What it did                                                                               |
|------|-------------------------------------------------------------------------------------------|
| 1005 | Frees temporary page groups once blocks in them are below the retention horizon           |
| 1008 | Limits the pieces that farmer RPC recreates to the retained segments                      |
| 1010 | Reuses freed page groups only once the writes in front of the freeing finished            |
| 1011 | Size bounds of blocks, and rejection of beacon chain blocks above the maximum block size  |
| 1012 | Minimum size of the database, orphaned blocks budget, committed links, stored best number |
| 1014 | One page group header and one next page group entry for all kinds, one `Segments` item    |
| 1016 | Database instances of several shards on one storage backend                               |

`ab-node` opens only the beacon chain and ignores `OpenedClientDatabase::closed_shards`. Nothing calls
`open_intermediate_shard()` or `open_leaf_shard()` outside of tests.

## What to work on next

The main track is getting intermediate shards to run. Most of it isn't database work, and several parts wait for
protocol decisions that the book marks with `TODO` comments.

**Decisions needed first.** Each has a `TODO` on the page given:

- the fork choice rule (`Blocks/Confirmation.md`, `Security.md`);
- which beacon chain blocks a shard block can reference, what happens to shard blocks when that beacon chain block is
  replaced, and which fork a shard prefers (`Sharding/Shard_blocks.md`);
- how Proof-of-Time outputs of a shard block are checked before a beacon chain block has checkpoints for its slots
  (`Sharding/Shard_blocks.md`);
- which blocks of child shards can be included: depth, continuity, solutions and seals (`Sharding/Shard_blocks.md`);
- how the number of shards increases and how a new shard starts (`Sharding/Shard_hierarchy.md`);
- how nodes sync (`Archival_history/Retrieval_and_storage.md`, `Security.md`).

The fork choice rule, the references to beacon chain blocks and sync also affect the database, see
[below](#gaps-in-the-database-that-sharding-will-hit).

**Then, roughly in this order** ([Sharding](sharding.md#proposed-order) has a newer proposal, with production first):

1. Real intermediate shard blocks in the beacon chain block builder (`ab-client-block-builder/src/beacon_chain.rs`), and
   checks of their headers in verification (`ab-client-block-verification/src/beacon_chain.rs`). Both have a `TODO`, and
   so has a super segment that gets too many segments. Until step 2 this can only be tested with made-up blocks.
2. Production, import and verification of intermediate shard blocks. `ab-client-block-authoring`,
   `ab-client-block-builder`, `ab-client-block-import` and `ab-client-block-verification` only implement the beacon
   chain.
3. Shards in `ab-node`: joining, rotation, limits, the initial number of shards from the chain spec (`TODO` in
   `ab-node/src/cli/run/chain_spec.rs`). The farmer RPC server needs chain info of every live shard. It hits
   `unimplemented!()` for pieces of shard segments, so this has to be done before they get into super segments.
4. Networking and sync of shards. Without them a joined shard has nothing to import.

**Small tasks that don't wait for anything:**

- `tests::repeated_shard_segments_are_not_new` takes 146 s under Miri in CI, see [Testing and CI](#testing-and-ci).
- The size of a `--tmp` database as an argument, like on the farmer (`TODO` in `ab-node/src/cli/run.rs`).
- A fast path in `ancestor_header()` when the descendant is the best block (`TODO` in `ab-client-database/src/lib.rs`).

## Running shards in the node

**Decided** behaviour:

- The next shards are joined ahead of a rotation if space allows (see `Sharding/Shard_assignment.md`).
- The node has options that limit the number of shards, with defaults like 4 leaf shards and 2 intermediate shards. The
  size of the database is a separate, hard limit. The database layer doesn't know about the options.
- If the database is too small for the configured limits, the node warns when it starts. If a shard can't be joined
  early, it warns. If an assigned shard can't be joined at all, it is an error, since the farmer misses a substantial
  part of the rewards.
- Leaving is lazy. The shard a farm rotated from stays open until its space is needed for another one, so there is up to
  one idle shard for each active one. The farm may return to it soon, and meanwhile it helps others to sync.
- After a restart, the node joins every shard it has data of, within its limits. Otherwise a crash of many nodes at once
  could leave a shard with nobody to sync from.
- A shard stops when its instance is dropped, there is no `stop()` method. "A shard" will also include networking, sync
  and so on, so the database instance will be one of several things that go away together.

What to know about the database API when implementing it:

- An instance closes only when **all** its handles are gone. Clones held by the archiver, block producer or RPC server
  keep it open. Until all tasks of a shard are finished, opening the same shard again fails with `ShardAlreadyOpen`, and
  its space isn't available for another one. Opening a different shard next to it only needs capacity.
- A leaf shard holds its intermediate shard open, and several leaf shards can share one. A handle of the intermediate
  shard can't be obtained from the leaf shard, so the node has to keep its own. An idle leaf shard also occupies its
  intermediate shard, which counts towards the limit.
- Page groups of closed shards are in the same queue as all other free page groups, at its back when they are closed.
  Page groups freed later go behind them. So the data of a closed shard is overwritten after one pass through the free
  space, even if there is newer free space. A shard that is kept for later has to stay open, and after a restart shards
  should be opened soon.
- Opening is refused with `InsufficientCapacity` if the shard doesn't fit next to the open ones. After a restart, open
  assigned shards first, then the rest in the order of `closed_shards` until something doesn't fit.
- `closed_shards` is only roughly ordered by the last write. The order comes from page group headers, which a shard
  writes only when it enters another page group. So a quiet shard that was open until the crash can come after a busy
  one that was dropped earlier. **Decided** to be good enough.
- `closed_shards` can list a leaf shard without its intermediate shard, because the page groups of the latter were
  reused. The intermediate shard then has to be opened first and starts empty. (Follows from the code, no test.)
- Opening replays the logs of the shard in the caller's task, other instances keep writing meanwhile.
- `ClientDatabaseShardOptions` takes a genesis block builder. **Decided** to keep it for now, although shards probably
  don't need one: they start from beacon chain state, so their first block could be inserted directly.

## Gaps in the database that sharding will hit

**Not discussed**, except where stated.

### A shard with old data can't be Snap synced

`persist_block()` accepts a block without a known parent only as the first block, while the best block is block 0. In
any other case a block above `best_number + 1` fails with `MissingParent`. So a shard that is joined again with old data
can only continue block by block from its old best block. That works while other nodes still have the blocks in between.
After a longer absence it doesn't, and there is no way to discard the data of one shard and start over. An instance that
followed an abandoned fork for more than `block_confirmation_depth` blocks is stuck in the same way.

The same applies to a beacon chain that was offline for long, but there the whole database can be formatted again with
`ab-node format-db --force`, which loses all shards. With shards it becomes common, since a farm can return to a shard
at any time. Possible ways out: a method that opens a shard without its old logs, or accepting a block without a parent
on top of existing data and starting the temporary log over. Snap sync of the beacon chain also has no verifiable source
of the highest local segment indices of shards yet (`TODO` in `ab-client-database/src/state/segments.rs`).

### The fork choice is fixed to block numbers

A block at `best_number + 1` always becomes the best block, on any fork. Everything else is a fork block. The book
leaves the rule open. Its safety argument assumes a rule that prefers the chain that took more plotted space, which
counting blocks doesn't do once forks retarget to different solution ranges. Any other rule has to change
`persist_block()` and `BlockTree`, which keep the best chain at fork offset 0 and assume that a new best block adds
exactly one block number. Replay also goes by block number, but takes the last block written at the highest one, so
after a restart the best block can be on another fork.

### Shard blocks that a beacon chain reorg makes invalid

The database confirms blocks of a shard after `block_confirmation_depth` blocks of that shard, the same number for every
shard, and then rejects forks there. If shard blocks turn out to be invalid because the beacon chain block they
reference was replaced, they can only be reverted above that depth, and only by a longer fork. Whether this can happen
depends on the undecided rule for references.

### The minimum size grows with the maximum block size

The maximum block size is expected to increase, and will come from beacon chain state. `open()` refuses a database below
the minimum. So after an increase, nodes with a database of the old minimum size don't start until it is enlarged. The
size isn't stored in the database, so extending the file should be enough (**analysis**), but `ab-node` has no command
for it. The beacon chain needs the value before it can read its own state, so it uses a constant
(`BEACON_CHAIN_MAX_BLOCK_SIZE` in `ab-node`), **decided** so. The same 5 MiB is a second constant in
`ab-client-block-verification`.

## How much space shards need

Minimum sizes with the default size options of `ab-node`, 5 retained segments (the value for chains other than the dev
chain, only used in tests so far) and blocks of up to 5 MiB on every chain, in page groups of 256 MiB. Each row changes
one value of the first one. The values with production consensus constants (the ones from the book, commented out in
`chain_spec.rs`) were computed with `min_num_pages()` for this record. The last row is the golden value of the `ab-node`
tests. In `--dev` mode a database needs 2240 MiB.

| Options                              | Beacon chain   | Intermediate shard | Leaf shard  |
|--------------------------------------|----------------|--------------------|-------------|
| Production constants                 | 99 (24.75 GiB) | 44 (11 GiB)        | 44 (11 GiB) |
| `retained_segments` 2 rather than 5  | 99             | 39                 | 39          |
| Orphaned blocks budget 1 GiB, not 4  | 86             | 32                 | 32          |
| Maximum block size 1 MiB             | 71             | 34                 | 34          |
| Maximum block size 10 MiB            | 140            | 57                 | 57          |
| `shard_confirmation_depth` 720       | 91             | 44                 | 44          |
| Dev chain constants, without `--dev` | 70 (17.5 GiB)  |                    |             |

What a node needs in total, with production constants:

| Chains                                                                        | Page groups | Size      |
|-------------------------------------------------------------------------------|-------------|-----------|
| Beacon chain, one intermediate and one leaf shard, the minimum for a farm     | 187         | 46.75 GiB |
| The same while the shards of the next rotation are joined (200 of 360 blocks) | 275         | 68.75 GiB |
| Beacon chain, 2 intermediate and 4 leaf shards, the suggested defaults        | 363         | 90.75 GiB |

What dominates:

- **Beacon chain:** three terms make up most of the 99 page groups.
  - About 36 are blocks. They are kept `2 * block_confirmation_depth + shard_confirmation_depth` deep plus a slack for
    crashes, about 1700 blocks of the maximum size, for the shard segment roots in them. Header lookups need about half
    of that depth. Keeping the roots without the blocks would save about 15 page groups, it wasn't explored.
  - 33 are the permanent log, mostly super segment headers of up to 10 PiB of history of all shards.
  - About 22 are orphaned blocks: the budget, and up to 196 blocks that can go over it.
- **Shards:** orphaned blocks take about 20 of the 44 page groups, 16 of them for the budget. Blocks of the retained
  segments take about 17. Every instance gets the full budget, a smaller one for shards was not considered.
- **`retained_segments`** can't be smaller than what farmers need: farmer RPC serves pieces of only that many segments,
  and sectors take half of their pieces from the last `recent_segments`. Without another source of pieces, plotting
  fails once history is longer. The dev chain uses 2 to keep its database small, so plotting there can fail this way
  too.
- The archiver recreates its current segment from blocks after a restart. This is one reason to keep the blocks of a
  whole segment more than needed otherwise. Storing its partial segment would allow keeping fewer blocks, it wasn't
  explored.
- Page groups of 64 to 128 MiB suit small databases with 5 MiB blocks. Below that, space wasted at the end of page
  groups dominates.

`MAX_SHARDS` bounds the highest local segment indices of shards, although there will be far fewer shards for a long
time. The real number is only known from the chain. It costs about 5 page groups on the beacon chain, **decided** to
accept.

## State and the ephemeral page groups

Nothing is designed yet. These are the maintainer's plans and constraints so far:

- Only roots of state entries are kept in RAM, for any chain. When there are too many, the lowest levels of the tree are
  dropped from RAM, and transactions carry longer proofs.
- How many levels a node keeps isn't consensus, only an agreement between clients, since proofs are attached to
  transactions.
- Every transaction declares the slots it reads and writes. So the roots a block changes are bounded by a multiple of
  its body size, which makes them fit into the size bound. Blocks store roots of changed contracts then, rather than
  `system_contract_states` as today.
- Recently used state entries go into a third kind of page group, "ephemeral". It is a pure cache that can be dropped at
  any time and uses page groups that are free otherwise. It isn't urgent before smart contracts, and the format will
  follow how state is handled in memory.
- Snap sync that stores all roots would fill the temporary log. This is why storing only the upper levels of the tree
  looks better.

Open questions for that design (**analysis**):

- Roots aren't monotonic, unlike the highest local segment indices of shards, which replay merges by taking the maximum.
  Roots also differ between forks. So what is persisted has to be as of a confirmed block, with changes per block on
  top.
- Whatever is written once and still needed must be written again before its page group is freed. For a large set of
  roots that is a burst of writes in front of blocks in the single worker, so it has to be spread out and included in
  the size bound.

What already fits (**analysis**):

- Free page groups hold nothing that `open()` needs, as long as a finished write is on disk (PR 1010). So a cache can
  use them. Page groups of closed shards are the exception, a cache would overwrite their data.
- Admission of shards counts free page groups as available, so cached page groups must be given up immediately.
- Cached entries can be verified against roots in RAM. They need no sequence numbers, links or replay, and the cache
  starts empty after a restart. `StorageItemPageGroupHeader` and the free page groups can be reused, `LogStream` can't.

## Decisions and rejected alternatives

The code documentation says what was built. This is why, and what not to propose again. The maintainer decided
these or accepted designs that contain them.

**Write path and freeing**

- **Writing blocks on shutdown** was implemented and dropped, the crate documentation says why.
- **Writing only confirmed blocks** is not the default, only what happens when the orphaned blocks budget is exceeded.
- **No waiting on the write path to make freeing safe.** Draining all writes before a page group is taken was proposed.
  Instead, page groups carry the submission index of the write that freed them, in one queue. Waiting is only needed
  when free page groups run out.
- **Free page groups are reused oldest first** as basic wear leveling.
- **Headers after the last page are written again with every base block move, unconditionally.** Tracking where each
  header was last written was built first. It was more complex and had gaps in Snap sync.
- **No storage items that only commit.** Every temporary storage item has the link to the last permanent one instead. A
  separate commit item for each permanent page would have let Snap sync outgrow the size bound. A batch of headers that
  ends exactly at a page boundary isn't committed until the next block, on purpose.

**Format**

- **No version bump while the format is unreleased** (`CONTRIBUTING.md` says so too). Copilot flagged it.
- **Item checksums are 16 bytes** to fit the committed link into the 64-byte descriptor, one BLAKE3 block.
- **One enum of variants for all kinds.** Constants for shared variants next to an enum for each kind were rejected as
  disconnected and fragile. A wrong kind now fails to decode.
- **Next page group entries stay.** Finding the next page group by the link in its header would save a page for each
  page group, but a stale header in a free page group could then continue the log.
- **Headers are packed as whole pages of a fixed number of entries.** Packing more tightly gains about 2% and makes page
  boundaries depend on history.
- **Orphaned blocks are counted per page group** and recorded in the next temporary page group header. Tracking them by
  block root, or per height for as long as they are on disk, was more complex and had gaps after restarts.

**Shards**

- **One worker and one channel for each instance.** A single channel was considered: `futures::channel::mpsc` has a
  guaranteed slot for each sender, which tokio's channel doesn't. It would need a mutex around the sender, explicit
  close messages and a guard for cancelled opening, and gain nothing in speed.
- **Shards open from their parent**, not from a separate handle of the worker. So the hierarchy is checked by types, and
  no additional public type is needed.
- **No record of stopped or joined shards on disk.** Shards are found from page group headers. A shard that was dropped
  shortly before a crash comes back as a closed shard, and the node decides what to do with it.
- **Found shards are not replayed when the beacon chain opens**, that would be too slow.
- **Which page groups of a closed shard are stale is approximated** in `closed_logs_page_groups()`. It takes the newest
  temporary page group header and the ones since the log start that it records, and keeps everything from the earliest
  log start among them. An exact answer needs to read the logs of all closed shards, and following even older headers
  would keep every page group. The approximation only loses data of a shard if a crash lost a write in front of the page
  group of its base block.

**Size**

- **No margin on top of the computed minimum**, and nothing about sizes is recorded in the database.
- **Overestimates are fine** if they keep the formula simple and the documentation mentions them.

## Known limitations that were accepted

- **Nothing can be replayed:** if no temporary page group header is accepted, an instance starts empty, including its
  permanent log, and logs an error. **Decided** that the node still starts, the data is synced again.
- **A failed write stops the worker**, and the node with it. A failed read of a block is only returned to the caller as
  `ReadBlockError`, although the crate documentation calls read errors fatal too.
- **System contract states are not in the minimum size.** They are empty today, see the `TODO` in
  `ab-client-database/src/page_group/temporary/block.rs`.
- **Power loss with a volatile write cache** can lose writes that were reported as finished. Reusing freed page groups
  relies on finished writes being on disk. `open()` then starts from an older header, or the instance starts empty.
  **Decided:** there is no `fsync`, lost data is synced again.
- **A reopened node is behind** by up to `soft_confirmation_depth` blocks and the writes in flight, or by up to
  `block_confirmation_depth` blocks and the writes in flight while orphaned blocks exceed their budget.
- **The database is limited to 16 TiB** by `u32` page numbers (`TODO` in `ab-node/src/storage_backend.rs`).

## Testing and CI

**Miri time.** Tests of one binary run one after another under Miri, so the largest binaries decide how long the job
takes. In the run of 16d911ce on Linux x86-64, `ab-client-database` took 1565 s and the unit tests of
`ab-core-primitives` 1654 s. The job took 36 minutes. History of `ab-client-database` in the same job:

| When                                                       | Seconds | Tests that ran |
|------------------------------------------------------------|---------|----------------|
| Before database instances of shards (2026-12-10)           | 986     | 98             |
| With them, before the slowest tests were ignored           | 1414    | 118            |
| After 11 tests were ignored (2026-12-14)                   | 1057    | 107            |
| 16d911ce (2026-12-28), all binaries are slower in this run | 1565    | 109            |

`tests::repeated_shard_segments_are_not_new` alone takes 146 s, more than the "minute or two at most" that
`CONTRIBUTING.md` allows. All others take less than 50 s. Making it smaller or ignoring it is the obvious first step.
After that, splitting it helps more than ignoring more tests, with a line `ab-client-database: storage_backend_adapter`
in `.github/miri-test-partitioning.txt`. These tests take about 420 s of it. `ab-core-primitives` finished even later in
this run, so the job only gets much shorter if both are split.

**Durations of single tests can be read from CI logs**, there is no need to run Miri locally for it. Tests of a binary
run in sequence and each line of the log has a timestamp, so the difference to the previous result of the same binary is
the duration. Output of binaries is interleaved, so filter by the names of the tests first. The list of names must be
from the same commit: the time of a test that is missing in it gets added to the next one. `JOB_ID` is the last number
in the URL of the job. The argument of the script is the number in the `running N tests` line of the binary, 186 for
`ab-client-database` in this run.

```bash
gh api "repos/nazar-pc/abundance/actions/jobs/$JOB_ID/logs" > job.log
cargo test --package ab-client-database --lib -- --list | sed -n 's/: test$//p' > test_names.txt
```

```python
import datetime, re, sys

names = set(open("test_names.txt").read().split())
lines = open("job.log", encoding="utf-8", errors="replace").read().splitlines()
time = lambda line: datetime.datetime.strptime(line[:26], "%Y-%m-%dT%H:%M:%S.%f")
# The number of tests in the binary, ignored ones included
previous = next(time(line) for line in lines if line[29:] == f"running {sys.argv[1]} tests")
durations = []
for line in lines:
    match = re.match(r"test (\S+) \.\.\. ok$", line[29:])
    if match and match[1] in names:
        durations.append(((time(line) - previous).total_seconds(), match[1]))
        previous = time(line)
for seconds, name in sorted(durations, reverse=True)[:20]:
    print(f"{seconds:7.1f} {name}")
```

**Crash tests.** `test_utils` has a storage backend that can hold, tear and fail writes (`Fault`). The most useful
scenario is a lost write in front of a later one that reached the disk, since writes finish in any order. The bugs fixed
in PR 1010 and at the end of PR 1016 had this shape. `Fault::Tear { num_pages: 0 }` loses a write completely.

## What should move into the repository

Nothing at the moment. The parts that stay true were merged in PR 1075: a skill with rejected proposals and plans for
state, documentation of database instances of shards, `TODO`s for the first two gaps and for running shards in the node,
times of tests from CI logs, and two rules for `CONTRIBUTING.md`. Only the numbers, the other gaps and the order of work
are left here.
