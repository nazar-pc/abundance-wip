# Intermediate shards: findings and proposed order of work

This page is part of a [handover](README.md). It is the result of looking at the book and at the code for what is needed
to run intermediate shards, on `main` at 4bf0c5d (2026-12-30).

Findings were checked in the code by reading it, no test was written for them. What isn't listed under
[decisions](#decisions) is a proposal. Paths of crates are relative to `crates/node/`.

## Decisions

By the maintainer on 2026-12-30:

- **A replaced shard block implies replaced segments**, also if the fork has no segment in their place. This has to be
  fixed, see [below](#a-segment-of-an-abandoned-shard-block-gets-confirmed).
- **All references of a shard chain are on one beacon chain.** A fork of the beacon chain forks its shards too. Shards
  don't wait for confirmation of the beacon chain blocks they reference.
- **References to the beacon chain:** from 2 to 8 beacon chain blocks with a slot below the one of the shard block must
  come after the referenced block. Producers reference the one with 3. See [below](#references-to-the-beacon-chain).
- **`entropy_injection_delay` stays at 15 slots** (2026-12-31). It limits the lead of a private timekeeper and with it
  several attacks.
- **No buffering of blocks that may be invalid.** A shard block that arrives before a beacon chain block or
  Proof-of-Time outputs that it depends on isn't kept. Getting it again is up to the sync layer.
- **The first block of a shard** is computed by every node from the shard index and the beacon chain block that created
  the shard, the genesis block for the initial shards. How shards are added later is open.
- **Fork choice** (2026-12-31): the heaviest chain on all chains, the one seen first if several have the same weight.
  Retargets measure the retarget interval before the last one, which is confirmed. So on forks that a node accepts,
  blocks with the same block number have the same weight, and the database can follow the longest chain. This is a
  consequence of the design and not a rule of its own.
- **A parent shard has to compare the weight of chains of its child shards** (2026-12-31), with `BlockWeight`.
  `shard_confirmation_depth` is much larger than `block_confirmation_depth`, so forks there can contain retargets.
- Shard blocks take the solution range from the beacon chain block they reference, so blocks with the same block number
  can still differ in weight if they reference both sides of a retarget. **Decided** (2026-12-31) not to handle it, it
  only matters when forks are almost equally heavy. Shifting retargets by the maximum reference depth doesn't help, forks
  can be on both sides of any beacon chain block. Taking the range from the beacon chain block that the shard's own
  confirmed ancestor references would, but was rejected: ranges of shards and the beacon chain would no longer be nested,
  and parents would need the header of that ancestor to check a child shard's block header.
- **The slot worker doesn't choose between shards** (2026-12-31). A composite `BlockProducer` will contain producers for
  different kinds of shards and decide which ones to use for the solutions of a slot.
  Each producer gets all solutions (`Arc<[FarmerSolution]>`) and picks one it can use. `seal_block` is `AsyncFnOnce`, it
  has to become callable several times for this.
- **Inclusion of shard blocks** in the beacon chain waits for a small delay, possibly in slots, so that short forks of
  shards mostly stay out of it. Details are postponed together with the light client.

## References to the beacon chain

The rule, its reasons and the numbers are in the book (PRs 1082 and 1083). The names `min_beacon_chain_reference_depth` and
`max_beacon_chain_reference_depth` are not in `ConsensusConstants` yet, they come with verification of shard blocks.

**Proof-of-Time:** an injection block can be between the referenced block and the shard block, so the referenced block
alone doesn't always decide the Proof-of-Time outputs. Decided (2026-12-31): shards use the Proof-of-Time chain of the beacon chain,
so the outputs are compared with it rather than derived from the referenced block. If the inclusion rule for child
blocks requires a lower slot than that of the parent block, the parent always knows these outputs.

Proof-of-Time only changes if an injection block is replaced by one at another slot, after its entropy took effect. A
block at the same slot injects the same entropy at the same slot. `honest_network.py` simulates 24 nodes with random
delays and no attacker:

| Mean delay | Replaced | Replaced by a block at another slot |
|------------|----------|-------------------------------------|
| 0.5 s      | 0.8%     | 0%                                  |
| 1 s        | 1.3%     | 0.4%                                |
| 2 s        | 3.0%     | 1.9%                                |

`reference_distance.py` uses the same network with an attacker and has the numbers of the book. With 1 s to 3 s of mean
delay, requiring exactly the depth that producers reference as the minimum invalidates 0.03% to 0.2% of honest
shard blocks. The other scripts give all
nodes the same delay, which underestimates how often blocks are replaced by chance.

Producers reference depth 3 while 2 to 8 are allowed, because the depth can change in both directions later. Shard blocks
that become invalid for any reason (`reference_limits.py`), with 1 s to 3 s of mean delay:

| Producers reference | Allowed | Without attacker | With attacker |
|---------------------|---------|------------------|---------------|
| 2                   | 2 to 6  | 0.03 to 0.34%    | 1.0 to 1.3%   |
| 3                   | 3 to 6  | 0.03 to 0.23%    | 2.2 to 2.3%   |
| 3                   | 3 to 8  | 0.03 to 0.23%    | 0.4 to 0.5%   |
| 3                   | 2 to 8  | up to 0.01%      | 0.4 to 0.5%   |

What was considered and dropped:

- **The newest beacon chain block at least 90 slots older**, with an `entropy_injection_delay` of 94 slots. The
  referenced block then always decides Proof-of-Time, and about as many shard blocks are lost (`reference_age.py`,
  `injection_delay.py`). But a private timekeeper keeps a lead of up to 89 slots after an injection rather than 10.
- **Starting the injection delay some blocks after the injection block:** changes nothing, the last one of these blocks
  decides the slot then.
- **A limit in slots:** it has to be long enough for natural gaps between beacon chain blocks (about 200 slots), and
  then it is too long otherwise.
- **Requiring exactly the newest beacon chain block that is at least 11 slots old:** an attacker with 30% of the space
  that publishes beacon chain blocks late invalidates another 15 to 16% of shard blocks.
- **Leaving the lower limit to producers:** in a simulation of one shard, an attacker that references the best beacon
  chain block lowers its own share of shard blocks by about 3 points, but honest farms also lose 2 to 3 points more of
  their blocks (`reference_policies.py`).

The scripts are in [simulations](simulations). `reference_rules.py` compares other rules.

## Findings

### A segment of an abandoned shard block gets confirmed

The beacon chain drops a segment of a shard only if a later block in the shard confirmation window includes a new
segment of the same shard with the same or a lower local segment index (`surviving_shard_segment_roots()` in
`ab-client-consensus-common/src/super_segments.rs`, and the book's `Consensus/Sharding/Sharded_history.md`). A
shard that replaces the block without including another segment isn't noticed:

1. A farm uses one valid solution for an intermediate shard block with a made-up segment, and the beacon chain includes
   it. It can't know that the segment is wrong.
2. Honest nodes of the shard replace the block. Their fork has no segment, because the shard has no complete one yet.
3. The made-up segment is confirmed after `shard_confirmation_depth` blocks and becomes a part of global history.
4. The real segment with this index comes later. The shard has to include it, and `check_beacon_chain_shard_segments()` rejects it
   with `ShardSegmentAlreadyConfirmed`. Once blocks have to be included without gaps, nothing of the shard can be
   included anymore.

The shard only avoids it by completing the real segment within the window, about 120 KiB for each block with 1080
blocks. An intermediate shard block has about 2.7 KB for each leaf shard block, so it takes about 48 leaf shards.

Tracking which included blocks are on the current chain of the shard solves it for segments of intermediate shards.
Leaf shard headers don't reach the beacon chain, so for leaf shards the body of an intermediate shard block also has to
say that segments included earlier are gone. The format can't express that today, `OwnSegments` has at least one root.

### The best block of a shard has to be able to go back

If the beacon chain block that a shard block references is replaced, the shard continues from its last block with a
valid reference, usually at a lower block number. `persist_block()` can't do that, a new best block always has the block
number of the previous one plus one. `ChainInfoWrite::set_best_block()` is for this, see part 2 of step 5 below.

It is needed on a single node without networking too. Every database instance loses its newest blocks on a restart
independently of the others, so a shard can come back with references to beacon chain blocks that don't exist anymore.

With the fork choice by total weight, the best block could also be lower than the highest one without any reference
being replaced. That needs a lot in the database: stored weights, a best block separate from the highest one, and
confirmation by the highest block. **Decided instead** (2026-12-31, idea of the maintainer): shift the source of
retargets by the confirmation depth. Forks then share it, blocks with the same block number have the same
solution range on all of them, and the longest chain is the heaviest one.

- At block `n`, measure the interval before the last one: `next_solution_range` is the solution range of block
  `n - retarget_interval`, adjusted by the slots from block `n - 2 * retarget_interval` to `n - retarget_interval`. This
  needs `retarget_interval >= block_confirmation_depth`, so 200 blocks and not 180. The dev chain uses 90, so its
  database doesn't get larger from looking back two intervals.
- Adjusting the current solution range by a delayed measurement corrects twice for the same change. With 200 blocks of
  delay and an interval of 180, block times then swing between about 6 and 28 slots and don't settle
  (`simulations/retarget.py`).
- The cost is that the solution range reacts one interval later. The growth by a factor of 4 for each retarget at launch
  takes twice as long too.
- The rule has no feedback: the measured range times its slots only depends on the space during that interval, so the new
  range doesn't depend on earlier ranges and swings can't amplify. The exceptions are small: the limit of a factor of 4,
  and forks wasting more wins when blocks are frequent. With space that changes all the time, block times stay in nearly
  the same bounds as today (`simulations/retarget_swings.py`). Recovery after a large loss of space takes twice as long:
  14 instead of 7 hours after losing 90%.
- A node that syncs from scratch may see forks deeper than the confirmation depth, there weight still matters.

Going back to a lower best block is then only needed for shards, and comes with import of shard blocks.

### Other things that break with more than one chain

- **Slot worker:** `claim_slot()` skips a slot if the best beacon chain block is at that slot or later, which would also
  stop shard blocks for it, and collects checkpoints for the beacon chain block body. Both belong in the beacon chain
  block producer.
- **Segments of leaf shards on intermediate shards:** `check_beacon_chain_shard_segments()` can't be used there. It needs
  the segments that earlier blocks of the same chain included, which the database only has for the beacon chain. And its
  rules are about beacon chain blocks: after the shard confirmation window, it continues from super segments. An
  intermediate shard isn't at the pace of the beacon chain, so a segment can leave the window before it is in a super
  segment, and then the check rejects the next, valid one. **Decided** to leave it for the light client of
  leaf shards.
- **Headers of included blocks** are not in memory once the beacon chain block is written, only `shard_segment_roots`
  are. A small record for each included block can be kept next to them in `BeaconChainBlockDetails`.
- **State root of native contracts:** `Contract::code()` contains the file, line and column of the contract, and
  `NativeExecutor::new_storage_slots()` stores it in the state. So a state root with it would change with unrelated
  edits.
- **Address allocator of the beacon chain:** `system_address_allocator()` is `Address::NULL` for shard 0 on purpose, but
  `new_storage_slots()` deploys an allocator there regardless.

## State

Bodies of beacon chain and intermediate shard blocks have no transactions, so no untrusted code runs there. System
contracts or plain functions of the node are enough, the RISC-V VM and storage proofs can wait for leaf shards. An empty
state, as on the beacon chain today, is enough for the first version of intermediate shards.

This stays true as long as the state is small, since every block stores all of it and the minimum size of the database
doesn't include it. So balances of farmers must not be there.

## Proposed order

1. Refactoring without changes in behavior: checks that all shards share, the import flow, and a function for the values
   that apply to the child of a beacon chain block. The slot worker, shard blocks and light clients all need the latter.
2. Fixtures of sealed blocks with valid solutions, used for whole beacon chain blocks first.
3. Selection of solutions for each chain and sealing of several blocks.
4. Retargets that only depend on confirmed blocks, so that the longest chain is the heaviest one.
5. Verification and import of intermediate shard blocks, including going back to a lower best block in the database, then
   building and production.
6. One intermediate shard in the dev node. It works without networking: with one intermediate and one leaf shard, every
   solution is valid on all chains.
7. The light client of child shards in the beacon chain, together with inclusion of real blocks in the builder.
8. Pieces of shard segments in farmer RPC (`unimplemented!()` today). Has to be there before shard segments get into
   super segments.
9. Shard assignment, rotations and limits in the node, then networking and sync.

**Decided** (2026-12-31), step 5 in parts that are reviewed one by one, the first two are
merged:

1. Verification: block 0, the reference rule and `IntermediateShardBlockVerification`, with whole sealed blocks in tests.
   **Decided** (2027-01-01): Proof-of-Time outputs up to the future slot of a shard block have to be verified before its
   verification starts, which sync has to take care of, for example by requesting missing checkpoints from the node that
   sent the block. Verification never computes them: `UnknownProofOfTime` means that they were missing and to try again,
   `InvalidProofOfTime` that the block is invalid. After a restart, the outputs have to be loaded from stored beacon chain
   block bodies. Without checkpoints, a slot can only be checked from both ends if its seed and output are both known.
2. Database: `ChainInfoWrite::set_best_block()`, merged. It makes a lower block
   the best one, the blocks above it stay known as a fork.
   - **Decided** (2027-01-01, idea of the maintainer): blocks that became invalid aren't removed. The first version did
     that, and had to write them again once the beacon chain switched back, which complicated writes and replay.
   - Final blocks stay final: limits for forks and confirmation count from the highest block.
   - The next block that is higher than the best one becomes the best block, so it can be several block numbers higher.
   - The lower best block isn't recorded on disk. After a restart, the longest chain is the best one again.
   - It was compared with a simple model in 1000 random runs with restarts, delayed writes and the minimum database size.
     That test isn't in the repository.
3. Import: `IntermediateShardBlockImport` on `claude/intermediate-shard-import`, in review. Each shard kind has its own
   import, since leaf shards have user transactions. What all kinds share is in `shared.rs`, and the checks against the
   beacon chain that leaf shards need too are in `child_shard.rs`. `BlockVerification` is one trait for every shard kind.
   - Shard blocks can only reference beacon chain blocks that are imported already. Blocks at depth 2 or more are usually
     imported long before. Sync has to import the beacon chain first anyway, since shard blocks need its super segments.
   - **Decided** (2027-01-01): only the reference and Proof-of-Time outputs depend on the best beacon chain, and both are
     cheap to check. Block import repeats these two checks right before it persists a block, holding a lock that
     `update_best_block()` also takes, so no change of the beacon chain can be missed. Expensive checks must stay in
     concurrent verification only, it exists so that blocks are verified in parallel.
   - `update_best_block()` has to be called every time the best beacon chain block changes and when a shard is opened. It
     makes the highest block that is valid with all its ancestors the best one, also on a fork.
   - **Decided** (2027-01-02, expected by the maintainer): a longer valid fork becomes the best chain right away, not only
     with its next block, so nobody produces on a shorter chain in the meantime. Without an attacker, a node never needed
     this in 520 simulated days with 2 s of delay, and about once in 25 days with 3 s. With an attacker that has 30% of
     the space and does selfish mining on the beacon chain, 2 to 5 times a day for each shard, for about 10 s
     (`simulations/shard_forks.py`). It doesn't take a beacon chain that switches back and forth: often the fork was an
     ordinary one that stayed valid while blocks of the best chain didn't.
   - A block can be valid on a beacon chain fork where its parent isn't: the referenced block can be too recent for the
     parent, but not for the later slot of the block. So if the parent of a block isn't on the best chain of the shard,
     its ancestors are checked too, down to the best chain.
   - The archiver catches up if the best block went back before it was initialized.
   - Not done yet, needed for running a shard (step 6): after a restart, load Proof-of-Time outputs from stored beacon
     chain block bodies into `PotVerifier`, from the slot of the oldest shard block that isn't final on. Otherwise,
     `update_best_block()` goes back further than necessary after opening. Blocks that it can't check count as invalid.
4. Block builder, block producer and the composite `BlockProducer`.

Block 0 has the values of the beacon chain block that created the shard where it has them (slot, Proof-of-Time outputs,
timestamp), references that block, and is like the genesis block of the beacon chain otherwise: the placeholder
solution, a zero seal, an empty body, and a zero parent root and MMR root.

It can't reference a block at depth 3 like other shard blocks. The genesis block has no earlier block, and blocks before
one that adds a shard don't know the shard yet. So the first shard block needs 2 more beacon chain blocks, about 24 s.
Producers reference the block at depth 3, or the one that the parent references if that is more recent, as long as its
depth is at least 2. The latter also helps after beacon chain reorgs.

A shard block that is already confirmed on its shard can still become invalid in a very deep beacon chain reorg. The
shard can't continue then and has to be synced again, like a chain that followed an abandoned fork for too long.
Shards and the beacon chain have about the same pace, so this takes a beacon chain reorg of nearly
`block_confirmation_depth` blocks, or a shard that was much faster than the beacon chain. **Decided** to only leave a
`TODO` for it (in part 2 or 3), a similar recovery mechanism will probably be needed for other cases too.

**Decided** (2027-01-02): this replaces the `TODO` above. All nodes of the shard would be stuck at the same time, and there would
be nobody to sync from. With a depth of 200 blocks on all chains, an attacker with 30% of the space that tries all the time
gets one given shard stuck about once in 8000 years, but one of 1000 shards about once in 60 years
(`simulations/shard_finality.py`). Instead, shards confirm blocks at `child_shard_block_confirmation_depth` (300), and the
reference of block `n` must be at least 206 beacon chain blocks after the one of block `n - 299`. Then every beacon chain
block that a confirmed shard block depends on is confirmed too.

- The book part is on `claude/shard-confirmation-depth`, in review. The code is not written yet: the constants, the check in
  verification, and a confirmation depth for each database instance and archiver instead of one for all.
- Rejected: refusing such beacon chain reorgs, since nodes only know some shards and would end up on different beacon
  chains. More complex: going back locally, which needs to undo segments too.

Production comes before inclusion, unlike in [client database](client-database.md#what-to-work-on-next). Intermediate
shard blocks don't depend on being included, while inclusion without real blocks could only be tested with made-up ones.

Steps 1 to 3 are merged. The import flow was left out of step 1 until intermediate shards need it, so that the
abstraction has two users. Step 4 is merged too. To run a farmer in a container without IPv6, add
`--listen-on /ip4/127.0.0.1/tcp/0`.
