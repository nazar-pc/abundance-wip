# Intermediate shards: findings and proposed order of work

This page is part of a [handover](README.md). It is the result of looking at the book and at the code for what is needed
to run intermediate shards, on `main` at 4bf0c5d (2026-12-30).

**Nothing on this page is decided yet.** Findings were checked in the code by reading it, no test was written for them.
Proposals wait for the maintainer's answers. Paths of crates are relative to `crates/node/`.

## Findings

### A segment of an abandoned shard block gets confirmed

The beacon chain drops a segment of a shard only if a later block in the shard confirmation window includes a new
segment of the same shard with the same or a lower local segment index (`surviving_shard_segment_roots()` in
`ab-client-consensus-common/src/consensus_parameters.rs`, and the book's `Consensus/Sharding/Sharded_history.md`). A
shard that replaces the block without including another segment isn't noticed:

1. A farm uses one valid solution for an intermediate shard block with a made-up segment, and the beacon chain includes
   it. It can't know that the segment is wrong.
2. Honest nodes of the shard replace the block. Their fork has no segment, because the shard has no complete one yet.
3. The made-up segment is confirmed after `shard_confirmation_depth` blocks and becomes a part of global history.
4. The real segment with this index comes later. The shard has to include it, and `check_shard_segments()` rejects it
   with `ShardSegmentAlreadyConfirmed`. Once blocks have to be included without gaps, nothing of the shard can be
   included anymore.

The shard only avoids it by completing the real segment within the window, about 120 KiB for each block with 1080
blocks. An intermediate shard block has about 2.7 KB for each leaf shard block, so it takes about 48 leaf shards.

Tracking which included blocks are on the current chain of the shard solves it for segments of intermediate shards.
Leaf shard headers don't reach the beacon chain, so for leaf shards the body of an intermediate shard block also has to
say that segments included earlier are gone. The format can't express that today, `OwnSegments` has at least one root.

### The best block of a shard has to be able to go back

If the beacon chain block that a shard block references is replaced, the shard continues from its last block with a valid
reference, usually at a lower block number. `persist_block()` and `BlockTree` can't do that, a new best block always has
the block number of the previous one plus one.

It is needed on a single node without networking too. Every database instance loses its newest blocks on a restart
independently of the others, so a shard can come back with references to beacon chain blocks that don't exist anymore.

### Other things that break with more than one chain

- **Slot worker:** farmers get the solution range of leaf shards (`to_leaf_shard()` in `ab-node-rpc-server`), but
  `claim_slot()` in `ab-client-block-authoring` uses the first solution for the beacon chain without checking its range.
  With one leaf shard in total both ranges are the same. The node can't check it either: the solution distance needs the
  farm commitments root, which is recomputed from the seal. The farmer could send it with the solution.
- **Sealing:** `BlockSignatureSenders` in `ab-node-rpc-server` only holds senders of one pre-seal hash, and
  `CachingProxyNodeClient` of the farmer forwards block sealing notifications through a `watch` channel, which only
  keeps the last one. Blocks of several chains can only be sealed one after another.
- **References to the genesis block:** `previous_super_segment_header()` returns `None` for block 1, the beacon chain
  handles this case separately. A shard block that references beacon chain block 0 would hit it.
- **Headers of included blocks** are not in memory once the beacon chain block is written, only `shard_segment_roots`
  are. A small record for each included block can be kept next to them in `BeaconChainBlockDetails`.
- **State root of native contracts:** `Contract::code()` contains the file, line and column of the contract, and
  `NativeExecutor::new_storage_slots()` stores it in the state. So a state root with it would change with unrelated edits.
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
4. Database: going back to an earlier best block.
5. Verification and import of intermediate shard blocks, then building and production.
6. One intermediate shard in the dev node. It works without networking: with one intermediate and one leaf shard, every
   solution is valid on all chains.
7. The light client of child shards in the beacon chain, together with inclusion of real blocks in the builder.
8. Pieces of shard segments in farmer RPC (`unimplemented!()` today). Has to be there before shard segments get into
   super segments.
9. Shard assignment, rotations and limits in the node, then networking and sync.

Production comes before inclusion, unlike in [client database](client-database.md#what-to-work-on-next). Intermediate
shard blocks don't depend on being included, while inclusion without real blocks could only be tested with made-up ones.

Steps 1 to 3 need no decisions.
