# Areas other than the client database

Work that was postponed because it belongs to a larger change, and decisions that aren't in the repository. The
postponed items come from work lists of 2026-11-23 to 2026-12-02, and each was checked against `main` at 16d911ce.

## Shard blocks in consensus

- **Builder:** the beacon chain block builder includes no intermediate shard blocks (`TODO` in
  `crates/node/ab-client-block-builder/src/beacon_chain.rs`).
- **Headers of child shards:** beacon chain verification doesn't check headers of included intermediate shard blocks,
  like continuity of block numbers and parent links (`TODO` in
  `crates/node/ab-client-block-verification/src/beacon_chain.rs`). The maintainer decided that these checks belong to a
  light client of each child shard that a node of the parent chain runs, not to the body parser. Only limited checks of
  consistency can live in bodies. What happens with forks of a child shard across several beacon chain blocks is open.
- **Shard segments at the intermediate level:** `check_shard_segments()` and `derive_super_segment_for_block()` in
  `ab-client-consensus-common` are for the beacon chain. Which rules apply to segments of leaf shards in intermediate
  shard blocks isn't implemented.
- **Highest local segment indices of shards** belong to beacon chain state, so that a node that Snap syncs can verify
  them (`TODO` in `crates/node/ab-client-database/src/state/segments.rs`).

## Node

- **Task management:** `crates/node/ab-node/src/cli/run.rs` spawns the archiver, the Proof-of-Time source, the slot
  worker, the farmer RPC worker and others with `tokio::spawn()` and drops their handles. Only the client database
  worker is watched. If another task fails or ends, the node keeps running without it. The same goes for the timekeeper
  thread, which only logs its error, and for the slot worker, which leaves its loop if it doesn't find the entropy of a
  shard rotation. This was postponed until there is a common way to manage tasks. A failed write to the database has to
  stop the node, which it does now.
- **Placeholder loop:** the task in `run.rs` that drains notifications uses `select!` in a loop without a `complete`
  branch. It panics once all three streams end, which can only happen on shutdown or after another task failed.
- **Proof-of-Time slots after a reorg:** `last_slot_sent` in `crates/node/ab-client-proof-of-time/src/source.rs` only
  increases, so slots that a reorg of the Proof-of-Time chain replaces aren't sent again. It was left for when
  networking exists.
- **Tests of whole block verification:** the tests of `ab-client-block-verification` cover single checks. Nothing runs
  `verify_stateless()` or `verify_sequential()` on complete blocks, because it needs sealed headers with valid
  solutions. The same fixtures are missing for the order of block import notifications and the slot worker.
- **Maximum block size:** beacon chain verification uses a constant of 5 MiB until chain state exists (`TODO` in
  `crates/node/ab-client-block-verification/src/beacon_chain.rs`). Blocks from other nodes have to be checked before
  they are parsed, once they can arrive over the network.

## Execution and wallet

- **Slots of transactions:** transactions are to declare the slots they read and write. The transaction pool doesn't
  know about slots yet (`TODO`s in `crates/execution/ab-transaction-pool/src/lib.rs`). This comes with execution of
  blocks.
- **Clear signing:** helpers for it in the wallet's payload decoder wait for something that uses them. The contracts
  skill explains the idea.
- **Composing payloads at runtime:** `TransactionPayloadBuilder` works for payloads that are known when code is written.
  Something like a GUI needs a safe API to compose them at runtime. No design was found that is clearly better:
  - assigning output indices automatically had three prototypes. The last one tied handles of outputs to the builder
    with lifetimes, so that wrong use didn't compile. It was dropped, because the builder already reports these mistakes
    at runtime, and the API got harder to use;
  - a constant generic for the number of outputs doesn't work if it is only known at runtime.

## Merkle trees

- **Sparse tree with updates:** a version that keeps intermediate nodes and updates leaves efficiently (`TODO` in
  `crates/shared/ab-merkle-tree/src/sparse.rs`). State needs it: today a root is computed from all leaves.
- What state trees will look like, according to the maintainer: the tree of all contracts has a dense range at the
  offset of its own shard, ranges with more gaps than entries from other shards, and scattered entries. The tree of one
  contract has few entries, mostly without neighbors. Optimizations should be measured on these. The skill has the same
  description, and that merging lanes was rejected.
- Hashing trees of several contracts together in batches was decided against.
- Tiny sparse trees are out of scope for optimizations.

## RISC-V

- **The instruction fusion prototype is dropped.** It saved 1 to 3% of dispatches for about 21,000 lines, measured
  before threaded dispatch existed. It is on `claude/interpreter-codegen-on-main` and doesn't apply to `main` anymore.
  Fusion as such isn't rejected, the maintainer may work on it in a separate session.
- **Counting dispatches** was dropped with it. Without fusion it is about 100 lines, if exact numbers are needed for a
  change.
- **Extra compiler flags for contracts** are an option of the builder in `ab-contracts-tooling`. Environment variables
  for them were rejected, callers decide where values come from.

## Decisions not recorded elsewhere

- **Contract state isn't parsed**, and `State::write()` accepts any bytes. Only the contract can write its own state, so
  invalid state can only come from unsound code in the contract itself. No checks are to be added.
- **Types of `#[slot]` and `#[tmp]` arguments must be written the same way** in all methods of a contract. An alias of
  the same type is rejected by the macro, and the error is clear enough.
- **Retrieving a single piece from piece caches** goes through the code for batches. A dedicated lookup needs about 8
  times the code for the same behavior on the network.
- **Domain separation outside of Merkle trees:** two analyses found no place that needs it. This was before block
  sealing and farm commitments changed.
- **Lints and errors that only hit users who write unusual code** aren't worth fixing.
- **Findings that need an unsound caller** or a bug elsewhere to matter aren't worth fixing either. Findings with impact
  in normal use are, like the farmer that plotted all sectors at an outdated history size.

## Small things

- The guest target doesn't check code of `ab-merkle-tree` behind its `alloc` feature in CI. Cargo drops the feature
  there, since the crate is its own dev-dependency: https://github.com/rust-lang/cargo/issues/17704. The maintainer
  decided to wait for a fix in Cargo.
- By-value iteration over arrays keeps a second copy on the stack, reported as
  https://github.com/rust-lang/rust/issues/166627. Nothing has to change here once it is fixed.
