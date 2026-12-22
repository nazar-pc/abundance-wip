# Post-quantum block sealing and farm commitments

This is a design record. It collects the motivation, the measurements, the flaws of the current design, the agreed
design and the alternatives that were rejected along the way, so that it can later be turned into documentation in the
book (`website/book`) and into a blog post. Step 1 of the [Implementation plan](#implementation-plan) is merged (PR
1021), step 2 is merged (PR 1024), step 3 is merged (PR 1025), the units step (farm commitments per identity and the
replot schedule) is merged (PR 1027), the first half of step 4 (the preparation branch) is merged (PR 1030), its second
half (the switch to WOTS+C seals) is merged (PR 1031), and step 5 was dropped.
Code references in [Current design](#current-design) point to upstream `main` at commit `c7c3c53` (which includes the
`ab-wots` crate from PR 1018), names in the new design match the code of step 2, 3, the units step and step 4, unless
stated otherwise (see the terminology note in [Terms](#terms)). The record was reviewed by an independent audit
(cryptography, consensus, accuracy and completeness), whose findings are incorporated.

After the step 4 branches were pushed, the design of what is assigned to a shard (a unit) changed: farm commitments
were per identity and history size, and are now per identity, with a protocol-fixed replot schedule replacing today's
sector expiration (see [Units and the replot schedule](#units-and-the-replot-schedule)). The unit design went through
two rounds of simulation and adversarial review before the maintainer decided on it, and is implemented as the units
step (see [Implementation plan](#implementation-plan)). The per-history-size design is kept below only where it
explains history: in [Current design](#current-design), its flaws and the
[Alternatives considered](#alternatives-considered).

After that, the identity hash was removed from the protocol (see
[Removal of the identity hash](#removal-of-the-identity-hash)). Sections written before describe keys derived from the
identity hash and `Solution::identity_hash`; that section says what replaced them.

Later still, the grace and the period entropy were removed from the replot schedule (see
[Removal of the grace and the period entropy](#removal-of-the-grace-and-the-period-entropy)). Sections written before
describe both; that section says what replaced them.

Where numbers come from:

- "measured": measured on the machine described in [Benchmarks](#benchmarks);
- "computed": exact calculation from the parameters (for example expected signing attempts);
- "estimate": calculation from a model or from other measurements, with the assumptions stated next to it;
- "simulated": result of the replot schedule simulation (Python, 300 farms with about 3 million sectors from genesis to
  history size 70,000, an integer replot point table instead of the square-root computation that was agreed later, the
  earlier grace in segments bounded by the point after next instead of the grace in beacon chain blocks alone, coverage
  formula checked against a piece-level Monte Carlo of `derive_piece_index`), or of the closed forms that it confirmed;
- everything else about the current code was checked in the code.

## Contents

1. [Motivation](#motivation)
2. [Current design](#current-design)
3. [Flaws of the current design](#flaws-of-the-current-design)
4. [Requirements and constraints](#requirements-and-constraints)
5. [Choice of WOTS+C](#choice-of-wotsc)
6. [New design](#new-design)
7. [Units and the replot schedule](#units-and-the-replot-schedule)
8. [What changes for farmers](#what-changes-for-farmers)
9. [Security analysis](#security-analysis)
10. [Alternatives considered](#alternatives-considered)
11. [Implementation plan](#implementation-plan)
12. [Open and unverified points](#open-and-unverified-points)
13. [Benchmarks](#benchmarks)
14. [References](#references)

## Motivation

Blocks are sealed by the farmer that produced the winning solution: the farmer signs the hash of the header without the
seal (the pre-seal hash) with an ed25519 key, and the public key hash of that key is the farmer's identity in every
consensus data structure (`Solution::public_key_hash`, `SectorId` derivation, shard assignment).

The seal binds the block contents to the owner of the solution. `Solution` only contains the public key hash, the
ed25519 public key itself is revealed in the seal of the farmer's first block. Someone who knows the secret key can seal
other block contents for that farmer's published solutions: a forger can produce blocks from someone else's winning
solutions with contents of its choice, taking over block production from the farmer that did the work.

ed25519 is broken by a large enough quantum computer (Shor's algorithm recovers the secret key from the public key),
and the public key is public after the first block. The rest of the consensus is already built from hash functions
only: proof of space, proof of time, Merkle trees, and the permissionless shard assignment, which was deliberately
designed without VRFs or elliptic curve cryptography for this reason (see the blog post from 2025-12-11 in
[References](#references)). The block seal is the last piece that isn't post-quantum. Plots are bound to the identity
through `SectorId` (the public key hash is its key), so changing the signature scheme later means replotting
everything.

Why now: the protocol isn't fully implemented yet, and this is part of normal future-proofing. The rest of the protocol
is already post-quantum, and recent news about elliptic curve cryptography weakening (especially curves that target
128-bit security) made it an easy decision (maintainer's words, to be expanded in the blog post).

Hash-based signatures only rely on the security of the hash function, which fits the rest of the design. Their downside
is size, and header size matters for light clients. The most compact hash-based option is a one-time signature, which
fits block sealing well: a key only needs to sign once per block that it seals.

While working on this, flaws of the shard assignment design were found (see
[Flaws of the current design](#flaws-of-the-current-design)), and the seal keys turned out to have to be committed in
the same structure as the values that drive shard assignment. The new design fixes both together. Committing seal
keys per identity and history size then exposed a third problem: keeping history fresh means plotting at ever new
history sizes, and every history size was a separate unit of shard assignment, so farms would end up spread over
hundreds to thousands of shards. Units became one per identity, with a replot schedule fixed by the protocol (see
[Units and the replot schedule](#units-and-the-replot-schedule)).

## Current design

### Block seal

- `BlockHeaderSealType` has a single variant, `Ed25519 = 0` (`crates/shared/ab-core-primitives/src/block/header.rs`
  around lines 494-516). `BlockHeaderEd25519Seal` is `{public_key: Ed25519PublicKey, signature: Ed25519Signature}`,
  32 + 64 bytes. The encoded seal is a type byte plus the seal, 97 bytes. `BlockHeaderSeal::MIN_SIZE` and `MAX_SIZE` are
  both `1 + BlockHeaderEd25519Seal::SIZE`.
- The signed message is the 32-byte pre-seal hash, BLAKE3 of all header bytes before the seal, including the full
  `Solution`. The seal is the last item of every header (beacon chain, intermediate shard and leaf shard) and enters
  the block root as a leaf.
- `public_key_hash()` of the seal is BLAKE3 of the ed25519 public key. That it matches `Solution::public_key_hash` is
  checked when headers are parsed (`check_seal`) and built, and `is_sealed_correctly` checks the signature (called from
  `crates/node/ab-client-block-verification/src/beacon_chain.rs` before `verify_stateless`, failures map to
  `InvalidSeal`). Today a seal can be checked on its own, without verifying the solution.
- Header sizes: beacon chain header 2762-2846 bytes (consensus parameters are variable), intermediate shard header 2785
  bytes, leaf shard header 2753 bytes (pinned in `crates/shared/ab-core-primitives/src/block/owned/tests.rs`). The seal
  is about 3.4% of a beacon chain header, the `Solution` is 2424 bytes.

### Sealing flow

- The node receives solutions from the farmer (`submit_solution_response` in `crates/node/ab-node-rpc-server/src/lib.rs`
  only forwards them), builds a block and asks the farmer to seal it with
  `BlockSealInfo {pre_seal_hash, public_key_hash}` (`crates/farmer/ab-farmer-rpc-primitives/src/lib.rs`). The farmer
  signs any pre-seal hash addressed to its public key hash
  (`crates/farmer/ab-farmer/src/single_disk_farm/block_sealing.rs`). The node waits up to 500 ms for the seal
  (`BLOCK_SEALING_TIMEOUT` in `crates/node/ab-client-block-authoring/src/slot_worker.rs`).
- The farmer trusts its node and the node trusts its farmer by design. Block production doesn't verify solutions, block
  import does that, and so does every other node.
- One solution can seal blocks on several chains in the same slot: the solution range is multiplied by the number of
  intermediate shards for intermediate shard blocks and by the number of leaf shards for leaf shard blocks
  (`SolutionRange::to_intermediate_shard` and `to_leaf_shard` in `crates/shared/ab-core-primitives/src/solutions.rs`),
  so a solution good enough for the beacon chain is also good enough for the farmer's intermediate and leaf shard.
- Slot notifications to the farmer (`SlotInfo`) carry the shard membership entropy and the number of shards.

### Sectors and shard assignment

The intent is described in the blog posts from 2025-12-11 and 2025-12-19 and in PR 476:

- Farmers are assigned to shards without registration. The plot has to be assigned to a shard unpredictably, so that
  targeting a specific shard requires replotting from scratch.
- The farmer derives a set of private values (2^20 of them), builds a Merkle tree over them and binds sectors to its
  root by including the root in the sector ID, which seeds proof of space encoding.
- On-chain randomness, updated periodically, together with the public key hash selects which value is used for shard
  assignment. When winning, the farmer reveals that value.
- What is assigned to a shard is the combination of public key hash, history size and root of commitments. It is
  capped at 65 TiB by `SectorIndex` being `u16` (2^16 sectors of `max_pieces_in_sector` pieces; `max_pieces_in_sector`
  is expected to rise over time). This cap is crucial for balancing farming power between shards. Mixing the history
  size in prevents inflating effective plot size by committing the same sector to several history sizes.
- Assignment should stay private: nobody else should be able to tell which shard a farmer will be assigned to.

The code:

- `SectorId::new(public_key_hash, shard_commitments_root, sector_index, history_size)` is
  `keyed_hash(public_key_hash, sector_index || history_size || shard_commitments_root)`, 42 bytes in one BLAKE3 block
  (`crates/shared/ab-core-primitives/src/sectors.rs` around lines 172-189).
- `SolutionShardCommitment {root, proof, leaf}` is part of `Solution`: `root` 32 bytes, `proof` 20 x 32 bytes, `leaf`
  32 bytes, 704 bytes in total, with `NUM_LEAVES = 2^20` and `ShardCommitmentHash::SIZE = 32` (there is a `TODO` to
  reduce it to 8 bytes).
- Leaves are consecutive 32-byte chunks of the BLAKE3 XOF keyed with `shard_commitments_seed` over the history size
  (`crates/farmer/ab-farmer-components/src/shard_commitment.rs`). The seed is `blake3::hash(secret_key)`
  (`crates/farmer/ab-farmer/src/single_disk_farm/identity.rs`), stored in plaintext in `single_disk_farm.json`, and
  `FarmerShardMembershipInfo {public_key_hash, shard_commitments_seed, history_sizes}` exists to send it to the node so
  that the node can sync onto the right shards.
- The shard and the leaf index both come from
  `keyed_hash(public_key_hash, shard_commitments_root || shard_membership_entropy || history_size)`
  (`derive_shard_index_and_shard_commitment_index` in `crates/shared/ab-core-primitives/src/shard.rs`). The revealed
  leaf is only checked against the root with a Merkle proof (in `verify_stateless_inner`, reached through
  `Solution::verify_stateless` and `verify_full` in `solutions.rs`). `verify_sequential` in `beacon_chain.rs` and
  piece verification build `SectorId` from `solution.shard_commitment.root` again.
- Shard membership entropy (16 bytes, `PotOutput::SIZE`) for block `block_number` comes from the proof of time of the
  beacon chain block below (`shard_membership_entropy_source` in
  `crates/node/ab-client-consensus-common/src/consensus_parameters.rs`):

  ```text
  entropy_source_block_number =
      block_number.saturating_sub(shard_rotation_delay) / shard_rotation_interval * shard_rotation_interval
  ```

  Production values are `shard_rotation_interval = 360` and `shard_rotation_delay = 180` blocks (the chain spec uses 36
  and 18 for testing). With 1-second slots and slot probability 1/10, blocks are about 10 seconds apart, so the rotation
  interval is about one hour and entropy is known about 30 minutes before it applies. Because of the saturating
  subtraction, blocks `0..delay + interval` all use the genesis proof of time (a constant), so the first rotation lasts
  540 blocks in production. The node syncs onto the shards the farmer will be assigned to ahead of time, within
  `shard_rotation_delay`.
- A sector plotted at `history_size` expires at a pseudorandom history size, uniform in
  `[history_size + min_sector_lifetime, 4 * history_size + min_sector_lifetime)` (`derive_expiration_history_size` in
  `sectors.rs`).
  Lifetime is measured in history size, not time. Assuming history grows at a roughly constant rate, sectors plotted at
  one history size live up to about three times the age of the chain at the time they were plotted, and about half that
  on average. `min_sector_lifetime` is 4 segments, and the expiration is drawn from the super segment root that contains
  segment `history_size + min_sector_lifetime` (`sector_expiration_check_super_segment_root` in
  `SolutionVerifyPieceParams`), so it is unknown when the sector is plotted at the current history size. Verification
  (`verify_piece_inner` in `solutions.rs`) checks that the history size isn't above the current one
  (`FutureHistorySize`) and that the sector hasn't expired; any history size up to the current one is accepted.
- Pieces of a sector come from `derive_piece_index` in `sectors.rs`: once history is longer than
  `recent_segments * recent_history_fraction.1 / recent_history_fraction.0` segments (50 with the production values),
  odd piece offsets in the first `2 * max_pieces_in_sector * recent_history_fraction` pieces pick from the newest
  `recent_segments = 5` segments below the sector's history size, so that `recent_history_fraction = 1/10` of every
  sector holds recent history; all other pieces are uniform over the sector's history.
- The farmer chooses the history size (`select_history_size` in
  `crates/farmer/ab-farmer/src/single_disk_farm/plotting.rs`): it reuses the highest history size it already used
  (`max_used_history_size`) unless that is about to expire, otherwise the current one. This keeps the number of history
  sizes, and so of units, down, but it is reference behaviour only, not a consensus rule.
- Simulated: today's rule replots about 0.69 of a plot per doubling of history (0.82 replot events per sector, since
  some sectors replot twice), at a replot rate of 1.18 (replots per segment times history size divided by sectors).

## Flaws of the current design

1. **ed25519 is not post-quantum**, see [Motivation](#motivation).
2. **Shard assignment becomes predictable after the first reveal.** The shard comes from
   `keyed_hash(public_key_hash, shard_commitments_root || shard_membership_entropy || history_size)`. The first solution
   from sectors plotted at a history size reveals `shard_commitments_root`, after which anyone can compute the shard of
   those sectors for every future rotation. The private values don't help, because the shard doesn't depend on them.
3. **The revealed leaf and its proof don't do anything yet.** They are only checked against the root, so 672 of the
   704 bytes of `SolutionShardCommitment` currently have no effect on consensus.
4. **Raw values as leaves.** Leaves are the private values themselves, so the first sibling in a revealed proof is the
   neighboring private value. Once the shard depends on the revealed value (the fix for flaw 2), this would leak the
   value of another position.
5. **Random leaf index.** The leaf is selected pseudorandomly among 2^20, so the same leaf can be selected again, and
   the 20-level proof is large. 2^20 was chosen to make repeats unlikely.
6. **The planned 8-byte nodes are not secure** once the shard depends on the revealed value: the farmer who builds the
   tree can embed hash collisions and get several valid values to choose from, see
   [Hash sizes and grinding](#hash-sizes-and-grinding).
7. **The shard commitments seed is a plain hash of the identity secret** without domain separation. Storing it in
   plaintext and sharing it with the node is intended and stays in the new design: the node needs it to follow the
   farm's shard assignment, and it reveals nothing beyond shard membership.
8. **Units multiply as history grows.** What is assigned to a shard is a farm at one history size. Keeping history
   fresh means plotting at new history sizes, each a new unit with its own shard draw, while a node can only follow 2-3
   shards. Simulated with today's expiration and `select_history_size`: a farm of about 1000 sectors has 756 distinct
   history sizes at history size 10,000 and 984 at 204,800; a farm of 16384 sectors has 2421 and 12977. Using older
   history sizes to limit units hurts retention of new history, and letting one unit span many history sizes naively
   breaks the 65 TiB cap (the same sector index plotted at many history sizes). Found while designing per-history-size
   seal keys, see [Units and the replot schedule](#units-and-the-replot-schedule).
9. **The farmer can choose what history to store.** Any history size up to the current one is valid, so a farmer can
   keep plotting old history sizes. A farmer can also plot at `current_history_size - min_sector_lifetime - 1`, where
   the expiration is already computable, and grind sector indices or identities for late expirations. Simulated with a
   cohort of 80% of all space doing that after a 5x space surge: 76% of all sectors replot within one 6% window of
   history at 4 times the surge history size, and 37% at 16 times.

## Requirements and constraints

These were stated or confirmed by the maintainer during the design discussion:

- Post-quantum security, 128-bit security level (see [Security level](#security-level) for what that means for each
  part), BLAKE3 as the hash function.
- Header size is the main cost to minimize.
- The farmer trusts its node and the node trusts its farmer. Blind signing by the farmer is expected. The node doesn't
  verify solutions before building a block: block import verifies them anyway, and verifying earlier would be wasted
  work and duplicated code.
- The 65 TiB cap per unit (a farm and history size today, an identity in the new design) is crucial for balancing
  farming power between shards. Anything the farmer can choose freely inside `SectorId` without affecting shard
  rotation would let a farmer plot an unbounded amount of space that is all assigned to the same shard. This is not
  allowed. With grace periods the effective unit size must stay below 2 x 65 TiB (relaxed by the maintainer to at
  most 2x in the earliest history, see [Genesis exception](#genesis-exception)).
- Few units per amount of space: one unit per 65 TiB on one identity, so that a farm's node can follow its shards.
- The plotted history is the only thing that retains the blockchain, so all history, old and new, must be consistently
  retained, and nobody may get a choice to store only a fixed subset or only old history. There must be no network
  spikes: no moments when many farmers, or a whole plot, replot at once. Farmers shouldn't replot too often: roughly
  half of a plot per doubling of global history. Averages over many farmers and sectors are what matters for
  retention. (Maintainer's rationale for random sector expiration, as a co-author of the Subspace specification.)
- Units must have independent shard draws even if an adversary picks identities carefully, and even for custom
  implementations that derive their secrets differently from the reference implementation (which derives everything
  from one identity secret).
- Shard assignment can't depend on seals: the node syncs onto the farmer's shards ahead of time. (In the new design
  assignment depends on `farm_commitments_root`, which from step 4 also commits to `seal_key_commitments_root`, a
  commitment fixed when the farm commitments of an identity are created and known to the farmer; only verification of
  an assignment needs a seal to recover it.)
- Someone plotting sectors under someone else's public key hash is not a concern: they do the work consensus
  participants are supposed to do and gain nothing, and there is no equivocation punishment that could be used to frame
  the owner of the public key hash.
- Replotting a few sectors is not a consensus concern, a farmer has thousands of sectors. Replotting and rewriting
  sectors is still much more expensive for the farmer than updating a small piece of state when a block is won.
- Plotting the same sector again at the same history size is rare. It is acceptable if avoiding it makes proofs larger
  or has other negative side effects, but if there is a cheap way to avoid it, it should be avoided. (In the agreed
  design seal keys don't depend on sectors or history sizes, so this no longer matters for key reuse.)
- The public key hash (renamed to identity hash in the new design) is used everywhere except the seal to keep those data
  structures fixed in size and ready for a
  change of the signature scheme. Signature schemes were considered interchangeable; tying the solution to properties
  of a specific scheme has to be taken into consideration (see [Seal type](#seal-type-and-interchangeability)).
- Consensus constants should be fixed, and per-block costs should not vary between farmers or be under a farmer's
  control.
- The chain is not live (no testnet), so breaking changes are fine. Changes are made in logical steps that are easy to
  understand and review.

## Choice of WOTS+C

### How WOTS+ works

A Winternitz one-time signature key consists of a number of secret values, each the start of a hash chain of `w - 1`
steps. The public key is a hash of all chain ends. To sign, the message digest is split into digits of `log2(w)` bits,
one per chain, and the signature contains, for every chain, the value `digit` steps from its start. The verifier
continues every chain for the remaining `w - 1 - digit` steps and checks that the chain ends hash to the public key.
Since hashing only goes forward, a signature reveals nothing about values before the revealed ones. On its own this is
insecure: a forger could increase digits by hashing revealed values forward. WOTS+ therefore adds checksum chains
whose digits decrease when message digits increase, so a forger would have to go backwards somewhere. Signing two
different messages with one key reveals values further back in some chains, which is why a key must sign only once.
Larger `w` means fewer chains (smaller signatures) and longer chains (more hashing).

### Why a one-time signature

Every block a farmer seals can use a fresh key, so a one-time signature is enough, as long as keys are committed in a
way the verifier can check and are never reused. One-time signatures are much smaller than stateless hash-based
signatures. Sizes from the respective specifications for comparison:

| Scheme | Signature | Public key | Notes |
|---|---|---|---|
| ed25519 (current) | 64 B | 32 B | not post-quantum, seal is 97 B |
| ML-DSA-44 (FIPS 204) | 2420 B | 1312 B | lattice-based |
| Falcon-512 | about 666 B | 897 B | lattice-based, floating point in signing |
| SLH-DSA-128s (FIPS 205) | 7856 B | 32 B | stateless hash-based, slow signing |
| SLH-DSA-128f (FIPS 205) | 17088 B | 32 B | stateless hash-based |
| WOTS+C, N16, W256 (chosen) | 265 B | recovered from the signature | one-time, hash-based, seal with key path is 589 B |

A WOTS+ or WOTS+C public key is recovered from the signature and the message, so only a commitment to it has to exist
somewhere, and with a Merkle tree over many keys only an authentication path has to be sent. That is what makes it
possible to bind seal keys to sectors through `farm_commitments_root` and `SectorId` without sending a public key (see
[New design](#new-design)).
What a block header actually carries is the 589-byte seal: the signature plus a key index and a 20-node path.

### WOTS+C

WOTS+C (from SPHINCS+C, see [References](#references)) removes the checksum chains of WOTS+. Instead, the signer tries
randomizers until the digits of `digest(randomizer, message)` sum up to a fixed target sum, and optionally until some
bits of the digest are zero. A fixed digit sum has the same effect as the checksum: increasing one digit would require
decreasing another, which means going backwards in a chain. This makes signatures smaller at the cost of signing
attempts, whose number is computed exactly from the parameters.

The implementation is the `ab-wots` crate (`crates/shared/ab-wots`), written from scratch, generic over the hasher and
SIMD-aware, with `no_std` support and `no-panic` checks. It provides WOTS+ and WOTS+C, FIPS 205 and SPHINCS+C
instantiations behind features (used to test against reference vectors) and a SIMD-accelerated BLAKE3 example hasher.

Terms used below:

- `N16`: hash length 16 bytes.
- `W256`: Winternitz parameter 256, digits of 8 bits, chains of 255 steps.
- Checked bits: `chains * log2(w) + zero_bits`, the number of digest bits the verifier checks. Removing a digit (a "zero
  digit") turns its bits into zero bits, so checked bits are unchanged while the signature shrinks by one chain and
  signing takes about `w` times more attempts.
- Randomizer: per-attempt value hashed into the digest and sent with the signature.

### Parameters

N16, W256, no zero digits, default (average) target sum 2040:

- 16 chains, 128 checked bits.
- Randomizer of `MIN_RANDOMIZER_BYTES = 9` bytes.
- Signature: 16 x 16 + 9 = **265 bytes**.
- Expected signing attempts: 748 (computed).
- Measured: signing 59-66 µs on average, 0.39-0.44 ms at a failure probability of 10^-9 (estimate from the measured cost
  per attempt), key generation 44-48 µs, verification 45-48 µs. Each attempt costs about 23 ns with 16 attempts per SIMD
  batch.

The criterion was the smallest signature with worst-case signing time up to 50 ms (at a failure probability of 10^-9,
single thread). W256 without zero digits is the smallest within that budget, and its signing time (0.4 ms in the worst
case) is far below the budget. The next smaller options, W256 with one zero digit (250 bytes) and W128 with one zero
digit (282 bytes, but larger), take about 90 ms in the worst case single-threaded; the attempt search parallelizes
perfectly, so 4 threads would bring 250 bytes to about 23 ms (estimate). Larger options only offer cheaper verification:
W128 297 bytes and 22 µs verification, W64 345 bytes and 12 µs, W16 521 bytes and 4 µs. The full table is in
[Benchmarks](#benchmarks).

### Randomizers and messages

The pre-seal hash commits to block contents that attackers can influence (transactions). With predictable randomizers
(such as a counter, as in SPHINCS+C, where the signed messages are tree roots generated by the signer itself), an
attacker who can choose messages can search for two messages with colliding digests and get one of them signed, which
takes about `2^(checked_bits / 2)` work. Randomizers must therefore be a PRF of the secret seed, the key address, the
message and the attempt, and at least `MIN_RANDOMIZER_BYTES` long. `MIN_RANDOMIZER_BITS` in `ab-wots` is computed
exactly from the parameters as `ceil((2 * checked_bits - floor(log2(valid_digests))) / 2)`, so that attacks against
digests of unpredictable randomizers don't get below the security level: 68 bits for N16/W16 (asserted in the crate's
tests) and 69 bits for N16/W256 (computed with the same formula), 9 bytes for both. The BLAKE3 example hasher in
`ab-wots` derives randomizers this way and binds the message digest to the key address.

The crate also requires that a signed message which attackers can influence is a hash twice as long as the security
level. The pre-seal hash is a 32-byte BLAKE3 hash, which satisfies that.

### Key reuse

A WOTS+C key must never sign two different messages. Two signatures with the same W256 key let anyone forge new
signatures with that key for about 2^29 digest attempts (median of a simulation during the review, 10th to 90th
percentile 2^24.5 to 2^34.5, about 12 seconds on one core at 23 ns per attempt), three signatures for about 2^20.5.
With W16 it is about 2^38.6 for two signatures. One reuse is therefore a practical break of that key, and W256 makes it
cheapest to exploit. Signing the same message again is harmless, because signing is deterministic.

In the new design the consequence is larger than one key: any seal key of a unit (an identity) can seal any solution
from sectors of that unit, and verifiers keep no record of used keys, so one broken key lets anyone seal every past and
future solution from the whole unit until it is abandoned (see [Key reuse](#key-reuse-and-counter-loss) under Security
analysis).

### Verification cost

- Native: about 45 µs per W256 signature (measured, single signature, not batched). ed25519 verification takes about
  16.6 µs natively (from the interpreter blog post, measured on a different machine).
- Inside the RISC-V interpreter, if headers are ever verified there (estimate): verifying a W256 seal takes about 2066
  BLAKE3 compressions (2040 chain steps, the message digest, 5 for the public key compression and 20 path nodes).
  At the per-compression cost of hashing a BLAKE3 chunk from the interpreter blog post (2026-01-24), that is about
  7.8 ms with eager decoding and 16 ms with lazy decoding, compared to 2.1 ms and 4.6 ms for ed25519, about 3.6 times
  slower. Single-block chain steps may have extra per-call overhead in the interpreter that wasn't measured. The shard
  membership commitment reveal adds up to 2^10 + 8 compressions. W16 would be about 0.9 ms (eager).

## New design

### Terms

- Unit: what is assigned to one leaf shard per shard rotation. In the new design a unit is one identity: all its
  sectors, of any history size, are bound to one `farm_commitments_root` and share one shard draw. A unit holds at most
  2^16 sectors (65 TiB), because `SectorIndex` is `u16`, and the replot schedule allows at most two valid sectors per
  sector index at any time for an honest farmer, a few more only briefly in the earliest history (see [Grace](#grace)).
  There is no unit index: more space, or exhausted seal keys, means another identity. Today, and in the merged step 2
  code, a unit is one farm at one history size.
- Farm commitments: everything a unit commits to, fixed before its first sector is plotted. Their root is
  `farm_commitments_root`, 32 bytes, of type `FarmCommitmentsRoot` from step 4 (`ShardCommitmentHash` before). Every
  sector of the unit is bound to it through `SectorId`. Farm commitments consist of the shard membership commitments
  and, from step 4, the seal key commitments. An honest farm derives its farm commitments deterministically from its
  identity secret, so it has one `farm_commitments_root` per identity. It takes the place in `SectorId` of today's
  `shard_commitments_root`, the root of the 2^20-leaf tree described in [Current design](#current-design).
- Farm commitments hashing keys (`FarmCommitmentsHashingKeys`): the BLAKE3 keys that domain separate the hashes of farm
  commitments of a unit, derived from the identity hash alone, so everyone can compute them (see
  [Identity and key derivation](#identity-and-key-derivation)). In the merged step 2 code and on the first version of
  the step 4 branches they are also derived from the history size; the units step removes it.
- Shard rotation index (`ShardRotationIndex`): `entropy_source_block_number / shard_rotation_interval`, where
  `entropy_source_block_number` is the beacon chain block whose proof of time provides the shard membership entropy
  (`shard_membership_entropy_source()`). There is a single index for the whole system, and whatever mechanism provides
  the entropy to a verifier of a block of any chain also provides the index. For a beacon chain block it is
  `ShardRotationIndex::from_block_number()`. With production values it changes about once per hour. Rotation 0 lasts
  540 blocks and uses genesis entropy. A unit is assigned to one leaf shard per rotation, which also makes its sectors
  eligible for the intermediate shard above it and for the beacon chain when the solution is good enough, so one
  solution and one shard membership commitment serve all three.
- Shard membership commitment (`ShardMembershipCommitment`): a private 16-byte value of farm commitments for one shard
  rotation, revealed in solutions from sectors of the unit during that rotation.
- Shard membership commitment chain (`ShardMembershipCommitmentChain`): one of the hash chains whose values are the
  shard membership commitments (not to be confused with WOTS+C chains or with blockchains). Value 0 of a chain is
  derived from the farm's secret `shard_membership_commitments_seed` (`ShardMembershipCommitmentsSeed`), the identity
  hash and the chain index; the chain end follows the last value and is never revealed as a shard membership
  commitment.
- Shard membership commitments tree (`ShardMembershipCommitmentsMerkleTree`): the tree over the ends of the 2^8 shard
  membership commitment chains, with the 16-byte root `shard_membership_commitments_root`.
  `ShardMembershipCommitmentProof` is the 8-node path of a chain end in it.
- Seal key: one WOTS+C key (N16, W256) of a unit, from step 4. There are 2^20 seal keys per unit, the seal key index
  selects one of them.
- Seal key commitments tree (`SealKeyCommitmentsMerkleTree`, from step 4): the tree over the seal key commitments,
  which are the WOTS+C public keys of the 2^20 seal keys, with the 16-byte root `seal_key_commitments_root`.
  `SealKeyCommitmentProof` is the 20-node path of a seal key commitment in it.
- Replot schedule: the consensus rule that replaces today's sector expiration (`derive_expiration_history_size`) and
  the farmer's free choice of history size (`select_history_size`), see
  [Units and the replot schedule](#units-and-the-replot-schedule). The code is the `ab_core_primitives::replot_schedule`
  module of the units step. Its terms:
  - period: a global range of history sizes, the same for everyone; the period with `period_index` covers history
    sizes from `4^period_index` up to but not including `4^(period_index + 1)` (`ReplotPeriodIndex`, a `u8`, since
    the last period that can start with 64-bit history sizes is 31);
  - period entropy (`ReplotPeriodEntropy`): the root of a super segment shortly before a period starts
    (`entropy_lookback` segments before it, 64 on the dev chain; the super segment that includes segment 0 for the first
    four periods), which positions the replot points of that period;
  - replot point: the one history size per period at which a sector index of a unit is plotted, at a pseudorandom
    position within the period (the position fraction, a keyed hash with the `ReplotPositionKey` of the unit);
  - genesis exception: at genesis history size is 1, but replot points of period 0 are 1, 2 or 3, so most sector indices
    would have nothing to plot; to allow plotting from genesis, a sector of any index can also be plotted at history
    size 1, without any entropy, and it stays valid until history reaches the first replot point of its index above 1,
    plus the grace;
  - grace: the number of beacon chain blocks, starting when history reaches the new replot point of a sector index,
    during which the sector plotted at its previous replot point remains valid, so that it can be replotted. It doesn't
    start with a period, since each index has its own replot point inside the period, and it ends validity regardless of
    periods: if `replot_point_block_number` is the number of the beacon chain block that includes the super segment
    in which history reached the new point, the first block that sees the point reached is the one after it, and the
    old sector stays valid in blocks `replot_point_block_number + 1` to `replot_point_block_number + grace_blocks`.

  `entropy_lookback` and `grace_blocks` are the fields of `ReplotSchedule`, a single validated type in
  `ConsensusConstants` and `FarmerProtocolInfo`, see [Schedule constants](#schedule-constants).

Terminology note: today's code (see [Current design](#current-design) and
[Flaws of the current design](#flaws-of-the-current-design)) uses "shard commitment" for a different structure:
`SolutionShardCommitment`, the 2^20-leaf tree with 32-byte `ShardCommitmentHash` nodes, its root
`shard_commitments_root` and the seed `shard_commitments_seed` (a plain hash of the secret key). Those names are only
used when referring to today's code; the new design uses the terms above. `ShardCommitmentHash` was the 32-byte type
of `farm_commitments_root` after step 2, stays so in the units step and is renamed to `FarmCommitmentsRoot` in step 4,
together with `public_key_hash`, which the units step still uses, to `identity_hash`.

### Identity and key derivation

The farm identity is a 32-byte random secret, `identity_secret`, which replaces the ed25519 key pair in step 4 (until
then it is the ed25519 secret key and the identity hash is `public_key_hash`). Everything else is derived from it with
BLAKE3, `derive_key` derivations each with their own context string following BLAKE3's recommended format of
application, date and purpose. Chain indices are 1 byte, step indices 2 bytes little-endian. Nothing is derived from a
history size: an identity is one unit, whose farm commitments cover sectors of every history size.

```text
secret, known to the farmer (and the shard membership commitments seed also to its node):
shard_membership_commitments_seed =
    derive_key("abundance 2026-12-13 shard membership commitments seed", identity_secret)
value 0 of chain chain_index =
    keyed_hash(shard_membership_commitments_seed, identity_hash || chain_index)[..16]
wots_secret_seed =
    derive_key("abundance 2026-12-13 WOTS+C secret seed", identity_secret)                               (step 4)

public, FarmCommitmentsHashingKeys::derive(identity_hash), computed by verifiers:
shard_membership_commitment_chain_key =
    derive_key("abundance 2026-12-13 shard membership commitment chain step", identity_hash)
shard_membership_commitments_tree_key =
    derive_key("abundance 2026-12-13 shard membership commitments tree", identity_hash)
farm_commitments_root_key =
    derive_key("abundance 2026-12-13 farm commitments root", identity_hash)
wots_public_seed =
    derive_key("abundance 2026-12-13 WOTS+C public seed", identity_hash)                                 (step 4)
seal_key_commitments_tree_key =
    derive_key("abundance 2026-12-13 WOTS+C seal key commitments tree", identity_hash)                   (step 4)

identity_hash =
    derive_key("abundance 2026-12-13 identity hash", identity_secret)                                    (step 4)
libp2p secret key =
    derive_key("abundance 2026-12-13 libp2p key", identity_secret)                                       (step 4)
```

In the merged step 2 code and on the first version of the step 4 branches every public key and the WOTS+C secret seed
also take the history size (8 bytes little-endian) after the identity hash or secret, and value 0 of a chain is
`keyed_hash(shard_membership_commitments_seed, history_size || chain_index)`. The units step removes the history size
from the step 2 derivations (`FarmCommitmentsHashingKeys::derive(public_key_hash)`, value 0 keyed over the public key
hash and the chain index, as above), and the reworked step 4 from the WOTS+C seeds (see
[Implementation plan](#implementation-plan)). The contexts keep their dates: nothing is live, and 32 bytes of key
material can't collide with the former 40 bytes.

- `public_key_hash` is renamed to `identity_hash` in step 4, which keeps its role as the identity in every data
  structure (`Solution`, `SectorId`, RPC types), including the same 32-byte size. Nothing verifies it against a key
  anymore: seals are bound to solutions through `SectorId`, and plotting under someone else's identity hash gains
  nothing (see [Requirements and constraints](#requirements-and-constraints)). It only has to be a stable 32-byte value
  of the identity that doesn't reveal the secret.
- The shard membership commitments seed is domain separated from everything else. It is what the farmer gives its node,
  so that the node can follow the farm's shard assignment (see [Node](#node)). The WOTS+C secret seed is derived from
  the identity secret separately, so the shard membership commitments seed reveals nothing about seal keys.
- Value 0 of a chain takes the identity hash (33 bytes of input, one block) as library hardening, not as a consensus
  rule: verifiers never see how value 0 is derived. Without it, value 0 is keyed by the seed alone, so a custom
  implementation that reuses one seed for several identities would reveal equal values in the last rotation of every
  chain (one rotation in 1024). That links its units and lets an observer predict the second unit's shard for that
  rotation; shard draws stay independent, because the roots differ. The WOTS+C secret seed needs no such change: chain
  secrets and randomizers already bind the public seed, which is derived from the identity hash, so one secret seed
  under two identity hashes gives unrelated keys and randomizers (checked against `wots_plus_c_seal.rs` in both review
  rounds; see [WOTS+C seal hashes](#wotsc-seal-hashes)). Independence of shard draws never relies on how secrets are
  derived, only on distinct `farm_commitments_root` values (see [65 TiB cap](#65-tib-cap)).
- Every derivation has its own BLAKE3 context or key and fixed-length inputs, so no two of them can collide. Value 0 of
  a chain is truncated to 16 bytes like every other value of the chain, because it is revealed as a shard membership
  commitment too, in the last rotation that uses the chain (see
  [Shard membership commitment chains](#shard-membership-commitment-chains)).
- The context strings are private associated constants of the types that use them: the hashing key contexts of
  `FarmCommitmentsHashingKeys` and, from step 4, those of `IdentitySecret` in `ab-farmer-components` (before step 4 the
  seed context was a constant of the farmer's `Identity`). Compile-time checks assert that the contexts are pairwise
  distinct: the five of `FarmCommitmentsHashingKeys` in `ab_core_primitives::farm_commitments` and the four of
  `IdentitySecret` (identity hash, shard membership commitments seed, WOTS+C secret seed, libp2p key; the step 4
  preparation branch has only the second and third, the switch branch adds the other two, since until then the identity
  hash is the hash of the ed25519 public key and the libp2p key is the ed25519 secret key). `IdentitySecret`
  has a redacted `Debug` and is zeroized on drop; the farmer's `Identity` holds only it and keeps the identity file
  format (32 bytes), so the bytes of an existing ed25519 secret key become the identity secret and the shard membership
  commitments seed stays the same, while the identity hash and the PeerId change. The static keys of other Merkle trees
  in `ab_core_primitives::trees` are plain hashes of labels, checked for uniqueness among themselves; BLAKE3's
  `derive_key` and keyed hash modes keep derived keys apart from them.
- The dated context format is used only for `derive_key`, as BLAKE3 recommends for key derivation: the identity secret
  (the ed25519 secret key until step 4) is key material that may also exist outside the protocol, and the date leaves
  room for changing a derivation later. The static tree keys are public constants derived from no secret, so they keep
  their label format.
- The shard membership commitments seed has its own type, `ShardMembershipCommitmentsSeed`, whose `Debug` output
  doesn't show the seed. Neither does the `Debug` output of `ShardMembershipCommitmentChain` show its next value, which
  is secret in a chain hashed from value 0 (value 0 itself exposes every value of the chain). The seed is stored in the
  farm info file and sent to the node in plain form by design.
- The WOTS+C hasher uses `wots_public_seed` (type `WotsPlusCSealPublicSeed`) as the key of its public hashes and
  `wots_secret_seed` (type `WotsPlusCSealSecretSeed`, whose `Debug` output doesn't show it) for chain secrets and
  randomizers, with the key index as the key address (see [Seal keys](#seal-keys) and
  [WOTS+C seal hashes](#wotsc-seal-hashes)).
- Verifiers need `FarmCommitmentsHashingKeys` (three keys after step 2, five from step 4) for every block from sectors
  of a unit; they cost a few compressions and can be cached per identity hash. In the step 2 code they also hold the
  history size they were derived for (used by `ShardMembershipCommitmentChain::new()` for value 0); from the units step
  they hold the public key hash instead, which value 0 needs.

### Overview

Everything below is per unit (identity) and fixed before the unit's first sector is plotted:

```text
identity secret
 ├─ shard membership commitments: 2^8 shard membership commitment chains of 2^10 values
 │   → shard membership commitments tree with 2^8 leaves (chain ends) → shard_membership_commitments_root
 └─ seal key commitments (step 4): 2^20 seal keys (WOTS+C)
     → seal key commitments tree with 2^20 leaves (public keys)       → seal_key_commitments_root

farm_commitments_root =
    keyed_hash(farm_commitments_root_key, shard_membership_commitments_root || seal_key_commitments_root)
SectorId = keyed_hash(identity_hash, sector_index || history_size || farm_commitments_root)
shard    = keyed_hash(farm_commitments_root, shard_membership_commitment || shard_membership_entropy)
```

After step 2 `farm_commitments_root` is `keyed_hash(farm_commitments_root_key, shard_membership_commitments_root)`
(`FarmCommitmentsHashingKeys::farm_commitments_root()`), `seal_key_commitments_root` is added to its input in step 4.
`SectorId` derivation is unchanged and still takes the history size, which the
[replot schedule](#units-and-the-replot-schedule) constrains. Both subtree roots are recomputed by the verifier:
`shard_membership_commitments_root` from the shard membership commitment and its proof in the `Solution`,
`seal_key_commitments_root` from the seal. Neither `farm_commitments_root` nor the subtree roots are sent in the header.
`farm_commitments_root` is 32 bytes, see [Farm commitments root and sector ID](#farm-commitments-root-and-sector-id).

### Shard membership commitment chains

- A unit has 2^8 (`ShardMembershipCommitment::NUM_CHAINS`) shard membership commitment chains, each with 2^10
  (`ShardMembershipCommitment::CHAIN_LENGTH`) values followed by its chain end. Value 0 of chain `chain_index` is
  derived from the farm's `shard_membership_commitments_seed`, the identity hash and the chain index (see
  [Identity and key derivation](#identity-and-key-derivation)), every next value is a step from the previous one:

  ```text
  value[step_index + 1] =
      keyed_hash(shard_membership_commitment_chain_key, chain_index || step_index || value[step_index])[..16]
  ```

  Values `value[0..2^10]` are the shard membership commitments of the chain, the chain end `value[2^10]` is the result
  of the last step and is never revealed as a shard membership commitment (chain ends of sibling chains are nodes of
  revealed proofs). The shard membership commitments tree over the 2^8 chain ends has root
  `shard_membership_commitments_root`.
- `ShardMembershipCommitmentChain` hashes a chain as an iterator over its values.
  `ShardMembershipCommitmentChain::new(hashing_keys, seed, chain_index)` starts at value 0, which is what the farmer
  uses, `ShardMembershipCommitmentChain::from_revealed(hashing_keys, shard_membership_commitment, shard_rotation_index)`
  starts at a revealed value, which is what verifiers use. Iteration yields values up to but excluding the chain end,
  `chain_end()` hashes the remaining steps and returns the chain end as the raw 16-byte tree leaf (`[u8; 16]`, not a
  `ShardMembershipCommitment`, since it is never revealed as one).
- In shard rotation `shard_rotation_index`, the chain is `chain_index = (shard_rotation_index / 2^10) mod 2^8`
  (`ShardRotationIndex::shard_membership_commitment_chain_index()`) and the revealed shard membership commitment is the
  value with index `index = 2^10 - 1 - shard_rotation_index mod 2^10` in it
  (`ShardRotationIndex::shard_membership_commitment_index()`), `2^10 - index` steps before the chain end. Consecutive
  rotations reveal the values of a chain in reverse order, the first rotation of a chain reveals the value right before
  the chain end and the last one reveals value 0. The verifier hashes the revealed value forward `2^10 - index` times
  to get the chain end, then checks the 8-node `ShardMembershipCommitmentProof` at leaf index `chain_index` against
  `shard_membership_commitments_root`.
- Hashing forward only yields the values of earlier rotations, which were already revealed or are no longer used. The
  values of later rotations are preimages of revealed ones, so they stay private. The chain end itself is never a shard
  membership commitment, so sibling leaves in revealed proofs leak nothing.
- The revealed value is a function of the shard rotation index only. When a farmer plotted and how often it won don't
  matter: a farm that wins several times in one rotation reveals the same shard membership commitment every time, and
  every block in a given rotation costs every verifier the same. Chain length and tree depth are consensus constants,
  and the verifier hashes exactly `2^10 - index` times, so a farmer can't make verification more expensive.
- Verification hashes up to 2^10 times sequentially, about 69 µs (measured for 2^10 sequential hashes, 35 µs on average
  over a chain), plus 8 tree hashes. Each step depends on the previous one, so a single chain can't use SIMD, but
  verification of several blocks could hash their chains in parallel lanes.
- The farmer keeps the chain ends and `farm_commitments_root` in memory (`FarmCommitments`, 4 KiB of chain ends per
  unit) and computes the needed shard membership commitment on the fly from value 0 of its chain (up to 2^10 hashes,
  about 70 µs), together with its proof from the chain ends (`FarmCommitments::shard_membership_commitment()`).
- Creating the chain ends takes 2^18 hashes: about 18 ms sequentially (estimate from the measured 69 ns per hash), less
  when the 256 independent chains are hashed in SIMD lanes.
- Which value is revealed depends on the absolute shard rotation index: a revealed shard membership commitment exposes
  the values of all earlier rotations of its chain, including rotations from before the unit was created, and values
  repeat one cycle (2^18 rotations) later. The values above the first one a unit reveals in its first chain, up to 1023
  of them, are exposed from the start and are lost at the end of the cycle; a unit whose first rotation is the first
  one of a chain loses nothing. So no value repeats within any window of `2^18 - 2^10` rotations of the life of a unit,
  about 30 years at one hour per rotation. After a wrap, shard membership commitments revealed in the previous cycle
  repeat and all future assignments of the unit become predictable to anyone who recorded them; seals are still needed
  to use them, so security is unaffected, only privacy of assignment. With farm commitments per history size this only
  hit rare sectors of very old history sizes, which expire over time. With one unit per identity it hits every unit
  that lives that long, which is accepted: the seal keys of a full unit run out much sooner (about 5.2 years at 1 PiB
  per leaf shard, see [Seal keys](#seal-keys)), and a farmer can move to a new identity before the wrap. Units below
  about 11 TiB at 1 PiB per leaf shard (proportionally larger on larger shards) have keys for longer than the cycle (a
  4 TiB unit about 85 years, a 16 TiB unit at 10 PiB per leaf shard about 213 years) and become predictable after about
  30 years unless the farmer moves to a new identity. With most identities expected under 16 TiB, that is the common
  case.
- Proof in the `Solution`: `ShardMembershipCommitment` 16 bytes + `ShardMembershipCommitmentProof` 8 x 16 bytes =
  **144 bytes**.

### Seal keys

- A unit has 2^20 WOTS+C keys (N16, W256), derived from the identity secret alone. Their public keys are the leaves of
  the seal key commitments tree with root `seal_key_commitments_root`. (The first version of the step 4 branches have
  2^18 keys per history size, derived from the identity secret and the history size.)
- The key index (`WotsPlusCSealKeyIndex`) is at the same time the leaf index in the tree and the WOTS+C key address,
  which is an input of every WOTS+C hash (chain secrets, chain steps, public key compression, message digest,
  randomizer). It has one canonical encoding, 3 bytes little-endian, used both in hash inputs and in the seal; values of
  2^20 and above are rejected when decoding (the 3-byte encoding would allow up to 2^24 keys). From step 4 it implements
  `TrivialType` with `#[trivial_type(validate = Self::is_valid)]`, so parsing a header rejects out-of-range values and
  no raw byte cast can produce one; its `Decode` and `Deserialize` (serde as a number) are hand-written and go through
  the same check, because derived ones would accept every 3-byte value. The seal derives its codecs from those of its
  fields.
- Any sector of the unit, of any history size, uses the next unused key: keys are used in order. A block that a
  solution seals on the beacon chain, an intermediate shard and a leaf shard uses three consecutive keys, and every
  distinct pre-seal hash gets a fresh key.
- The farmer keeps one durable counter of used keys per unit, see
  [What changes for farmers](#what-changes-for-farmers). Nothing is replotted after a win.
- Key generation takes 2^20 x 45 µs, about 47 seconds of one core per identity (estimate from the measured per-key
  time), once when the identity is created, and parallelizes trivially. The result is stored on disk: the roots of the
  4096 subtrees of 256 keys (64 KiB) and the root, under a checksum, regenerated only if missing or corrupt.
  Regenerating one subtree takes about 12 ms (estimate), and the 12 levels above the subtree roots are cheap to rebuild.
- Seal keys of a farm live in `ab_farmer_components::seal_keys`, stored in one file `seal_keys.bin` in the farm
  directory (73,776 bytes, counted in the farm's fixed space usage and deleted by `wipe`) through a small public
  storage trait `SealKeysStorage` (read at an offset, write at an offset, sync), implemented for `File` and for
  `MemorySealKeysStorage`, so farmers in tests of other crates need no files. The layout: two 4 KiB copies of the
  counter (see [What changes for farmers](#what-changes-for-farmers)), then the 4096 subtree roots, the root and a
  BLAKE3 checksum of both. Opening checks the checksum and that the stored root is the root of the stored subtree
  roots, which also rejects commitments of another identity, because the tree key comes from the identity hash. Missing
  or invalid commitments are regenerated, which gives the same root, because keys are deterministic. A self-consistent
  region whose subtree roots don't belong to the secret seed is detected when a subtree is regenerated to seal
  (`SealKeysError::SubtreeRootMismatch`), which happens right at farm start for the subtree of the next key.
- `RealSealKeySubtrees`: a farm may commit to a tree in which only the first subtrees hold real keys and the others
  have a fixed placeholder root (all zeros). Verification only checks a seal's path to the root, so such seals are
  valid; the farm simply runs out of keys after 256 per real subtree. Farms use all 4096; tests and small farmers in
  other crates use 1 (about 10 ms of key generation instead of about 47 core-seconds). The number of real subtrees
  changes the root, so changing it for a farm invalidates its sectors.
- `SealKeys::new()` returns a client and a worker, modelled on `FarmerCache` and `FarmerCacheWorker`. The worker
  (`SealKeysWorker::run()`, async but blocking inside, run on a dedicated thread) keeps 3 prepared keys in a bounded
  channel. For each key it waits for space in the channel, durably writes the counter one past the key, prepares the
  key and sends it, so a key is handed out only after it is durably counted. Preparing a key in a new subtree
  regenerates its 256 public keys, checks them against the stored subtree root and computes the paths of all its keys,
  rebuilding the 12 top levels from the stored subtree roots (about 10 ms, measured, once per 256 keys, while up to 3
  keys wait in the channel). The client (`SealKeys::seal()`) takes the next prepared key and signs inline, so only the
  WOTS+C signature is on the sealing path (59-66 µs on average, 0.39-0.44 ms at a failure probability of 10^-9,
  measured); no lock and no blocking task are needed. A closed channel gives `SealKeysError::NoSealKeys` (all keys
  handed out or the worker stopped). The subtree size only affects memory and preparation: a 256-key subtree takes
  about 12 ms to regenerate, a 1024-key one about 46 ms (estimates).
- Seal: type byte 1 + key index 3 + path 20 x 16 + signature 265 = **589 bytes**
  (`BlockHeaderWotsPlusCSeal {key_index, path: SealKeyCommitmentProof, signature}`, 588 bytes, after the type byte).
  `BlockHeaderWotsPlusCSeal::seal_key_commitments_root()` recovers the root, `None` if the message digest is invalid.

How long 2^20 keys last: a unit seals roughly `360 * unit_size / space_per_leaf_shard` blocks per rotation (estimate:
360 blocks per rotation, the leaf shard solution range scaled by the number of leaf shards, assuming far more leaf
shards than intermediate shards so that leaf shard blocks dominate). Lifetimes below assume the unit's size stays the
same:

| Seal keys | Seal | 16 TiB unit, 1 PiB per leaf shard | 16 TiB unit, 10 PiB per leaf shard | 65 TiB unit, 1 PiB per leaf shard |
|---|---|---|---|---|
| 2^16 | 525 B | about 16 months | about 13 years | about 4 months |
| 2^18 | 557 B | about 5.3 years | about 53 years | about 1.3 years |
| 2^19 | 573 B | about 10.6 years | about 106 years | about 2.6 years |
| **2^20** | **589 B** | **about 21 years** | **about 213 years** | **about 5.2 years** |
| 2^22 | 621 B | about 85 years | about 851 years | about 21 years |

If every solution sealed blocks on all three chains (an upper bound), a full unit at 1 PiB per leaf shard would last
about 1.7 years with 2^20 keys. The maintainer expects the space of most identities to be under 16 TiB and total space
to be well above 1 EiB with around 1000 leaf shards (more than 1 PiB per leaf shard); the criterion was that a full
unit lasts at least 2 years, which 2^19 just meets and 2^20 meets with margin.

The farmer warns on every seal once fewer than 10% of a unit's keys remain. When they are exhausted, the unit's sectors
can still find solutions but can't seal them: the farmer needs a new identity and a full replot. A successor unit
migrated at natural replot points was considered and rejected for now (see
[Alternatives considered](#alternatives-considered)).

The model only holds while a unit is a small fraction of its leaf shard. The hard limit is one block per slot per
chain: a farm that dominates a small network (a dev network, an early testnet) could use 2^20 keys in about 12 days on
one chain or about 4 days on three chains (2^20 one-second slots); with a single farmer and blocks every 10 seconds on
three chains it is about 40 days. Seals per unit also grow with `max_pieces_in_sector`, while 2^20 is a constant.

### WOTS+C seal hashes

`ab_core_primitives::wots_plus_c_seal` (step 3) provides the WOTS+C one-time signatures of block seals. Everything in it
is specific to seals: the parameters (N16, W256, no zero digits, default target sum 2040, 9-byte randomizer) and the
hasher are private, and callers never use `ab-wots` types directly. The scheme and the use are both in the names, so a
later WOTS+C use with other parameters (such as transaction signing) or another seal scheme doesn't clash with them:

- `WotsPlusCSealKeyIndex`: key index below 2^18 in step 3 (below 2^20 in the agreed design), 3-byte canonical encoding
  (`to_bytes()`, `from_bytes()`).
- `WotsPlusCSealPublicSeed` and `WotsPlusCSealSecretSeed`: 32-byte seeds (derived in step 4).
- `WotsPlusCSealPublicKey`: the compressed 16-byte public key, the leaf of the seal key commitments tree.
- `WotsPlusCSealSignature`: the 265-byte signature, a newtype suitable as a header field (like `Ed25519Signature`).
- `WotsPlusCSealSecretSeed::public_key()` generates a key, `WotsPlusCSealSecretSeed::sign()` signs a 32-byte pre-seal
  hash (up to 2^17 attempts, failure probability about 2^-253 with 748 expected attempts), and
  `WotsPlusCSealSignature::public_key()` recovers the public key for verification (`None` for an invalid digest).

Public key compression hashes the 16 chain ends (256 bytes) with the key index into the 16-byte public key. It is never
sent: verifiers recover the chain ends from the signature, compress them and continue with the path of the seal key
commitments tree. Binding the key index into it ties each leaf to its position.

Every hash is keyed BLAKE3 truncated to its output size, with a domain separator byte first and the key index next.
Inputs other than the public key are one 64-byte block (zero-padded where shorter), so 16 of them are hashed at once
with SIMD (`single_block_keyed_hash_many_exact`); the public key input fits into one chunk (`single_chunk_keyed_hash`).
The general `blake3` hasher isn't used. Multibyte integers are little-endian:

| Hash | Key | Input | Output |
|---|---|---|---|
| Chain secrets | secret seed | `0 ‖ key_index ‖ pair_index (1 byte) ‖ public seed (32 bytes)`, 8 blocks hashed in one batch | 32 bytes: secrets of chains `2 * pair_index` and `2 * pair_index + 1` |
| Chain step | public seed | `1 ‖ key_index ‖ chain (2 bytes) ‖ position (1 byte) ‖ value (16 bytes)` | 16 bytes |
| Public key | public seed | `2 ‖ key_index ‖ 16 chain ends` (260 bytes) | 16 bytes |
| Message digest | public seed | `3 ‖ key_index ‖ randomizer (9 bytes) ‖ pre-seal hash (32 bytes)` | 16 bytes |
| Randomizer | secret seed | `4 ‖ key_index ‖ attempt (4 bytes) ‖ pre-seal hash (32 bytes) ‖ first 24 bytes of the public seed` (exactly one block) | 9 bytes |

Chain secrets and randomizers also bind the public seed, so a secret seed used with another public seed gives unrelated
chain secrets and randomizers, even if a later change derived the two seeds independently: a chain secret that a
signature reveals (for a zero digit, about 6% of signatures have one) can't be reused under another public seed, and
signatures with one key reveal nothing about randomizers of another key, as `ab-wots` requires. The randomizer input has
room for the first 24 bytes of the public seed only; two public seeds would need equal 24-byte prefixes, and public
seeds are derived rather than chosen by attackers. Since the public seed is derived from the identity hash, a WOTS+C
secret seed reused under two identity hashes gives unrelated keys, which is why the WOTS+C secret seed doesn't need the
identity hash as an input (see [Identity and key derivation](#identity-and-key-derivation)). The remaining case only
harms the reuser and can't come from the reference implementation: one identity hash with two farm commitments roots
that share a WOTS+C secret seed has identical keys with separate counters. Known-answer tests pin the layouts,
cross-checked against an independent Python implementation. Measured with the criterion benchmark of
`ab-core-primitives` (16 operations per iteration, same machine as [Benchmarks](#benchmarks), without
`target-cpu=native`): key generation about 46 µs, signing about 72 µs (the benchmark's messages needed 738 attempts on
average), verification about 44 µs.

### Farm commitments root and sector ID

`farm_commitments_root`, the keyed hash of `shard_membership_commitments_root || seal_key_commitments_root || seal_type`
with `farm_commitments_root_key` (see [Seal type and interchangeability](#seal-type-and-interchangeability)), is the
root that goes into `SectorId` in place of today's `shard_commitments_root`. The seal key is bound to the solution
through `SectorId`: a different `seal_key_commitments_root` gives a different `SectorId`, so proof of space and
everything derived from `SectorId` fail. This is why seal keys have to be committed under `farm_commitments_root`:
anything that enters `SectorId` must also enter shard derivation, or the 65 TiB cap breaks (see
[65 TiB cap](#65-tib-cap)). The one exception is the history size, which is not an input of shard derivation in the new
design and is constrained by the replot schedule instead: an index's latest replot point and, within the grace, the
point before it are valid, more only in rare cases (see [Units and the replot schedule](#units-and-the-replot-schedule)
and [Grace](#grace)).

```text
SectorId = keyed_hash(identity_hash, sector_index || history_size || farm_commitments_root)
```

`SectorId` keeps its inputs: one `farm_commitments_root` per identity covers sectors of all history sizes, and the
history size still makes each replot of an index a different sector.

`farm_commitments_root` is 32 bytes, the output of the farm commitments hash, keyed with `farm_commitments_root_key`,
which is derived from the identity hash. It is never sent, so its size doesn't affect the header. With 32
bytes the `SectorId` input stays at 42 bytes as today, and collisions on the farm commitments hash are out of reach
(with 16 bytes they would cost about 2^66, see [Hash sizes and grinding](#hash-sizes-and-grinding)).

### Shard derivation

```text
shard = keyed_hash(farm_commitments_root, shard_membership_commitment || shard_membership_entropy)
```

The result is mapped to a leaf shard the same way as today (`NumShards::derive_shard_index()`). `farm_commitments_root`
is the BLAKE3 key, which costs no compression, so the input is 32 bytes (16 bytes of shard membership commitment and 16
bytes of entropy) and the hash is a single compression. The identity hash doesn't need to be an input: the verifier
computes `farm_commitments_root` with the farm commitments hash, whose key is derived from it, so the root already
depends on it and the farmer can't choose it independently of the identity. The history size is not an input at all:
sectors of all history sizes of a unit share the unit's shard. Farm commitments that differ in identity or either
subtree get different roots and independent rotations (see [65 TiB cap](#65-tib-cap)).
There is no pseudorandom leaf index anymore, the shard rotation index determines which shard membership commitment is
revealed.

After a reveal, outsiders know `farm_commitments_root` and which chain and value come next, but not the next shard
membership commitment, so the next assignment stays private until the farm reveals it. One reveal tells the shard of
the whole unit, up to 65 TiB, for the rest of that rotation (see [Privacy of assignment](#privacy-of-assignment)).

### Hashing and domain separation

- 16-byte outputs for all nodes, chain steps and shard membership commitments, except the 32-byte
  `farm_commitments_root` (see [Hash sizes and grinding](#hash-sizes-and-grinding)).
- Distinct BLAKE3 keys (`FarmCommitmentsHashingKeys`) for steps of shard membership commitment chains, the shard
  membership commitments tree, the seal key commitments tree and the farm commitments hash, all derived from
  `identity_hash` and none equal to `identity_hash` itself. The farm commitments hash combines tree
  nodes much like an inner node does, so it must not share a key with the trees.
- `farm_commitments_root` is used as a BLAKE3 key for shard derivation and nowhere else. It is also the key material of
  `ReplotPositionKey`, derived with its own dated `derive_key` context (see
  [Periods and replot points](#periods-and-replot-points)), so the two uses don't share a key.
- Steps of shard membership commitment chains take the chain index and the step index as input, so the 256 chains and
  the steps within a chain don't share step functions.
- The WOTS+C public seed is a function of `identity_hash` only, because the verifier needs it before
  `farm_commitments_root` exists. The WOTS+C secret seed and the shard membership commitments seed are separate secrets
  derived from the identity secret (see [Identity and key derivation](#identity-and-key-derivation)).
- Both trees use `Blake3ContextKeyMerkleHasher` (in the private `hashers` module of `ab_core_primitives::trees`) with
  `TRUNCATED_OUT_LEN = 16`, whose key is the hasher's runtime context in `ab-merkle-tree` (`MerkleHasher::Context`,
  passed by value as the first argument of tree methods), so the per-farm keys don't need a separate tree API. The shard
  membership commitments tree is the `ShardMembershipCommitmentsMerkleTree` alias, the seal key commitments tree will be
  `SealKeyCommitmentsMerkleTree`. A node is `keyed_hash(tree_key, left || right || 32 zero bytes)` truncated to 16
  bytes: padding the pair to a full block costs the same compression as a 32-byte input and keeps SIMD batching of many
  pairs (provisional, see the end of [Implementation plan](#implementation-plan)).
- Tree nodes are not tweaked by position, so that a tree of trees stays the same as a larger tree, which
  `ab-merkle-tree` relies on. Binding the key index to the WOTS+C key address is what keeps solution theft at about
  2^128 (see [Solution theft](#solution-theft)).

### Header layout

`SolutionShardCommitment` (704 bytes) is replaced by `Solution::shard_membership_commitment` and
`Solution::shard_membership_commitment_proof` (144 bytes) in step 2. The ed25519 seal (97 bytes) is replaced by the
WOTS+C seal (589 bytes with 2^20 seal keys) in step 4. The `Ed25519` seal type is removed (the chain isn't live):
`BlockHeaderSealType` has the single variant `WotsPlusC = 0` and is parsed as a `TrivialType`, which rejects other
bytes.

| | Seal | Shard assignment data | Total |
|---|---|---|---|
| Today | 97 B | 704 B | 801 B |
| After step 2 | 97 B | 144 B | 241 B (-560 B) |
| After step 4 | 589 B | 144 B | 733 B (-68 B) |

| | Today | After step 2 | After step 4 |
|---|---|---|---|
| `Solution` | 2424 B | 1864 B | 1864 B |
| Beacon chain header | 2762-2846 B | 2202-2286 B | 2694-2778 B |
| Intermediate shard header | 2785 B | 2225 B | 2717 B |
| Leaf shard header | 2753 B | 2193 B | 2685 B |

The first version of the step 4 branches pin the sizes of a 557-byte seal (2^18 keys, an 18-node path): 2662-2746, 2685
and 2653 bytes; 2^20 keys add 32 bytes to every header. `Solution::public_key_hash` stays (as `Solution::identity_hash`
from step 4). The replot schedule adds nothing to headers.

### Verification

1. Compute the shard rotation index of the block, derive `FarmCommitmentsHashingKeys`, hash the shard membership
   commitment forward to the chain end (`ShardMembershipCommitmentChain::from_revealed()` and `chain_end()`) and
   compute `shard_membership_commitments_root` from the `ShardMembershipCommitmentProof` at leaf index `chain_index`.
2. From step 4: check that the key index is below 2^20, recover the WOTS+C public key from the signature and the
   pre-seal hash, and compute `seal_key_commitments_root` from the key index and the 20-node path.
3. `farm_commitments_root` is the keyed hash of `shard_membership_commitments_root || seal_key_commitments_root ||
   seal_type` with `farm_commitments_root_key` (only `shard_membership_commitments_root` before step 4).
   `Solution::farm_commitments_root(shard_rotation_index, seal, pre_seal_hash)` does steps 1 to 3 and returns `None` if
   the seal's message digest is invalid.
4. Check the shard, derive `SectorId` and verify the rest of the solution (proof of space, chunks, pieces) as today.
5. Instead of today's expiration check, check that the sector is valid under the replot schedule at the block's current
   history size and block number: its history size isn't above the current one (`FutureHistorySize` stays the first
   check of `verify_piece`), it is the replot point of its sector index in its period (or history size 1, the genesis
   exception), and, once history has reached the index's next replot point, the block is within the grace, see
   [Validity](#validity) for the exact rule. In the units step this is `ReplotPositionKey::check_sector()`, called from
   `verify_piece` after the checks of the history size and the piece offset and before any piece or super segment check;
   a failure is `SolutionVerifyError::InvalidSector {error}` with a `SectorValidityError`, which replaces
   `SectorExpired` and `InvalidHistorySize` (the latter was only produced by the expiration computation).

Consequences:

- Validity needs at most two period entropies per solution: that of the period of the sector's history size and that of
  the period after it, the latter only once that period has started at the block's current history size (found with
  `ReplotPeriodIndex::from_history_size()`, `checked_next()` and `has_started()`, which verification, the node and the
  farmer share). They replace the single `sector_expiration_check_super_segment_root` in `SolutionVerifyPieceParams`.
  64-bit history sizes have 32 periods (period indices 0 to 31), so at most 32 period entropies exist. Whether a period
  has started is decided by the block's own current history size (on the beacon chain the previous super segment's
  `max_segment_index + 1`, as `beacon_chain.rs` uses today), not by a global lookup such as the
  `get_super_segment_header_for_segment_index` call the expiration check used. Each replot point costs one keyed hash of
  a single block with the unit's `ReplotPositionKey` (derived once per root) and at most 32 multiplications in 128 bits
  (see [Periods and replot points](#periods-and-replot-points)).
- `SolutionVerifyPieceParams` carries, instead of `min_sector_lifetime` and
  `sector_expiration_check_super_segment_root`: `replot_schedule: ReplotSchedule`, `current_history_size` (as before),
  `block_number`, the number of the beacon chain block whose solution is verified,
  `period_entropy: Option<ReplotPeriodEntropy>`, the entropy of the period of the sector's history size,
  `next_period_entropy: Option<ReplotPeriodEntropy>`, the entropy of the period after it, needed only once that period
  has started at the current history size (ignored before), and `replot_point_block_number: Option<BlockNumber>`, the
  number of the block from which the grace is counted (see [Grace](#grace)), needed only once the next replot point is
  at or below the current history size. `verify_piece` derives the `ReplotPositionKey` from the same farm commitments
  root that it derives `SectorId` from, so the positions can't come from another root.
- `SectorValidityError` has five variants: `FutureHistorySize {history_size, current_history_size}`,
  `MissingPeriodEntropy {period_index}` (a needed entropy is missing, named by the index of its period),
  `NotAtReplotPoint {history_size}`, `MissingReplotPointBlockNumber {next_point}` (history reached the next point, but
  `replot_point_block_number` is missing) and `GraceEnded {last_grace_block, block_number}`, where `last_grace_block`
  is `replot_point_block_number + grace_blocks`, the last block of the grace. `check_sector()` takes the two entropies
  as explicit parameters (`period_entropy` and `next_period_entropy`, each an `Option<&ReplotPeriodEntropy>`), and
  `ReplotPositionKey::next_replot_point()` computes the sector's next replot point from the same inputs, so that callers
  can look up the block the grace is counted from once the point is reached. `check_sector()` returns
  `Result<(), SectorValidityError>`: only verification and tests call it, the farmer decides with
  `latest_replot_point()` alone (see [Farmer behaviour](#farmer-behaviour)). The `SectorReplotStatus` it returned
  before (valid with the next point, or due within the grace with its last block) is gone, since only tests used it
  once the farmer stopped calling `check_sector()`.
- Core owns the precondition that the sector's history size isn't in the future: `next_replot_point()`, and so
  `check_sector()`, return `FutureHistorySize` for a history size above the current one. That replaced a debug
  assertion and documentation saying that the caller checks it, so the verifier and tests no longer guard their calls
  with `history_size <= current_history_size`. `verify_piece` keeps its own `SolutionVerifyError::FutureHistorySize`
  check as its first check, since it predates the units step.
- Where the inputs come from on the beacon chain (`verify_sequential` in `beacon_chain.rs`): the block number is the
  number of the block being verified, and the current history size is
  `previous_super_segment_header(block_number).max_segment_index + 1` (history size 1 for block 1), as before. The
  entropies of the period of the sector's history size and of the period after it, each only if that period has started
  at the current history size, are two named lookups: the root of the super segment containing that period's entropy
  segment (`ReplotSchedule::entropy_segment_index()`), found with `get_super_segment_header_for_segment_index`; entropy
  segments of started periods are below the current history size, so those super segments must be in the database, and a
  missing one is the new error `BeaconChainBlockVerificationError::PeriodEntropyNotFound {period_index, segment_index}`
  instead of a silently skipped check. From the entropies the verifier computes the sector's next replot point
  (`ReplotPositionKey::next_replot_point()`). If it is at or below the current history size, the same lookup by segment
  index returns the super segment containing segment `next_point - 1`, the one in which history first reached the point,
  and its `target_beacon_chain_block_number`, the number of the beacon chain block that includes it, is
  `replot_point_block_number`, from which the grace is counted. That segment is below the current history size too,
  so a missing super segment is the new error `ReplotPointSuperSegmentNotFound {segment_index}`; the super segment was
  included in an earlier block than the one being verified. If the next replot point can't be determined, because the
  sector is in the future or not at a replot point, no lookup is made and piece verification rejects the sector
  (`FutureHistorySize`, or `InvalidSector` with the same `SectorValidityError`).
  `BeaconChainBlockVerificationError::InvalidHistorySize`, which only the expiration check produced, is removed.
  Block 1 needs neither lookup and gets no entropies: at its current history size of 1 the only history size that
  passes `FutureHistorySize` is 1, which is valid then by the genesis exception whatever the entropies, because
  every next replot point is above 1, and `next_replot_point()` returns no point at current history size 1 without
  reading any entropy.
- Solutions of intermediate and leaf shard blocks are not verified in the repository yet (`verify_piece` is only called
  from `beacon_chain.rs`); their validity has to use the history size and block number of the beacon chain block that
  the shard block references (not verified).

- There is no separate check of the shard membership commitment or its proof (today's
  `SolutionVerifyError::InvalidShardCommitment` is removed in step 2), and from step 4 no standalone seal validity
  either. WOTS+C recovery returns some public key for any chain values; the only standalone failures are a digest that
  doesn't satisfy the target sum and a key index out of range (every randomizer is valid for the seal hasher). A wrong
  seal (or a wrong shard membership commitment or proof) shows up as a wrong shard or as an invalid proof of space under
  the wrong `SectorId`. `is_sealed_correctly` as a header-only check and `check_seal` comparing public key hashes at
  parse time are gone; `SolutionVerifyError::InvalidSeal` is returned only for a seal whose message digest is invalid,
  from which no seal key commitments root can be recovered (`BlockVerificationError::InvalidSeal` is removed).
- The `Solution` verification entry points (`verify_full`, `verify_stateless`, `verify_piece`) take what the root is
  computed from (the shard rotation index, the seal and the pre-seal hash) as method arguments and compute it
  themselves, so no root from elsewhere can reach `SectorId` or shard derivation, and one verification can't mix two
  rotation indices. (In step 2 the root was a plain argument, and only documentation tied it to
  `Solution::farm_commitments_root()`.) `Solution::sector_id()` stays private. `verify_full` computes the root once; the
  node computes it three times per block (`verify_stateless`, `verify_piece` and `verify_sequential`), each costing up
  to 69 µs for the chain, a few tree hashes and about 45 µs for the seal. `verify_sequential` computes it with
  `Solution::farm_commitments_root()` only to find what it looks up (the super segment of the piece and the block from
  which the grace is counted, which needs the replot point of the sector from that root); a wrong root there could only
  make `verify_piece` fail, which recomputes it.
  `FarmCommitmentsRoot` (the renamed `ShardCommitmentHash`) stays an ordinary value type, because the farmer computes it
  and plotting requests carry it between cluster processes. A wrapper type that only the computation produces was
  considered and dropped: computing inside the entry points gives the same guarantee without an extra type.
- Seal recovery happens inside solution verification, before `SectorId` is derived.
- Intermediate and leaf shard headers embedded in beacon chain bodies are only parsed; with the parse-time comparison
  gone their seals are unchecked until embedded headers are verified in full, like a light client would (the
  `check_body` TODO).

### Seal type and interchangeability

The identity hash stays the identity in every data structure, and `Solution` carries nothing specific to the seal
scheme. What a seal type contributes to `SectorId` is the commitment to its seal keys: whatever the verification of that
seal type recovers, `seal_key_commitments_root` from the signature and the path for WOTS+C, or a public key commitment
sent explicitly for a scheme that can't recover its key from the signature (such as ed25519). The seal type byte tells
the verifier how to recover it.

Plots were always bound to the signature scheme: today the public key hash is a hash of the ed25519 public key and keys
`SectorId`, so changing the scheme always meant replotting. The new design moves that binding from the identity to the
`seal_key_commitments_root` committed in each `farm_commitments_root`. The seal type enum stays, because it allows a
gradual migration instead of a flag day: a new scheme is a new seal type, farmers create new units with it (new farm
commitments, which under the reference derivation means a new identity) and move their space into them, sectors of
existing units keep sealing with the old type meanwhile, and the old type is removed when no valid sectors use it. (With
farm commitments per history size, new history sizes would have picked up the new type as part of normal replotting;
with units per identity, moving is a replot that farmers do on purpose.) The cost is one byte per header. The seal type
is bound into the farm commitments twice, so that one root can't be opened under two different schemes:
`seal_key_commitments_tree_key` is derived with a WOTS+C-specific context, and the seal type byte is an input of the
farm commitments hash:

```text
farm_commitments_root = keyed_hash(farm_commitments_root_key,
    shard_membership_commitments_root || seal_key_commitments_root || seal_type)
```

That is 33 bytes, still one block. The tree key context alone would only protect if every future seal type keyed its
commitment differently; a scheme that sends its commitment explicitly could otherwise reuse a root recovered from any
WOTS+C seal. With the byte in the hash, opening one root under two types needs a collision on the 32-byte
`farm_commitments_root`.

### Node

- After step 2 `FarmerShardMembershipInfo {public_key_hash, shard_membership_commitments_seed, history_sizes}` lists the
  history sizes a farm plots at, one unit each. With one unit per identity the node needs, per identity, the identity
  hash, `shard_membership_commitments_seed` and, from step 4, `seal_key_commitments_root`, which the node can't compute
  without the WOTS+C secret seed. The units step removes the history sizes, leaving
  `FarmerShardMembershipInfo {public_key_hash, shard_membership_commitments_seed}`, the shard membership info of one
  farm identity; step 4 adds `seal_key_commitments_root`. The node then follows the
  farmer's assignment on its own: it computes the chain ends and `farm_commitments_root` once per identity (about
  18 ms) and, every rotation, the revealed shard membership commitments and the shards, syncing onto those shards ahead
  of time once the entropy is known (about `shard_rotation_delay` ahead). A farm with one identity per 65 TiB follows
  one shard per identity, instead of one per history size.
- The node's consumer of `update_shard_membership_info` is still a `TODO` (updates are received and ignored), and no
  farmer code sends `FarmerShardMembershipInfo` yet.
- Block production doesn't verify solutions or seals, block import does.
- The node provides period entropies and the beacon chain block number at which an index's next replot point was
  reached to verification (see [Verification](#verification)), both from super segment headers looked up by segment
  index, and the same headers to the farmer through the existing `super_segment_header_for_segment_index` RPC, which
  the farmer uses for the entropies of the periods of its sectors and for the blocks where their graces start. The
  `replot_schedule` of `ConsensusConstants` reaches the farmer in `FarmerProtocolInfo`.

### Removal of the identity hash

Once seals were bound to solutions through the farm commitments root, nothing checked the identity hash against any
secret, and anyone could copy it. Its only remaining security role was a public salt: keys derived from it made the hash
functions of different farms distinct, which stops one search from targeting many farms at once. It cost 32 bytes in
every solution, and the identity hash was also the key of `SectorId`, next to the farm commitments root that already
depends on it.

It is removed, and the salt is taken from a value the verifier recomputes anyway:

- `FarmCommitmentsHashingKeys::derive(genesis_root)`: the chain step key, the shard membership commitments tree key and
  the farm commitments root key, the same for all farms of a chain (made fixed keys in the follow-up below);
- `SealKeyHashingKeys::derive(genesis_root, shard_membership_commitments_root)`: the WOTS+C public seed and the seal key
  commitments tree key, different for every farm;
- `SectorId = keyed_hash(fixed_key, sector_index || history_size || farm_commitments_root)`;
- verification order: shard membership commitments root from the revealed value and its proof, then the seal key
  hashing keys, then the seal key commitments root from the seal, then the farm commitments root.

Options compared (classical cost, 2^20 farms, from two independent analyses that agreed):

| Attack                                                    | Keep (32 or 16 bytes) | Genesis-only keys | Chosen  |
|-----------------------------------------------------------|-----------------------|-------------------|---------|
| Seal forgery through the seal key tree or key compression | ~2^128                | ~2^108            | ~2^128  |
| Seal forgery through a WOTS+C chain preimage              | ~2^128                | ~2^124            | ~2^128  |
| Predicting the next shard of one random farm              | 2^128                 | ~2^108            | ~2^108  |
| A farm choosing between shards through its own collisions | ~2^65                 | ~2^65             | ~2^65   |

With genesis-only keys, an attacker builds its own key path under the shared public seed and varies one sibling until it
hits the seal key commitments root of any farm, so it can seal that farm's solutions for good. That rules them out. With
the chosen keys, the only loss is privacy: all farms reveal values at the same chain and step in a rotation, so one
preimage search targets them all, and a hit reveals the next shard of one farm the search didn't choose, for one
rotation, at about 2^108 work, to be finished within the hour before the farm reveals it. The shard side can't get
per-farm keys without a value sent in every solution, because its root is the first per-farm value in the verification
order. Accepted by the maintainer.

Other consequences:

- The farm is identified by its shard membership commitments root where something needs to identify it:
  `BlockSealInfo` and `BlockSealNotification` carry it, and the node's slot worker recomputes it from the solution with
  the genesis-only keys (up to 1024 chain steps and 8 tree nodes). `FarmerShardMembershipInfo` drops the identity hash.
- The farmer builds shard membership commitments first, then seal keys with keys derived from their root, then the farm
  commitments root. The farm info file drops the identity hash, and checks that the identity matches the farm with the
  shard membership commitments seed instead.
- Plotting progress handlers of plotters identify the farm by its farm commitments root.
- A solution checked in the wrong rotation now usually fails at the seal: the shard membership commitments root of
  another rotation gives other seal key hashing keys.
- `Solution` shrinks to 1832 bytes and every header by 32 bytes.

Follow-up: with the identity hash gone, `FarmCommitmentsHashingKeys` depended on the genesis root alone. The seal key
hashing keys already bind the farm commitments root to the chain, so nothing can be plotted before launch either way.
The genesis root in the other keys would only stop a collision search in the shard membership commitments tree from
starting before launch, which is short compared to the life of the chain, and keep values of a seed reused across
chains unrelated, which is out of scope. So the chain step key, the shard membership commitments tree key and the farm
commitments root key are fixed, and `FarmCommitmentsHashingKeys` is removed: no keys struct to thread through the
farmer and the node, and the slot worker doesn't need the genesis root to identify farms. Value 0 of a chain is the
chain index keyed with the seed, the tree uses a hasher with a fixed key and truncated nodes, and the farm commitments
root is `FarmCommitmentsRoot::derive()`.

### Removal of the grace and the period entropy

The maintainer questioned both while reviewing the book page on the replot schedule.

- **Grace.** It was the only thing that let a farm hold two valid sectors per index, so it was what made the space
  behind one shard draw up to about twice 64 TiB. It needed a consensus constant, a validated type with hand-written
  codecs, and a super segment lookup in verification for the block the grace starts from. Without it, a sector stops
  farming from the first block that sees its next replot point reached until it is replotted: the farmer's random
  delay, getting the pieces and plotting. That happens once per lifetime, while history grows about 4 times, so it
  only matters in the earliest history. Points are uniform for every farm, so all farms lose the same share at the
  same time. The farming code audited every sector without checking validity, so a sector past its grace could already
  win and produce a block that fails verification; that case had to be handled either way.
- **Period entropy.** The simulations attributed the fix of v1's synchronized bursts to the independent draw per
  (index, period), which a keyed hash of the sector index and the period index gives without entropy. With all future
  points known, a sparse farm can choose indices by their points in later periods, but within a period it could
  already pick indices whose point has passed, and hop to hold only older history at the honest replot cost, while no
  choice lowers the long-run rate of one replot per index per period. What entropy prevented was a joining farm picking
  indices with a late next point, for one long first lifetime, a saving of at most one replot per sector, once. With
  only 32 periods ever, each 4 times longer than the last, it made little unpredictable anyway.

Removing both makes validity a function of the farm commitments root, the sector index, the sector's history size and
the current history size: the sector's history size must be `ReplotPositionKey::latest_replot_point()`, with history
size 1 standing in for the latest point until history reaches the index's first point above 1. Consequences:

- `ReplotSchedule`, `ReplotPeriodEntropy` and `ReplotPeriodIndex::entropy_segment_index()` are gone, along with the
  `replot_schedule` field of the consensus constants and of `FarmerProtocolInfo`, the verifier's super segment lookups
  for entropies and for the grace start, and the farmer's entropy fetching. The position is
  `keyed_hash(position_key, sector_index || period_index)`.
- A farm has at most one valid sector per sector index, so at most 64 TiB behind one shard draw.
- `SlotInfo` carries the history size of the block at the slot, computed by the slot worker like verification does, and
  the farming loop drops audit results of sectors that aren't valid at it. It isn't one of the slot worker's solution
  parameters: history can grow with any block, so comparing it would drop slots whose parent changed before the claim
  even when their sectors stay valid. A sector that stops being valid in between is rare and gives a block that fails
  verification, which is accepted.

## Units and the replot schedule

A unit is what is assigned to one leaf shard per rotation. In the new design it is one identity: one
`farm_commitments_root`, up to 2^16 sectors (65 TiB) through `SectorId`, and no unit index. When the farm
commitments became expensive (seal keys per history size), it became clear that units per history size don't work, and
the replot schedule below is what makes one unit per identity safe. It replaces today's sector expiration
(`derive_expiration_history_size`) and the farmer's choice of history size (`select_history_size`). It is a consensus
change independent of seals.

### Problem

- With farm commitments per identity and history size, every history size a farm plots at is a unit with its own shard
  draw. Keeping history fresh means plotting at new history sizes, so farms accumulate hundreds to thousands of live
  units (simulated with today's expiration and `select_history_size`: 756 for a farm of about 1000 sectors and 2421 for
  16384 sectors at history size 10,000), while a node can follow only 2-3 shards. Every unit would also need its own
  seal keys, at about 12 seconds of key generation each with 2^18 keys.
- Choosing older history sizes to limit the number of units hurts retention of new history. Variants that were
  considered: reusing history sizes geometrically, allowing any existing history size, and an earliest expiration of
  twice the history size. All of them let farms store older history for longer, against the retention requirement.
- Letting one unit hold sectors of many history sizes naively breaks the 65 TiB cap: the same sector index plotted at
  many history sizes gives many valid sectors that share one shard draw.

### Requirements

From the maintainer, see also [Requirements and constraints](#requirements-and-constraints):

1. Units of up to 65 TiB constrained by `SectorId`; the effective unit size with grace periods must stay below
   2 x 65 TiB (relaxed by the maintainer to at most 2x in the earliest history, see
   [Genesis exception](#genesis-exception)).
2. Few units per amount of space: one unit per 65 TiB on one identity.
3. The plotted history is the only thing that retains the blockchain, so all history, old and new, must be consistently
   retained; nobody may get a choice to store only a fixed subset or only old history.
4. No network spikes: no moments when many farmers, or a whole plot, replot at once; the aggregate replot rate is
   smooth.
5. Farmers shouldn't replot too often: about half of a plot per doubling of global history.
6. Independent shard draws for units even if an adversary picks identities carefully, and for custom implementations
   that derive their secrets differently.
7. Many farmers and many sectors are expected; averages are what matters for retention.

Requirements 3 to 5 are the reasons for today's random expiration, in the maintainer's words as a co-author of the
Subspace specification: plotted history is the only thing retaining the blockchain, so all of it must be retained
consistently, and nobody may store only a subset or only old history, without network spikes from everyone (or a whole
plot) replotting at once.

### Replot schedule

Every sector index of a unit has exactly one replot point per global period, at a pseudorandom position within the
period that is unknown until shortly before the period starts (at least `entropy_lookback` segments before it, 64 on the
dev chain, see [Period entropy](#period-entropy); from genesis for the first four periods). A sector is valid only if
it was plotted at its index's replot point, or at history size 1 (see [Genesis exception](#genesis-exception)), until a
grace period after history reaches the index's next replot point. The farmer has no choice of history size.

#### Periods and replot points

```text
period_index         = floor(log2(history_size) / 2)      4^period_index <= history_size < 4^(period_index + 1)
period_start         = 4^period_index                     first history size of the period
position_key         = derive_key("abundance 2026-12-15 replot position", farm_commitments_root)
position_hash        = keyed_hash(position_key, sector_index || period_index || period_entropy)
position_fraction    = position_hash[..4] as a little-endian u32
four_to_the_fraction = 4^(position_fraction / 2^32), computed from integer square roots as below
replot_point         = floor(4^period_index * four_to_the_fraction)
```

- Periods are global: every unit's period boundaries are the same history sizes. The period with `period_index`
  covers history sizes from `4^period_index` up to but not including `4^(period_index + 1)`: period 0 covers history
  sizes 1 to 3, period 1 covers 4 to 15, and so on. Positions are uniform on a log scale within the period
  (exponential base), so replot points of many sectors spread evenly over relative history growth.
- `ReplotPeriodIndex` is the index of a period and wraps a `u8`. It counts periods, not segments, and periods grow by a
  factor of 4, so a `u8` is enough: history size is a `u64`, so the last period that can start is 31
  (`ReplotPeriodIndex::LAST`), beginning at history size `4^31 = 2^62` and containing the largest 64-bit history size.
  Replot points of period 32 and later wouldn't fit into a `u64` and are never reached, so there is no period after 31
  (`ReplotPeriodIndex::checked_next()` returns `None`), and every replot point of periods 0 to 31 is a valid history
  size. `ReplotPeriodIndex::from_history_size()` is the index of the period that contains a history size.
- The position hash (`ReplotPositionKey`): the key is derived once per unit from the 32-byte `farm_commitments_root`
  with the dated `derive_key` context `"abundance 2026-12-15 replot position"`, like the public keys of
  `FarmCommitmentsHashingKeys` (`ReplotPositionKey::derive()`). The message is the sector index (2 bytes
  little-endian), the period index (1 byte) and the period entropy (32 bytes), 35 bytes in a single block, so every
  position is one compression, and the farmer hashes all indices of a period with the same key. The period index is
  part of the message because the first periods share the entropy of the super segment that includes segment 0. The
  position fraction is the first 4 bytes of the hash as a little-endian number, to be divided by `2^32`.
- The key material is the unit's `farm_commitments_root`, not the identity hash: for consensus a unit is a root, and a
  farmer can create any number of roots under one identity hash, each of which must get its own positions.
- The fixed-point math is encapsulated in a private submodule, `replot_schedule::position`
  (`replot_schedule/position.rs`), so that it can be audited in isolation: its `ReplotPosition` is the 32-bit position
  built from the 4 hash bytes, with a single entry point, `ReplotPosition::replot_point(period_index)`. The constants,
  the factors, the compile-time proof, `four_to_the_fraction()` and the math tests are all in that module, whose
  documentation explains the math. `replot_schedule.rs` only hashes into a `ReplotPosition` and asks it for a point,
  without touching fixed-point values.
- `4^(position_fraction / 2^32)` is computed with integers, without a table (`four_to_the_fraction()`, whose
  documentation spells the computation out so that it can be followed). Write the 32 bits of the fraction as binary
  digits `bit_1` to `bit_32`, `bit_1` the most significant; then `position_fraction / 2^32` is the sum of
  `bit_i * 2^-i`, and `4^(position_fraction / 2^32)` the product of `4^(2^-i)` over the set bits. The factors
  `4^(1/2) = 2`, `4^(1/4) = sqrt 2`, `4^(1/8)` and so on (`FOUR_TO_THE_INVERSE_POWERS_OF_TWO`) are fixed-point values
  with 62 fractional bits in a `u64` (Q62, `FRACTIONAL_BITS`), the first one `2 << 62`, every next one the integer
  square root (`u128::isqrt`) of the previous factor shifted left by 62 bits. They are computed in a `const` block from
  that definition: no hardcoded literals and no generation script.
- The mantissa starts from 1 (`1 << 62`), and the factors of the set bits are multiplied in a fixed order, from `bit_1`
  to `bit_32`, each product taken in `u128` and floored back to Q62 (shifted right by 62 bits). The replot point is the
  mantissa multiplied by `4^period_index` and floored, that is the mantissa shifted right by `62 - 2 * period_index`
  bits, which needs no wider type for any period index up to 31. That is at most 32 multiplications per point (one
  per set bit). The floors are part of the consensus rule, which is why the order is fixed: another implementation has
  to reproduce them exactly. A fraction with only `bit_1` set gives exactly `2 * 4^period_index`.
- Q62 is the largest precision at which values in [1, 4) fit a `u64` and the product of two of them fits a `u128`.
  Every factor is above 1, and the running product never reaches 4: the exact product is below `4^(1 - 2^-32)`, and
  every floor only lowers it. The product of all 32 factors bounds every other product, because each factor is at least
  1 and the floors are monotonic. A second `const` block checks that the first factor is 2, that every factor is above
  1 and below the previous one, and that the floored product of all 32 is below 4, so the mantissa stays in [1, 4).
  So every point lies inside its period, which the implementation asserts in debug builds. Computed: the floors make a
  relative error below 2^-55. Tests check the factors and mantissas exactly against a big-integer reference and the
  precision against a reference with 256 fractional bits.
- Precision limit: a position is 32 bits, so a period has 2^32 possible replot points of each sector index. A period
  covers `3 x 4^period_index` history sizes, so once history is past about 3 billion segments (`2^32 / ln 4`),
  neighbouring possible points are more than one segment apart. Some history sizes then can't be a replot point of any
  sector index, and replots happen at fewer distinct history sizes. Nothing becomes invalid or ambiguous, and history
  that long is far beyond any realistic chain, which the module documentation states.
- Replot points of period 0 are history sizes 1, 2 or 3 (computed: 1 for half of the indices, 2 or 3 for the other
  half), so an index whose point is 2 or 3 has no replot point at genesis, which is why the genesis exception below
  exists.

#### Genesis exception

At genesis history size is 1, but replot points of period 0 are 1, 2 or 3, so most sector indices would have nothing to
plot. To allow plotting from genesis, a sector of any index can also be plotted at history size 1, without any entropy.
It stays valid until history reaches the first replot point of its index above 1, plus the grace
(`ReplotPositionKey::next_replot_point()`):

- An index whose replot point in period 0 is 2 or 3 has no replot point at or below history size 1, so without the
  exception nothing could be plotted at that index at genesis. The next replot point of its sector at history size 1 is
  that point in period 0.
- For an index whose replot point in period 0 is 1, the next replot point of the sector at history size 1 is the index's
  replot point in period 1.
- Either way the next point is the first replot point of the index above 1, and the rest of the rule
  ([Validity](#validity), [Grace](#grace)) is the same as for any other sector.
- At current history size 1 no entropy is needed at all, so block 1 and a farmer before it need no period entropy.

The exception replaces the genesis shift that was agreed before (the schedule ran on `history_size + shift` with a shift
of 4, see alternative 25 in [Alternatives considered](#alternatives-considered)): any shift of at least 3 also gave
every index a valid point at genesis, but the exception does that with one rule, without a third schedule constant, its
validation, "shifted history" in every formula and the subtraction and clamping in the point computation.

The cost is higher replot load in the earliest history, which the maintainer accepts. Without a shift, replot points
crowd together at tiny history sizes, and a unit is replotted several times over in the first tens of segments. A shift
traded that early replot load against two costs: a large shift leaves most space holding only segment 0 for a long time,
a small shift lets the effective unit size reach 2x early on, because the grace is long compared with the periods. The
simulations below compare shifts, shift 0 being the agreed design without a shift; they used the earlier grace in
segments (a floor of 64 segments and 1/64 of history, see alternative 32 in
[Alternatives considered](#alternatives-considered)); with the grace in beacon chain blocks the early effective unit
size depends on how many segments are archived within `grace_blocks` instead of on the floor, and stays at most 2x for
honest farmers (see [Grace](#grace) for more than two valid sectors per index). Simulated for one full unit (65536
sectors, 4 repetitions, floor 64 unless stated):

Replots per segment of history for a full unit, by history size:

| Shift | Below 8 | 8-64 | 64-256 | 256-1024 | 2048-8192 |
|---|---:|---:|---:|---:|---:|
| **0** | **10931** | **1754** | **341** | **85** | **11** |
| 4 | 5487 | 1462 | 331 | 85 | 11 |
| 16 | 2259 | 1017 | 301 | 83 | 11 |
| 64 | 688 | 487 | 225 | 75 | 11 |
| 256 | 178 | 163 | 116 | 56 | 10 |
| 1024 | 44 | 44 | 40 | 29 | 8 |

Maximum effective unit size in each band of history size (floor 64), and the peak with a floor of 16:

| Shift | 1-64 | 64-256 | 256-1024 | 1024-4096 | 4096 on | Peak, floor 16 |
|---|---:|---:|---:|---:|---:|---:|
| **0** | **2.000** | **2.000** | **1.21** | **1.047** | **1.012** | **2.000** |
| 4 | 2.000 | 2.000 | 1.20 | 1.046 | 1.012 | 1.78 |
| 16 | 1.93 | 1.93 | 1.19 | 1.046 | 1.012 | 1.46 |
| 64 | 1.48 | 1.49 | 1.16 | 1.043 | 1.012 | 1.16 |
| 256 | 1.155 | 1.16 | 1.10 | 1.037 | 1.012 | 1.04 |
| 1024 | 1.042 | 1.043 | 1.037 | 1.023 | 1.012 | 1.012 |

Share of space holding only segment 0, by history size:

| Shift | 16 | 64 | 256 | 1024 |
|---|---:|---:|---:|---:|
| **0** | **0** | **0** | **0** | **0** |
| 4 | 24% | 0 | 0 | 0 |
| 16 | 56% | 7% | 0 | 0 |
| 64 | 85% | 52% | 2% | 0 |
| 256 | 96% | 84% | 50% | 0.5% |
| 1024 | 99% | 96% | 84% | 50% |

Today's rule needs about 10,900 replots per segment of a full unit below history size 8 as well, the same as the
design without a shift. Between history sizes 2048 and 8192 shifts up to 256 converge to 10-11 replots per segment
(1024: 8), and all shifts reach the same effective unit size from history size 4096 on.

Without a shift the effective unit size reaches 2x very early (requirement 1 asks for below 2x), which the maintainer
accepts because it only affects the earliest history: 2x up to history size 256, at most 1.21x from 256 and 1.05x from
1024 on. Space never sits on segment 0 alone. Without a shift, a full unit needs about twice as many replots per segment
below history size 8 as with a shift of 4, and about the same from history size 64 on. The toy queue was run with shifts
of 4 and 1024, not without a shift. With a shift of 4, a full unit plotted from genesis with a plotter of 50 sectors per
segment of history time had almost every replot below shifted history size 4096 briefly invalid and a third of replots
between 4096 and 16384; with 200 sectors per segment, almost every replot below 1024 and 11% of replots between 1024 and
4096; with 1000 sectors per segment, replots were only invalid below 64 (about 30% of them; up to 256 with 64-segment
jumps). With `shift = 1024` no replot was invalid at 50 sectors per segment. A full 65 TiB unit at genesis is an extreme
case.

#### Period entropy

A replot period's entropy (`ReplotPeriodEntropy`) is the root of the super segment that includes the segment with index
`period_start - 1 - entropy_lookback`, so it is known at least `entropy_lookback` segments before the period starts.
Periods that start too early for that use segment 0 instead (`ReplotSchedule::entropy_segment_index()`, computed as
`4^period_index - entropy_lookback - 1` with saturation). A period has started for a block when the block's current
history size is at least `period_start`, that is when the index of the period of the current history size is at least
the period index (`ReplotPeriodIndex::has_started()`). `entropy_lookback` is 64 segments on the dev chain (see
[Schedule constants](#schedule-constants)). The rule was proposed by the round 2 review and was not simulated.

- The lookback of 64 segments keeps the schedule out of reach of reorganizations at the boundary: the root of the super
  segment that crosses the boundary depends on the beacon chain block that creates it, and a reorg there would change
  every unit's schedule for the whole period after farmers began replotting. The schedule becomes known slightly
  before the period starts, which adds nothing to the choices described in
  [Choices that remain](#choices-that-remain).
- Periods that start at history size `entropy_lookback + 1` or earlier all use the root of the super segment that
  includes segment 0. With a lookback of 64 these are periods 0 to 3 (history sizes below 256), so their positions are
  known from genesis (computed). That is the behaviour of the rejected fixed schedule for the first 256 segments, which
  is unavoidable at genesis.
- Grinding the root of the entropy super segment by the beacon chain block producer gains almost nothing (estimate from
  the review): positions are per (root, index) hashes, and 2^20 tries move a full unit's mean position by about 0.5% of
  a period and a 100-sector farm's by about 14%, once.

#### Validity

A sector of index `sector_index` plotted at `history_size` is valid in a beacon chain block with number `block_number`
and current history size `current_history_size` iff all of:

1. `history_size <= current_history_size`, otherwise `FutureHistorySize` (today's `FutureHistorySize` check of
   `verify_piece` stays too, before everything else);
2. `history_size` is the replot point of `sector_index` in the period of `history_size`, or history size 1 (the
   [genesis exception](#genesis-exception)), otherwise `NotAtReplotPoint`;
3. either history hasn't reached the sector's next replot point (`current_history_size < next_point`), or
   `block_number <= replot_point_block_number + grace_blocks`, where `replot_point_block_number` is the number of the
   beacon chain block that includes the super segment in which history reached `next_point`, otherwise `GraceEnded`,
   see [Grace](#grace). If `replot_point_block_number + grace_blocks` overflows, the grace has no end.

The next replot point of a sector at its replot point is the index's replot point in the next period, none if there is
no next period. The next replot point of a sector at history size 1 is the index's replot point in period 0 if that is 2
or 3, and the one in period 1 otherwise, the first replot point of the index above 1 either way. Until the period of
`next_point` has started, `next_point` can't be computed, isn't reached and the sector is valid; validity never flips
back, because `next_point` is at least the start of its period. There is no other bound: the grace ends validity
regardless of periods, also if history reaches further replot points of the index meanwhile (see [Grace](#grace) for
what that means for the number of valid sectors per index).

`ReplotPositionKey::check_sector()` checks the rule in this order and returns `Result<(), SectorValidityError>`. It
takes the two entropies as explicit parameters: `period_entropy`, the entropy of the period of `history_size`, and
`next_period_entropy`, the entropy of the period after it, needed only once that period has started at
`current_history_size`. A missing one is `MissingPeriodEntropy {period_index}` with the index of its period.
`replot_point_block_number` is needed only once the next point is reached (`MissingReplotPointBlockNumber` otherwise).
`ReplotPositionKey::next_replot_point()` computes the next replot point from the same inputs, so that callers can look
up `replot_point_block_number` after computing it, and callers find the periods to look up with
`ReplotPeriodIndex::from_history_size()`, `checked_next()` and `has_started()`. Both reject a history size above the
current one with `FutureHistorySize` (condition 1), so callers don't check it first. At current history size 1
nothing is needed: the sector at history size 1 is valid without computing `next_point`, which is above 1, so block 1
and a farmer before it need no period entropy.

#### Grace

```text
replot_point_block_number = target_beacon_chain_block_number of the super segment containing segment next_point - 1
last_grace_block          = replot_point_block_number + grace_blocks
valid while                 block_number <= last_grace_block
```

A super segment with `max_segment_index` makes the history size `max_segment_index + 1`, so the super segment containing
segment `next_point - 1` is the one in which history first reached `next_point`. Its `target_beacon_chain_block_number`,
`replot_point_block_number`, is the number of the beacon chain block that includes it (see
`derive_super_segment_for_block` in `crates/node/ab-client-consensus-common/src/consensus_parameters.rs`). A solution
in the block with `block_number` is verified against the history size from super segments included in blocks before it
(`previous_super_segment_header(block_number)`), so the block with `replot_point_block_number` still sees the old
history size, and the block after it is the first block that sees the point reached. A sector whose next replot point
has been reached stays valid in blocks `replot_point_block_number + 1` to `replot_point_block_number + grace_blocks`
inclusive, exactly `grace_blocks` blocks, without an end if the sum overflows. `replot_point_block_number` is the name
in `check_sector()`, `SolutionVerifyPieceParams` and the documentation of `ReplotSchedule::grace_blocks`, which states
the offset. The
grace starts when history reaches the new replot point of a sector index, not with a period, since each index has its
own replot point inside the period, and nothing else ends validity: the grace applies regardless of periods, also if
history reaches further replot points of the index within it.

- The grace is at least 1 block (`ReplotSchedule::new()` rejects 0 with `ZeroGraceBlocks`): a grace of 1 block keeps
  the old sector valid in the single block `replot_point_block_number + 1`. Counting the grace from the block with
  `replot_point_block_number` itself, as the units step first did, needed a minimum of 2 blocks, see alternative 36
  in [Alternatives considered](#alternatives-considered).
- The grace is counted in beacon chain blocks, not in segments of history: a super segment can conceptually contain
  arbitrarily many segments, so a grace in segments can be jumped over, with history passing `next_point` and
  `next_point` plus any grace in the same super segment, before the farmer could even react. What the grace has to
  cover is wall time: the propagation delay before the farmer acts on a new super segment and plotting. See
  alternative 32 in [Alternatives considered](#alternatives-considered) for the earlier grace in segments.
- "At most two valid sectors per index" is no longer strict, it holds for honest farmers: of the index's replot points,
  with history size 1 counted as the first point of every index, let the latest at or below the current history size be
  the current point. The sector at the current point is valid (its next point hasn't been reached), so there is always
  at least one valid sector per index, and the sector at the point before it is valid within its grace. An older sector
  is valid only while it is still within the grace after history reached its own next point, so more than two sectors
  are valid only if history crosses two or more replot points of the index within one grace window and someone plotted
  the points in between. An honest farmer only plots the latest point, so it is unaffected. In late history that
  requires a point at the very end of one period and the next one at the very start of the following period, both within
  one grace window, which is negligible. In the earliest history periods are only a few to a few hundred segments long,
  so history can cross replot points of an index in several consecutive periods within one grace window, and an index
  whose points in between were all plotted has one more valid sector than the number of points crossed for the rest of
  that grace window. How many points history crosses depends on how fast it grows, which consensus doesn't limit: a
  review constructed four valid sectors of one index (history sizes 1, 3, 4 and 23) with about 36 segments archived per
  grace window, and five or six with faster growth. This is the cost of the grace-only rule, which replaced the bound of
  the point after next for simplicity (alternative 37 in [Alternatives considered](#alternatives-considered)).
- A property test (`sector_validity_over_time`) checks with graces of 1 and 10 blocks, with history growing in random
  jumps of 1 to 300 segments and 1 to 20 blocks between super segments, in the first and the last block that sees each
  history size and on both sides of the end of every grace, that the sector at the latest point is valid, that a sector
  at an older point is valid exactly in the blocks `replot_point_block_number + 1` to
  `replot_point_block_number + grace_blocks` after history reached the point after it, also when the grace lasts
  beyond the next super segment, that nothing else is valid, and that `latest_replot_point()` returns the latest point.
  A second test (`latest_replot_point_is_the_only_one_before_next`) checks for 8 sector indices, every current history
  size up to 300 and every history size up to it that a sector is valid with its next replot point above the current
  history size exactly when it is at `latest_replot_point()`, which the farmer relies on (see
  [Farmer behaviour](#farmer-behaviour)).
- However far one super segment takes history, the old sector stays valid for the whole grace after the block that
  includes it, so the farmer always has `grace_blocks` blocks to react. If it misses the grace (offline, or plotting too
  slowly), the old sector becomes invalid and the farmer plots the index at its latest replot point. A missed grace
  costs farming time, not correctness.
- Effective unit size (estimate, not simulated): the share of indices within their grace at a time is about the number
  of segments archived during `grace_blocks` divided by `history_size * ln 4`, so the effective unit size is about 1
  plus that, and at most 2x for honest farmers. With a grace during which 64 segments are archived it is about 1.011x at
  history size 4096 and 1.0007x at 65536; it shrinks as history grows unless segments per block grow as fast.
- `grace_blocks` must cover the propagation delay plus plotting time of the sectors that become due in one super
  segment. The farmer passes each new super segment to its plotting scheduler only after a random delay of 1 to 10
  minutes (`NEW_SEGMENT_PROCESSING_DELAY`), which gives newly archived pieces time to spread over the network; a burst
  of super segments costs at most one extra delay, because the farm only sees the newest one after the delay. A super
  segment of `jump_size` segments makes a share `jump_size / (history_size * ln 4)` of every plot due (see
  [Properties](#properties)), and plotting also has to wait for the newest segments that the recent history share needs.
  The dev chain uses 360 blocks, about an hour with a block about every 10 seconds on average, as a placeholder; the
  maximum delay alone is about 60 blocks. The real value is not chosen yet (see
  [Open and unverified points](#open-and-unverified-points)).

#### Schedule constants

`entropy_lookback` and `grace_blocks` are the fields of `ReplotSchedule` (`HistorySize` and `BlockNumber`), one value
that is the `replot_schedule` field of `ConsensusConstants`, where `min_sector_lifetime` was, and of
`FarmerProtocolInfo`, and that `SolutionVerifyPieceParams` carries to verification. `min_sector_lifetime`,
`SectorId::derive_expiration_history_size()` and `HistorySize::sector_expiration_check()` are removed.

- `ReplotSchedule` is validated as a whole: its fields are `pub mut(self)`, readable everywhere and writable only by the
  type, and its `const` constructor `ReplotSchedule::new()` returns `ReplotScheduleError::ZeroGraceBlocks` for a grace
  of 0 blocks (see [Grace](#grace)). The entropy lookback is at least 1, since `HistorySize` is nonzero.
- SCALE (`Encode`, `Decode`, `MaxEncodedLen`) and serde (camel case `entropyLookback`, `graceBlocks`) are written by
  hand, since the derive macros don't accept `pub mut(self)` fields, and decoding and deserialization go through
  `ReplotSchedule::new()`, so an invalid schedule can't be constructed or decoded: a farmer can't decode an invalid
  value from a node.
- A `TODO` next to `grace_blocks` notes that a non-zero block number type would make the check in the constructor and
  the hand-written codecs unnecessary. Such a type (a `NonZeroBlockNumber`, say) was discussed earlier without finding
  enough justification for it, so the type stays as it is for now. Making `grace_blocks` a plain `NonZeroU64` with
  `pub` fields and derived codecs would remove about 110 lines from `ab-core-primitives` (plus tests), but was
  rejected because it isn't type safe: the grace is a number of blocks added to block numbers, and a raw integer loses
  the `BlockNumber` type (alternative 41 in [Alternatives considered](#alternatives-considered)).
- The chain spec builds the schedule in its `CONSENSUS_CONSTANTS` constant with a `match` on `ReplotSchedule::new()`
  that panics on an error, so an invalid value fails compilation. The dev chain uses an entropy lookback of 64 segments
  and a grace of 360 blocks (a placeholder with a `TODO`, see [Grace](#grace)).
- Replacing `min_sector_lifetime` with `replot_schedule` changes the farmer RPC JSON and the SCALE encoding of
  `FarmerAppInfo` and of cluster plotting requests.
- The ratio of 4 between periods and the square-root computation of replot points stay in code: the factors and the
  bound of 32 periods (indices 0 to 31) for 64-bit history sizes are built on them. The dev chain may use smaller
  values of `entropy_lookback` and `grace_blocks` than production.

#### Recent history share

`recent_history_fraction` goes from 1/10 to 1/5 (in the chain spec of the units step, with test and benchmark values
following it), `recent_segments` stays 5. In `derive_piece_index` that means odd piece
offsets in the first 40% of a sector instead of the first 20%, and the recent policy starts from 25 segments of history
instead of 50. Half a plot per doubling replots less than today's rule (0.69 of a plot), which thins new history; 1/5
moves coverage from over-covered old history to under-covered new history. Simulated relative coverage (1.0 means pieces
spread evenly over all history; time average in a static network, ratio to today in parentheses):

| Age band of history | Today (1/10) | Replot schedule, 1/10 | Replot schedule, 1/5 (chosen) | Replot schedule, 1/4 |
|---|---|---|---|---|
| Oldest 0-25% | 1.591 | 2.162 (1.36) | 1.993 (1.25) | 1.909 (1.20) |
| 25-50% | 1.391 | 1.154 (0.83) | 1.186 (0.85) | 1.201 (0.86) |
| 50-75% | 0.735 | 0.503 (0.68) | 0.570 (0.78) | 0.603 (0.82) |
| 75-90% | 0.352 | 0.226 (0.64) | 0.297 (0.84) | 0.333 (0.95) |
| 90-98% | 0.190 | 0.118 (0.62) | 0.191 (1.00) | 0.227 (1.19) |
| 98% to the newest 6 segments | 0.130 | 0.080 (0.62) | 0.152 (1.17) | 0.188 (1.45) |

- 1/5 restores the newest 10% of history to today's coverage; the 50-90% bands stay 16-22% below today, and the oldest
  quarter is 25% above. The gap in the middle comes from the lower replot rate, and raising the share doesn't fully
  close it (1/4 gets the 75-90% band to 0.95 of today, 3/10 to 1.05).
- More recent segments don't help: 20 instead of 5 leaves every band unchanged to three digits and cuts coverage of the
  newest segment 4x. Spreading the share over a window proportional to history starves the newest segments.
- The share adds no choice: every segment is in the 5-segment window of the replot points just above it, also when
  history jumps.
- A sector plotted at a replot point always needs the newest 5 segments below it (4% of the sector from the single
  newest one), so plotting can't start before they are available, and the piece cache has to serve them.

#### Farmer behaviour

As implemented in the reference farmer (`crates/farmer/ab-farmer/src/single_disk_farm/plotting.rs`) by the units step:

- Sector indices are dense: a sector's index is its position in the plot file, from 0 up to the number of sectors of
  the farm minus 1, as today. Sector metadata is stored in the order of sector indices.
- The farm creates its single `FarmCommitments` at start, derives the `ReplotPositionKey` from its root once and takes
  the `ReplotSchedule` from `FarmerProtocolInfo`.
- Plotting target: every sector is plotted at the latest replot point of its index at or below the current history
  size (`ReplotPositionKey::latest_replot_point()`), whether the index is new, due for replotting or missed its grace.
  That is the point in the period of the current history size if it isn't above it, otherwise the point in the
  previous period, or history size 1 in period 0 (the genesis exception). It needs the entropies of the current and
  the previous period, and none at history size 1. The current history size is the larger of the one the scheduler saw
  when it queued the sector and the one the node reports, since either may be behind the other.
- Plotting is skipped as redundant only if the old sector is exactly at the target. That happens when a sector is
  queued again before it was replotted. An old sector at any other history size is replotted, since it is either
  invalid or ahead of what the node knows. A skipped sector is released from the sectors being modified.
- Dummy metadata, which replaces a lost or corrupted sector, has history size 1 and gets no special treatment: it is
  replotted once history size 1 is no longer the latest replot point of its index, like it used to expire after the
  minimum sector lifetime. Only in the earliest history, before history reaches the first replot point of its index
  above 1, is it at the latest point and stays unplotted.
- If an entropy that the target needs isn't known to the node yet, replotting an existing sector is skipped (and the
  scheduler queues it again with the next super segment), while a new sector index is retried after a delay of one
  second (`PLOTTING_RETRY_DELAY`), because initial plotting queues every new sector only once.
- Plotting is driven by new super segments. The scheduler receives whole super segment headers (instead of max segment
  indices) after a random delay of 1 to 10 minutes (`NEW_SEGMENT_PROCESSING_DELAY`) for propagation of the new pieces,
  and keeps only the newest one, so a burst of super segments costs at most one extra delay.
- The scheduler decides with `latest_replot_point()` alone: a sector needs replotting exactly when its history size
  isn't the latest replot point of its index at the current history size. At every new super segment it fetches the
  two entropies that the plotter uses for its target, of the period of the current history size and of the previous
  period (`latest_point_entropies()`, shared with the plotter; none at history size 1), and then checks every sector
  without any further lookup:
  - a history size above the current one: the sector was plotted with a node that was ahead of the farmer's, nothing
    to do;
  - the latest replot point unknown, because the node doesn't know an entropy yet: checked again with the next super
    segment, with one warning per super segment for all such sectors;
  - at the latest replot point: valid, nothing to do;
  - anything else: the sector needs replotting and is queued.

  Nothing is checked at history size 1 (before the first super segment), where every sector is at the latest replot
  point of its index or above it. With no awaits per sector, the sector metadata lock isn't held across awaits.
- Why that is the same decision as with `check_sector()`: a sector at the latest replot point of its index is valid
  and its next replot point is above the current history size: if the latest point is below the index's replot point
  in the current period (a point of the previous period, or history size 1), its next point is that replot point, which
  is above the current history size, otherwise the latest point is the replot point in the current period and its next
  point is in the next period. Every older replot point of the index has
  its next point at or below the current history size, so a sector there is due within its grace or missed it, and any
  other history size isn't a replot point, so a sector there is invalid. So "valid and the next point not reached" is
  exactly "at the latest replot point", and everything else needs replotting. A core test checks the equivalence (see
  [Grace](#grace)), and a review checked `check_sector()` against `latest_replot_point()` for about 43 million cases.
- So the farmer needs neither the block from which the grace is counted nor the entropy of the period after a
  sector's period. It no longer distinguishes a sector due within its grace from one that missed its grace (or isn't
  at a replot point): it replots all of them the same way, at the latest replot point, as soon as plotting capacity
  allows. That replaced a scheduler that called `check_sector()` for every sector (alternative 40 in
  [Alternatives considered](#alternatives-considered)).
- Queued sectors are sorted by their latest replot point, ascending, ties by sector index: an older latest point was
  reached earlier, so the grace of the sector that needs replotting ends earlier. The margin of one segment before
  expiration that the farmer used to keep is gone, since the grace covers propagation and plotting.
- Every change of the state of a sector is reported once, to the sector update handlers and to metrics, rather than at
  every super segment until the sector is replotted. `SectorExpirationDetails` keeps its variant names with new
  meanings: `Expired` is a sector that needs replotting, whether it is due within its grace, missed it or isn't at a
  replot point, and `Determined {expires_at}` is the segment index of the next replot point (`next_point - 1`),
  reported only when it is cheaply known: when the index's replot point in the current period is above the current
  history size, from the entropy that was fetched anyway. A sector at the replot point of the current period has its
  next point in the next period, which isn't reported. `AboutToExpire` is removed from the details and from the
  metrics, since nothing distinguishes a sector within its grace anymore. In the metrics a sector moves from plotted
  to expired once when it needs replotting and back once it is replotted.
- `select_history_size()`, `max_used_history_size` and the retry loop for a minimum sector lifetime of one segment are
  gone.
- Custom software could still choose which indices to populate within a period (see
  [Choices that remain](#choices-that-remain)), for example a new sector at the unused index with the latest replot
  point at or below the current history size, avoiding an index whose next point is closer than one plotting time,
  which stores the freshest history. The reference farmer doesn't: the gain is small and happens once (lifetimes mix
  after one period), it is the kind of choice the design minimizes, and indices that don't match offsets in the plot
  file would be a large change of the farmer.
- A farm returning from being offline finds a share of its plot due at once that depends on how much history grew (see
  below), not on wall time.

### Properties

Simulated unless stated otherwise. Round 1 simulated the fixed per-index schedule (rejected) and today's rule, round 2
the agreed per-period random schedule with genesis shifts of 0 (the agreed design, without a shift), 256 and 1024;
steady-state results don't depend on the shift once history is much longer than it, and where the figures below come
from a simulation with a shift, their history sizes are shifted history sizes. The early-history figures by shift in
[Genesis exception](#genesis-exception) come from the same simulation code.

- **Flat replot rate.** Replots per segment times history size divided by sectors is 1/ln 4 = 0.721, flat within
  0.717-0.726 over 9% history windows, including across global period boundaries (0.724 just below and 0.720 just
  above history size 1024, for example): positions are log-uniform and independent between periods, so a boundary is
  not a replot event. Today's rule: 1.178. In a growing network where 60% of farms join late, the schedule is unchanged
  and today's rule varies between 1.10 and 1.22.
- **Half a plot per doubling.** Exactly one replot per index per 4x of history, so 0.5 replots per sector per
  doubling on average. Distinct sectors replotted per doubling: 0.489 on average, 0.4375 when the doubling straddles a
  period boundary (some sectors replot twice, others not at all). Today: 0.82 replot events and 0.696 distinct sectors
  per doubling.
- **Random lifetimes.** The ratio of an index's next point to its current one is between about 1 and 16, median 4, mean
  4.68; the share below a ratio follows `log4(ratio)^2 / 2` up to ratio 4 (closed form, confirmed on 2 million samples):
  0.24% of sectors live less than 10% of history growth, 12.5% less than one doubling, 50% less than 4x, 87.5% less than
  8x.
- **No lasting effect of cherry-picking.** A cohort with 80% of all space joining at once (a 5x surge) and choosing
  indices whose replot point just passed leaves a gap of one period, then nothing: the replot rate dips to 0.13 during
  the gap and never exceeds 0.73, and the share of all sectors replotting in a 6% window at 4x and 16x the surge history
  size stays at the steady 4.3%. During the gap coverage of the 90-98% band falls to 0.018. Under the rejected fixed
  schedule the same cohort replots 82% of all sectors within a 6% window at 4x and again at 16x, forever; under today's
  rule with cherry-picked expirations, 76% and 37%. An honest surge leaves no trace (rate 0.711-0.731).
- **Late joiners look like incumbents.** A joiner arriving when part of the current period has passed plots the rest,
  one minus the elapsed fraction of the period, of its sectors at previous-period points. Its plot has the same
  distribution of history sizes as everyone else's (mean plotted history size about half of the current one), with a
  tail down to 1/16 of the current history size instead of 1/4 under a fixed schedule. Today a joiner plots at the
  current history size.
- **Return from offline.** Share of a plot due at once after history grew by a factor of 1.5: 0.29 (today
  0.48), 2: 0.48 (today 0.68), 4: 0.83, 16: all of it.
- **Small farms are noisier.** Without a fixed spacing, a farm's replots are a binomial draw. Share of its own plot
  replotted per 9% window of history (mean 0.0625), minimum to maximum over time: 0.01-0.13 for 100 sectors (today
  0.04-0.19), 0.044-0.086 for 1000, 0.056-0.069 for 16384, 0.060-0.065 for 65536. Averages are unaffected.
- **Retention shape.** Coverage of history newer than the current period start is the same as with a fixed schedule
  (closed form). The older half breathes with the global period, because mid-period some sectors are still at
  previous-period points as old as 1/16 of the current history size: the 25-50% band moves between 1.00 and 1.35. The
  shape doesn't depend on joins or surges.
- **History jumps.** A jump of `jump_size` segments makes a share `jump_size / (history_size * ln 4)` of every plot
  due at once: 2.3% at history size 2048 with a 64-segment jump, 0.07% at 65536. Their grace counts from the block
  that includes the super segment of the jump, however many segments it carries.
- **Units per farm.** One unit per identity by construction, against 756 units for a farm of about 1000 sectors and 2421
  for 16384 sectors at history size 10,000 with today's rule (12977 for 16384 sectors at history size 204,800).
- **Effective unit size.** At most 2x for honest farmers; a farm that plots the points in between can briefly exceed it
  in the earliest history, by as many sectors per index as history crosses points within one grace window (see
  [Grace](#grace)). With the
  grace in beacon chain blocks it is about 1 plus the share of indices within their grace, which shrinks as history
  grows (estimate, see [Grace](#grace)); the simulated 1.011-1.012x at large history were for the earlier grace of 1/64
  of history. See [Genesis exception](#genesis-exception) for early history.

### Choices that remain

All replot points of a period are public from shortly before it starts (and `farm_commitments_root` is known after the
unit's first reveal), and most units are expected to be sparse (under 16 TiB of 65 TiB). Within a period a sparse unit
can still choose which indices it populates:

- A farmer adding space partway through a period can pick indices whose point already passed, saving once the remaining
  fraction of the period's replot per sector. Lifetimes then mix after one period.
- At each period start a sparse farmer can move to indices whose point in this period is late and plot them at their
  previous-period points. It then never stores the current period's history (its sectors are 4x to 16x old), at the
  cost of one replot per sector per period like everyone else, but all within the grace after the boundary, or with
  downtime. With the earlier grace of 1/64 of history that meant about 89 times the average plotting speed
  (64 x ln 4); with `grace_blocks` it means replotting the whole plot within a fixed number of blocks, a multiple of
  the average plotting speed that grows as periods take longer in wall time. For bands above 75% of history such a
  farmer contributes nothing 79% of the time; a 20% adversary can cut coverage of young history by up to 20% (closed
  form, not simulated). Today's rule has the same "old history only" strategy with cherry-picked expirations at about
  one replot per doubling.
- No strategy gets below one replot per index per period: any plot expires either at a known point in this period or
  at a random position in the next one.
- Grinding `farm_commitments_root` after the period entropy is known costs about a millisecond per root (varying one
  chain leaf) and gives nothing to a full unit (2^20 tries shift about 1% of indices) and nothing to sparse units that
  they don't already have; it still wins at most the current shard rotation, as before (estimate from the review).

So requirement 3 is met only partly: there is no lasting choice, but within one period a sparse unit can choose to hold
history between 4x and 16x old.

### Rejected variants

Details and reasons are in [Alternatives considered](#alternatives-considered) (items 19 to 41): farm commitments per
history size and ways to limit their number, a fixed replot schedule per index with a public phase and a 16-bit phase
grid, a linear base, a ratio of 2, other grace bounds, a genesis shift (replaced by the genesis exception), successor
units for seal keys, other seal key counts, other ways to restore coverage of new history, a unit index, a table of 257
literals for replot points, a grace in segments of history, schedule constants in code, separate schedule fields, other
position hash constructions, counting the grace from the block that includes the super segment, a bound of the point
after next next to the grace, invalidating at the period after the next point's period, lookup callbacks instead of
explicit entropy parameters, a farmer scheduler that calls `check_sector()` with lookups of the block the grace is
counted from and `grace_blocks` as a `NonZeroU64`.

## What changes for farmers

State per unit (identity), created once with the identity:

- `FarmCommitments`: the chain ends and `farm_commitments_root`, in memory (4 KiB);
- from step 4, the seal key commitments: the 4096 roots of the 256-key subtrees and the root of the seal key commitments
  tree (64 KiB), stored on disk under a checksum and regenerated (about 47 seconds of one core) only if missing or
  corrupt, plus the prepared paths and subtrees for the next keys in memory (see [Seal keys](#seal-keys));
- from step 4, one seal key counter.

This replaces per-history-size state. After step 2 the farmer keeps `FarmCommitments` per history size in
`FarmCommitmentsCache`, an LRU cache of 32 history sizes. The first version of the step 4 branches replace it with
`RecentFarmCommitments`, which keeps farm commitments for the 32 most recent history sizes, creates each at most once
(with seal keys, several seconds per history size), evicts the oldest, and makes auditing, the piece reader and sealing
skip sectors whose history size has no entry, with the expiration scheduler treating them as expired. With one unit per
identity all of that collapses to one `FarmCommitments` per farm identity, created at farm start, which the units step
implements: `FarmCommitmentsCache` is removed, `FarmCommitments::new()` no longer takes a history size, and `schnellru`
and `triomphe` are no longer dependencies of `ab-farmer-components`. Partial trees of the
seal key commitments tree (the 2^8-leaf subtrees and the 2^12-leaf tree above them) stay farmer implementation details
in `ab-farmer-components`, built with the public `SealKeyCommitmentsMerkleHasher`; consensus only has
`SealKeyCommitmentsMerkleTree`.

Plotting follows the [replot schedule](#units-and-the-replot-schedule): `select_history_size` and
`max_used_history_size` go away, every sector is plotted at the latest replot point of its index at or below the
current history size, and the scheduler replots an index when history reaches its next replot point instead of at a
random expiration, checking at each new super segment whether every sector is still at the latest replot point of its
index and queueing the others by their latest replot point, oldest first (see [Farmer behaviour](#farmer-behaviour)).
Sector indices stay dense, equal to positions in the plot file. The farmer needs the entropies of the current and the
previous period from its node (from super segment headers looked up by segment index), not the block at which a grace
starts, and a sector can only be plotted once the newest 5
segments below its replot point are available (see [Recent history share](#recent-history-share)). Sector IDs change
with farm commitments per identity, so existing plots are invalid.

RPC changes between farmer and node:

- `SlotInfo` carries `shard_rotation_index` instead of the shard membership entropy and the number of shards (step 2).
  The revealed shard membership commitment and its proof depend only on the shard rotation index, so the farmer no
  longer needs to know anything about shards. It audits once against the solution range it gets from the node, and the
  node decides which chains a solution qualifies for.
- `FarmerProtocolInfo` carries `replot_schedule: ReplotSchedule` (entropy lookback and grace blocks) instead of
  `min_sector_lifetime` (units step), which changes the farmer RPC JSON and the SCALE encoding of `FarmerAppInfo` and
  of cluster plotting requests; a farmer can't decode an invalid schedule (see
  [Schedule constants](#schedule-constants)).
- `FarmerShardMembershipInfo` carries the identity hash, the shard membership commitments seed and the seal key
  commitments root of each identity instead of history sizes (the units step removes the history sizes, step 4 adds
  the root), see [Node](#node). The shard membership commitments seed
  it carries is domain separated and reveals nothing about seal keys, and the farmer trusts its node anyway.
- `BlockSealInfo {pre_seal_hash, identity_hash}` keeps its shape (with `public_key_hash` renamed): the identity hash
  identifies the unit and so its seal keys. (The first version of the step 4 branches add the history size of the
  solution, which identified the seal keys of a history size.)

Sealing:

- The farmer picks the seal keys by the identity hash in `BlockSealInfo` and still signs blindly, it doesn't need to
  know the solution or the chain.
- Every request gets a fresh key. There is no rule of one seal per solution and chain: it can't be enforced from what
  the farmer sees, isn't needed for key safety, and would refuse a legitimate request for the same solution on a
  different parent.
- 3 keys are kept prepared ahead (one solution seals at most 3 blocks: beacon chain, intermediate shard and leaf
  shard), as the capacity of the channel between the seal keys worker and the client. After a key is taken the worker
  durably counts the next one and prepares it off the sealing path; sealing only waits if all 3 are taken before that
  completes (the node waits at most 500 ms for a seal). A restart or a crash skips at most those 3 keys. Farm storage
  is always SSD (SATA or NVMe).
- The counter is `next_seal_key_index`, the index of the first key that was never handed out, stored in two fixed
  4 KiB copies (A/B) at the start of `seal_keys.bin`, each a SCALE-encoded sequence number and `next_seal_key_index`
  inside a BLAKE3 checksum, padded with zeros. Writes alternate between the copies, each followed by `fdatasync`; on
  open the valid copy with the higher sequence number wins, so a torn write never loses the counter. Bytes are expected
  to stay intact once synced: if the latest copy is corrupted later, the previous one is used and the last handed-out
  key is handed out again. A rule that skips keys in that case was considered and dropped as too paranoid. Eventually
  all farm metadata is meant to be one flat file.
- `SingleDiskFarm::open_or_create_identity()` creates and pre-allocates `seal_keys.bin` and writes the initial counter
  (`SealKeys::create()`) before a new identity; the commitments region starts invalid and is generated on first open,
  once the identity exists. Creation keeps a valid counter that already exists (with a warning if it is not zero), so a
  lost and restored identity, or an interrupted wipe, never resets the counter. A counter without a valid copy is
  written again only if its second copy was never written, which is what interrupted creation leaves (the second copy
  is first written when the first key is handed out); otherwise it is an error. (The first version of the step 4
  branches had a separate counter file per history size with up to 337 history sizes per copy, beyond which sealing
  failed with `TooManyHistorySizes`; a later version had one counter in its own file, a writer thread with a condvar
  and a separate block sealer with a lock and background subtree preparation, replaced by the client and worker for
  simplicity.)
- The farm opens seal keys during init on the farming thread pool (their root feeds `FarmCommitments::new()` and
  `FarmerShardMembershipInfo`) and runs the worker like plotting: on a dedicated thread, selecting between
  `SealKeysWorker::run()` and the farm's stop signal, joined on drop in the farm's background tasks. A worker error (a
  failed write or a subtree root mismatch) stops the farm like a plotting error. `SingleDiskFarm` signals stop before
  its background tasks drop, and they drop before the farm lock (struct field order), so the last counter write
  completes before the lock is released by construction. Nothing is written before the worker runs, so a farm that
  fails to start skips no keys.
- Once fewer than 10% of the unit's 2^20 keys remain, the farmer logs a warning on every seal; the worker logs once all
  keys are handed out; messages say the farm needs to be wiped.
- There is no memo of the last seal: the node sends each pre-seal hash once, and the caching proxy only replays the
  latest request to a new subscriber, which then seals it with a fresh key. Two seals of one pre-seal hash with
  different keys are harmless; only one key signing two different messages is not. (An earlier version answered a
  repeated pre-seal hash from a one-entry memo; it was removed as solving no real case.)
- The node forwards the first seal submitted for the current pre-seal hash by any RPC client without checking it
  (block import checks it), as it did for block production before. Before step 4 the node RPC server rejected a seal of
  another key or with a bad signature and kept the senders for a valid one; now any client subscribed to block sealing
  can submit a garbage seal first and lose the slot's block. That is accepted: the farmer and its node trust each other,
  and checking would duplicate what block import does.

Failure handling:

- The counter is stored next to the identity and is only ever deleted together with it (`SingleDiskFarm::wipe` deletes
  the identity first, then `seal_keys.bin`, so a crash in between can't leave an identity without a counter). Both
  copies being invalid, or an identity without `seal_keys.bin`, is a hard error that stops the farm and says it needs to
  be wiped. That is the final rule, not a placeholder: any key of the identity may have been used, and with one unit per
  identity there is nothing to fall back to. Treating every key as used would keep the farm farming, but it could never
  seal, so its solutions would be useless; the only way out is a new identity and a full replot either way. (With farm
  commitments per history size, a planned step 5 would have counted every history size up to the node's current one as
  exhausted and kept plotting newer ones; it was dropped with that design.) Otherwise a farm restarted from just its
  identity would use its seal keys again from zero. The highest key index seen on chain is only a lower bound, because
  seals of blocks that weren't included are not visible.
- Copying a farm with its counter, restoring an old backup or sharing a farm between two processes with
  `--disable-farm-locking` would reuse keys (see
  [Key reuse and counter loss](#key-reuse-and-counter-loss)), but it makes no practical sense and isn't expected to
  happen, so there is no mechanism against it.
- Sectors of a unit whose seal keys are exhausted can still find solutions but can't seal them. Farm commitments are
  deterministic in the identity, so new keys mean a new identity and replotting the whole unit. With 2^20 keys a full
  unit at 1 PiB per leaf shard lasts about 5.2 years; this mostly matters for small networks, where a dominating farm
  can use its keys in days to weeks (see [Seal keys](#seal-keys)).

## Security analysis

### Security level

N16 gives 128-bit security against classical attackers for forging a seal: preimage-type attacks on WOTS+C chain values,
on a message digest with the same digits, and on shard membership commitments. Against a quantum attacker, Grover's
algorithm reduces those to about 2^64, which matches NIST category 1, the same as SLH-DSA-128. Collisions found by the
farmer on 16-byte tree nodes cost about 2^65 classically for a choice between two shards (see
[Hash sizes and grinding](#hash-sizes-and-grinding)); quantum collision search on 128 bits stays around 2^64 in
realistic cost models.

### 65 TiB cap

`SectorId` is deterministic in `(identity_hash, sector_index, history_size, farm_commitments_root)`. A farmer can choose
the subtrees freely (verifiers can't check how they were derived), but any different root has its own independent
rotation, because the root is the key of shard derivation and itself depends on the identity hash through
`farm_commitments_root_key`. Equal roots under different identity hashes need a 256-bit collision, and a copied public
root is useless without the chain values and seal keys behind it. The cost of more roots is the farmer's own:
following more shards.

The history size is an input of `SectorId` but not of shard derivation, so it is the replot schedule that bounds a unit:
an index's latest replot point is valid and, within the grace, the point before it, so an honest farmer has at most 2 x
2^16 valid sectors per `farm_commitments_root` at any time, however history jumps and whatever `grace_blocks` is. More
are valid only for a farm that plotted the points in between when history crosses two or more replot points of an index
within one grace window: negligible in late history, and in the earliest history one more than the number of points
crossed, for the rest of that grace window (see [Grace](#grace)). With the grace in beacon chain blocks the effective
unit size is about 1 plus the share of indices within their grace, which shrinks as history grows (estimate); it reaches
2x in the earliest history, below history size 256 (see [Genesis exception](#genesis-exception)). With farm commitments
per history size the history size went into the root instead, and each history size was its own unit.

So the invariant is: every input of `SectorId` except `sector_index` and `history_size` also determines shard
derivation, and `history_size` is limited to about two valid values per index by the replot schedule (see
[Grace](#grace) for the exceptions). Two early proposals violated the first part, see
[Alternatives considered](#alternatives-considered):

- Putting a per-sector key root (and a nonce) into `SectorId` lets the farmer create unlimited sector IDs per unit.
- Dropping `farm_commitments_root` from shard derivation (deriving the shard from the shard membership commitment only)
  lets the farmer change `seal_key_commitments_root` or unused leaves to get new farm commitments roots with identical
  rotations, or set all shard membership commitments equal to put all sectors of all its identities onto one shard
  forever.

Shard draws of units are independent as long as their roots differ, whatever the seeds, chains or identity hashes; that
is all requirement 6 needs, so it holds for custom implementations that derive their secrets differently. The replot
positions are public from shortly before a period starts but don't enter the shard draw.

### Privacy of assignment

- Shard membership commitments are private until revealed, and those of later rotations are preimages of revealed
  ones.
- Leaves of the shard membership commitments tree are chain ends, which are never shard membership commitments, so
  revealed proofs don't expose private values.
- The path in the seal key commitments tree exposes hashes of WOTS+C public keys, which say nothing about shards.
- One win reveals the shard of the whole unit, up to 65 TiB, for the rest of that rotation; with farm commitments per
  history size it revealed only the share plotted at one history size. Future rotations stay private.
- After the first reveal, `farm_commitments_root` is known, so anyone can compute the unit's replot points once each
  period's entropy is revealed, shortly before the period starts. That says which indices are due when, not where the
  unit is assigned.
- See [Shard membership commitment chains](#shard-membership-commitment-chains) for what happens after the shard
  rotation index wraps around the chains, which with one unit per identity affects every unit that lives about 30
  years.

### Per-shard variance of honest space

With one shard draw per 65 TiB unit instead of one per history size, honest space in a leaf shard is lumpier: a full
honest unit used to be thousands of small units spread almost evenly over shards and is now one draw. The probability
that an adversary has at least as much space as honest farmers in a given shard and rotation depends only on space per
leaf shard divided by unit size, not on the number of shards, which only multiplies the number of trials. The adversary
can't aim: the draw uses future proof of time entropy and secret chain values.

Simulated (exact compound-Poisson computation on a 1 TiB grid, Monte Carlo cross-check within 1%), an adversary with 20%
of all space in full 65 TiB units, probabilities per shard and rotation:

| Honest unit sizes | Honest standard deviation / mean, 1 PiB per leaf shard | Adversary at least honest, 1 PiB per leaf shard | Same, 10 PiB per leaf shard |
|---|---|---|---|
| Perfectly smooth | 0 | 2.7e-5 | |
| Today, about 1 TiB units | 0.035 | 3.0e-5 | 2.4e-36 |
| All 4 TiB | 0.070 | 5.3e-5 | |
| All 16 TiB | 0.140 | 2.7e-4 | |
| 70% of space in 1-16 TiB identities, 30% in full units | 0.176 | 5.4e-4 | 4.7e-25 |
| 50% / 50% | 0.212 | 1.3e-3 | 1.1e-21 |
| All full 65 TiB units | 0.282 | 8.9e-3 | 1.5e-15 |

- At 1 PiB per leaf shard the adversary's own lumpiness already dominates: even with perfectly smooth honest space the
  probability is 2.7e-5, as an adversary can already plot 65 TiB at one history size today. Fixed units raise it about
  20x for a realistic mix and about 300x if all honest space is in full units. With 1024 leaf shards and 24 rotations a
  day, 5.4e-4 is about 4800 shard-rotations a year.
- At 4 PiB per leaf shard the worst case (all honest space in full units) is 3e-7 (review's computation); at 10 PiB a
  20% adversary is negligible under every distribution.
- A 33% adversary at 1 PiB per leaf shard has 1.8e-2 today and 4e-2 to 1.1e-1 with fixed units; about 1e-4 at 4 PiB
  (review's mix); at 10 PiB 5e-11 today against 3e-8 to 9e-6.
- Guidance, not a decision: size leaf shards for at least about 4 PiB of expected space (10 PiB if a 33% adversary must
  be tolerated). This is an input for choosing the number of shards. What an adversary can do with a majority in one
  leaf shard for one rotation is not modelled; the farm size mixes are guesses.

### Hash sizes and grinding

Once the shard depends on the revealed value, the tree must resist collisions found by the farmer who builds it: two
openings of the same root mean two valid values and two shards to choose from. Generic cost of any extra choice is at
least `2^(node_bits / 2)`. For the original 2^20-leaf tree, a practical strategy (two colliding subtrees under one node
near the top, found with a claw search) gives a choice between two values at every position for one collision.
Estimated costs for that tree at about 2^34 BLAKE3 compressions per second per GPU (assumed throughput):

| Node size | 2 choices at every position | Larger choices (rough, method not verified) |
|---|---|---|
| 8 bytes | about 2^37.8 compressions, seconds | 32 choices (about 30x concentration on one shard): about 2^52, about 3 GPU-days; 1024 choices: about 2^61.5, about 6 GPU-years |
| 12 bytes | about 2^53.8, about 10 GPU-days | |
| 14 bytes | about 2^61.8, about 7 GPU-years | |
| 16 bytes | about 2^69.8, about 1900 GPU-years | |

For the 2^8-leaf shard membership commitments tree, verifiers only see a proof path, so a sibling node doesn't have to
be a real subtree. A claw
`keyed_hash(tree_key, chain_end || sibling_a) = keyed_hash(tree_key, other_chain_end || sibling_b)`, where `chain_end`
and `other_chain_end` are two chain ends for the same chain index and the siblings are arbitrary 16-byte values, costs
about 2^65 compressions (about 70 GPU-years) and gives a choice between two shard membership commitments, and so between
two shards, during the 2^10 rotations of that chain. A claw higher up the tree covers more chains, but the chains under
an arbitrary sibling become unusable, or each candidate costs more when the sibling is varied through a real chain end
(about 8 compressions per candidate). `choice_count` choices cost roughly `(choice_count - 1) x 2^65`. The 32-byte
`farm_commitments_root` doesn't raise this floor, because the 16-byte tree root is its input. These estimates come from
the audit of step 2 and were not verified independently.

With a 16-byte farm commitments hash (rejected alternative 17), the cheapest route to two choices in every rotation
would go through it: a claw on the farm commitments hash with two different sets of shard membership commitments costs
about 2^66 compressions (giving up the upper half of the seal keys; about 136 GPU-years), or about 2^69 when varying a
single dummy key leaf. With the chosen 32-byte `farm_commitments_root` this route needs about 2^128. A collision inside
a shard membership commitment chain only gives a choice in later rotations of that one chain and costs up to about 2^75.
These were estimated during the review and not verified independently.

With `choice_count` choices among `leaf_shard_count` leaf shards, the chance of landing in a target shard is about
`choice_count / leaf_shard_count`, so `choice_count` is the concentration factor. 8 and 12 bytes are insufficient. The
decision is 16-byte nodes and values everywhere (shard membership commitments, chain steps and both trees), with a
32-byte `farm_commitments_root`.

A collision set can be reused by every farm of a chain. That was already true when hash keys were derived per identity
hash: nothing checked the identity hash, so anyone could adopt the identity hash a published collision set was made for
and use it with their own seal keys, getting an independent farm commitments root with the same choice of shards (found
by the review of the identity hash removal; the earlier version of this paragraph claimed the opposite). Since the
removal of the identity hash, the keys of the shard membership commitments tree are the same for all farms of a chain
anyway (see [Removal of the identity hash](#removal-of-the-identity-hash)). A collision at about 2^65 or more stays
impractical either way.

Grinding `farm_commitments_root` at plot time against unknown future entropy is useless. Against known entropy (known
about 30 minutes before it applies, used for about an hour), a farmer that can plot fast enough can target a shard for
one or two rotations by trying roots before plotting. Trying a root is cheap (changing one unused leaf costs a handful
of hashes), so the bound is plotting throughput relative to `shard_rotation_delay + shard_rotation_interval`. This
already exists today (grinding the root against the current derivation). Rotation 0 uses the constant genesis entropy,
so grinding for it is free for everyone, as today. With one unit per identity, a root is ground once for the whole unit
rather than per history size, and the root also positions the unit's replot points; grinding it against a known period
entropy gives nothing useful (see [Choices that remain](#choices-that-remain)).

### Solution theft

Sealing someone else's published solution with a different key requires a `seal_key_commitments_root` that gives the
same `farm_commitments_root`, or a `SectorId` for which the published proof of space, chunks and pieces still verify,
which amounts to finding a new solution. The first is a second preimage in the seal key commitments tree: because the
key index is both the leaf index and the WOTS+C key address, every forgery attempt is tied to one leaf position and has
one target per level, about 2^128 (without that binding, every revealed node of the seal key commitments tree would be a
target, about 2^109).

An outsider can't create a second valid seal for the same message and key either: a second randomizer with the same
digest exists only with probability about 2^-56 (2^72 randomizers against a 128-bit digest), and another message needs
about 2^128 work. So block roots aren't malleable by outsiders. The producing farmer can seal the same header with any
of its keys, which adds nothing over changing block contents.

### Key reuse and counter loss

Seal keys are per unit (identity) and used in order, so reuse only happens if the counter is lost or rolled back
(restoring a backup, copying the farm). Copying or restoring farms makes no practical sense and isn't expected to
happen; a lost counter makes the whole unit count as exhausted (see
[What changes for farmers](#what-changes-for-farmers)). Any seal key of a unit can seal any solution from sectors of
that unit, and verifiers keep no record of used keys, so one reused key lets anyone seal every past and future solution
from the unit with other block contents until the unit is abandoned. With keys per history size the damage was limited
to the sectors of one history size until they were replotted; with one unit per identity it covers up to 65 TiB for
the unit's whole life, which makes counter safety more important. A consensus rule against this was rejected (see
[Alternatives considered](#alternatives-considered)). Replotting a sector at the same history size doesn't matter,
because keys don't depend on sectors or history sizes.

## Alternatives considered

1. **Identity-wide key tree** (the public key hash = hash of a public seed and the root of 2^20-2^24 WOTS+C keys, keys
   used in order with a global counter, no `SectorId` change). It authenticates the public key hash and needs no
   replotting. Rejected: larger seal (605-669 bytes including the 16-byte public seed), a single global counter for the
   whole identity, about 13 minutes of key generation for 2^24 keys, and authenticating the public key hash turned out
   not to be needed. (With units per identity, the agreed design ended up with one key tree and one counter per
   identity as well, but committed under `farm_commitments_root` and so bound to `SectorId`, with 2^20 keys, a 589-byte
   seal without a public seed, and without authenticating the identity hash.)
2. **Per-sector key root in `SectorId`**, optionally with a random nonce per plot (seal 298 bytes with 4 leaves per
   sector, 0 extra header bytes for the root). Rejected: the verifier can't check the derivation of the key root, so it
   is a free choice that lets a farmer create unlimited sector IDs per unit, breaking the 65 TiB cap.
3. **Key slots per sector under the farm commitments root** (position `sector_index * 4 + chain kind`, replot the sector
   at a new history size after a win). Keeps the cap, stateless farmer. Rejected: seal 554 bytes, a whole sector replot
   for every win, replotted sectors keep landing at new history sizes and create new farm commitments (more shards to
   follow, against what `select_history_size` tries to do), and a key reuse path through the proving-error replot
   (`farming.rs` resets sector metadata to history size 0, and `select_history_size` can then return the original
   history size).
4. **Seal keys inside the leaves of the shard membership commitments tree**, so the signature also reveals the shard
   membership commitment. Rejected: all wins from sectors of one history size within one rotation share one leaf. Full
   65 TiB at one history size win about 23 blocks per hour at 1 PiB per leaf shard (estimate), which would need about
   64 keys per leaf (96 more bytes of path and 2^24 key generations per history size with 2^18 shard membership
   commitments).
5. **Shard derivation without `farm_commitments_root`**. Rejected: breaks the cap, see [65 TiB cap](#65-tib-cap).
6. **8-byte or 12-byte nodes**. Rejected: collision grinding, see [Hash sizes and grinding](#hash-sizes-and-grinding).
7. **2^20 random-index leaves with 16-byte nodes** (fix of the current structure, 336-byte proof). Rejected in favor of
   chains revealed in rotation order: smaller proof, values stay private for at least `2^18 - 2^10` rotations.
8. **Different tree/chain splits** for the shard membership commitments. For 2^16 values: 8 levels and chains of 2^8
   (144 bytes, up to 18 µs), 6 levels and 2^10 (112 bytes, up to 69 µs), 4 levels and 2^12 (80 bytes, up to 280 µs), a
   single chain (16 bytes, up to 4.5 ms). Every 4x longer chain saves 32 bytes for 4x more hashing. Chosen: 8 levels and
   chains of 2^10 for 2^18 values (144 bytes, up to 69 µs), close to the cost of verifying the seal itself.
9. **Per-farm offset of the revealed value in chains**. Rejected: costs would differ between farmers for no privacy
   benefit.
10. **Farmer-chosen depth of the seal key commitments tree** (depth byte in the seal). Rejected: a fixed-size seal fits
    the fixed-size data structures, and 2^20 keys are enough for the expected size of a unit.
11. **2^16 seal keys** (525 bytes). Rejected for 2^18 while keys were per history size: 32 more bytes made typical
    sectors outlive their seal keys, avoiding a replot of all sectors of a history size. With keys per unit, see
    alternative 27.
12. **Smaller signatures**: W256 with one zero digit (250 bytes) or W128 with one zero digit (282 bytes) take about
    90 ms of worst-case signing single-threaded, above the 50 ms budget.
13. **Explicit `seal_key_commitments_root` in `Solution`** (16 more bytes, `Solution` verifiable without the seal).
    Rejected: it can be derived from the seal, and fields that can be derived are removed rather than validated.
14. **One seal per solution and chain** enforced by the farmer. Rejected: the farmer doesn't see the solution or the
    chain, and a fresh key per distinct pre-seal hash is always safe.
15. **A nonce in farm commitments** in every secret derivation, so that replacement farm commitments at the same
    identity and history size (in the per-history-size design) get different keys. Rejected: reusing an identity that
    way has no practical use, and farm commitments with a nonce are effectively a separate identity anyway. A farm that
    needs new keys uses a new identity instead.
16. **Position tweaks in tree hashes.** Rejected: binding the key index to the WOTS+C key address already keeps solution
    theft at about 2^128. Tweaks would only stop a farmer from replanting one collision at other positions of the same
    tree, and they would break the composability that `ab-merkle-tree` relies on.
17. **A 16-byte `farm_commitments_root`** (single-block shard derivation with the root as an input). Rejected: the root
    isn't sent, 32 bytes keep collisions on the farm commitments hash out of reach, and using the root as the key of
    shard derivation keeps it at a single compression anyway.
18. **Seal key indices of a unit increasing along the chain ancestry** as a consensus rule, to limit what a
    reused key allows. Rejected: tracking it on chain has no real gain, the worst case is someone stealing a block from
    a farmer who wasn't careful, and rejecting such blocks wouldn't stop the solution from propagating over the network
    anyway.
19. **Farm commitments per identity and history size** (the design of the merged step 2 code and of the first version of
    the step 4 branches: hashing keys, chain value 0 and the WOTS+C secret seed derived from the identity and the
    history size,
    2^18 seal keys and a key counter per history size). Every history size a farm plots at is a unit with its own shard
    draw. Rejected: farms accumulate hundreds to thousands of units as history grows (756 for a farm of about 1000
    sectors and 2421 for 16384 sectors at history size 10,000, simulated), each needing its own seal keys (about 12
    seconds of key generation each), while a node can follow only 2-3 shards. See
    [Units and the replot schedule](#units-and-the-replot-schedule).
20. **Keeping units per history size and limiting their number with older history sizes**: reusing history sizes
    geometrically, allowing any existing history size of the farm, or an earliest expiration of twice the history size.
    Rejected: all of them keep more space on old history for longer, against the requirement that new history be
    retained as consistently as old.
21. **A fixed replot schedule per index** (the first unit proposal): replot points `base * 4^period` with a per-index
    `base` in [1, 4) from the bit-reversed sector index plus an offset per identity, so that each index is replotted at
    exactly 4x the history size it was plotted at. Rejected: the phase is public forever, so any unit that isn't full
    (most units) can choose indices whose point just passed, saving 0.5 to 1 replot per sector, and the offset can be
    ground for free. Cohorts that choose phases then stay synchronized forever: simulated with 80% of space joining in a
    5x surge, 82% of all sectors replot within a 6% window of history at 4x the surge history size and again at 16x,
    and in between as little as 8% of sectors hold anything from the newer half of history. A 16-bit phase also put
    every unit's points on the same grid of 2^16 points per period, so above history sizes of about 2^16 / 3 history
    sizes between grid points are never replot points and replots come in bursts (a 64-bit phase would fix that, the
    per-period random positions make it moot). Points exactly 4x apart did give a minimum lifetime of 3x and a
    stratified, perfectly even replot share for small farms, which the agreed design gives up.
22. **A linear base** (`base = 1 + 3 * phase`, replot points uniform within a period instead of on a log scale).
    Rejected: within a period every farm replots a constant number of sectors per segment, which drops 4x at every
    power of 4 for all farms at once (simulated: replot rate 1.27 just below and 0.35 just above every power of 4,
    between 1/3 and 2/3 of a plot per doubling depending on where the doubling starts); a per-identity offset doesn't
    shift it.
23. **A ratio of 2** (periods of 2x history). Rejected: it replots a whole plot per doubling (simulated 1.00, replot
    rate 1/ln 2 = 1.44), against the target of half. Ratios of about 2.3 (today's replot rate) or 2.7 (today's 0.69 of a
    plot per doubling) would match today's retention of new history but replot more; raising the recent history share
    was chosen instead.
24. **Other grace bounds**, compared for the earlier grace in segments (see alternative 32); the condition that history
    hasn't reached `point_after_next`, agreed then, is the bound below in another form (see alternative 37).
    `min(max(GRACE_FLOOR, next_point / 64), next_point - previous_point)`, which was enough for the fixed schedule,
    allows three valid sectors per index with random positions (55 to 59,449 cases per 4 full units depending on the
    shift, simulated), and it gives 4.3% of the first replots after genesis a grace under 64 segments. Bounding the
    grace by the end of the next point's period instead also keeps at most two valid sectors and needs only two period
    entropies per solution instead of three, but truncates the grace of about 1.1% of indices per period (those with
    points in the last 1/65 of a period), all at the same global moment: 0.48% of replots got a grace under 64 segments
    and 1.2% of replots had invalid time with 64-segment jumps in the first era (`shift = 1024`), against none with the
    bound of the point after next. It was the simpler fallback then, at the cost of a small reward dip at each global
    period boundary, not a replot spike (see alternative 38 for the same bound with the grace in beacon chain blocks). A
    fixed grace in segments is generous early and negligible late, and fails when history advances in jumps larger than
    the grace.
25. **A genesis shift**: running the schedule on `history_size + shift`, as if history were `shift` segments long at
    genesis, with periods of shifted history, `period_start = 4^period - shift` and points
    `max(1, floor(4^period * four_to_the_fraction) - shift)`, so that replot points don't crowd together at tiny history
    sizes. It was agreed with a shift of 4, the maintainer's preference over the shifts of 256 or 1024 that the reviews
    recommended for the lowest early load (about 180 or 45 replots per segment of a full unit, against about 10,900
    without a shift below history size 8, where points can be 1 segment apart); those leave half of all space holding
    only segment 0 at history size 256 or 1024, and 16 and 64 are in between (see the tables in
    [Genesis exception](#genesis-exception)). The shift was a third field of `ReplotSchedule`, validated to be a power
    of 4 of at least 3 (`InvalidShift`), so that the first period with points, period 1 for a shift of 4, started at
    history size 0 and wasn't partial, and with it the first period's points were history sizes 1 to 11, a shifted point
    of 4 being clamped to history size 1. Any shift of at least 3 gave every index a valid point at genesis, through a
    virtual replot point at history size 1 for every index. Replaced by the [genesis exception](#genesis-exception),
    which does the same job more simply, with one rule instead of a schedule constant, its validation, shifted history
    in every formula and the subtraction in the point computation, and the maintainer accepts the higher replot load in
    the earliest history. Earlier proposals also claimed that the shift sets a minimum sector lifetime of 3 x `shift`;
    that holds only for a fixed schedule. With random positions the gap between consecutive points of an index can be 1
    segment.
26. **Successor units for seal keys**: start a new identity once fewer than half of a unit's keys remain and move
    sectors to it at their natural replot points. Rejected for now: keys are used linearly in wall time while natural
    replot points come logarithmically in history, so this only works while history doubles within about 0.4 of the
    key lifetime (0.26 with linear history growth, simulated); on a mature chain, where a doubling takes about as long
    as the chain's age, most of the unit would still be on the old identity when its keys run out, and the farm would
    carry three or more units. A working rule needs forced replotting of the rest before the keys run out, about one
    extra full plot per key lifetime (0.035 TiB per day for a full unit with 2^20 keys). The farmer only warns once
    fewer than 10% of keys remain.
27. **2^18, 2^19 or 2^22 seal keys per unit.** 2^18 keys were chosen when every history size brought fresh keys; for a
    unit's whole life they last 1.3 years for a full unit at 1 PiB per leaf shard, below the 2-year criterion. 2^19
    (573 bytes, 2.6 years) just passes it. 2^22 (621 bytes, about 21 years, about 190 seconds of key generation) was the
    reviews' preference, matching the 30-year chain cycle; 2^20 (589 bytes, 5.2 years) was chosen, 32 bytes above
    the per-history-size design.
28. **Other ways to restore coverage of new history**: more recent segments (20 instead of 5 leaves every age band
    unchanged and cuts the newest segment's coverage 4x), a recent window proportional to the history size (starves the
    newest segments), or a three-way split of every sector (half uniform, 0.3 from the newest half of history, 0.2 from
    the recent segments), which brings every age band within 6% of today but was only computed from the coverage
    formula and is a further consensus change in `derive_piece_index`. A recent share of 1/5 was chosen.
29. **The identity hash in the WOTS+C secret seed**, as hardening for custom implementations that reuse secrets across
    identities. Unnecessary: chain secrets and randomizers already bind the public seed, which is derived from the
    identity hash (an earlier review's claim that seed reuse breaks keys was wrong). Only chain value 0 gets the
    identity hash.
30. **A unit index within one identity** (a reference derivation of a unit secret from the identity secret and an
    index, with everything else derived from the unit secret). Not adopted: a unit is an identity, and more space or
    exhausted seal keys simply mean another identity.
31. **A table of 257 fixed-point values `4^(entry / 256)`** for replot points, indexed by the top 8 bits of the
    position fraction and linearly interpolated over the remaining bits with 128-bit intermediates, the last entry 4
    minus one unit of the fixed point (the computation proposed by the reviews and used by the simulation; it agreed
    with a big-integer reference to within 1, with a relative interpolation error of 3.7e-6). Rejected: it is a table
    of magic literals that every implementation has to copy and that a reader can't check by looking at it. The
    square-root factors are computed in a `const` block from their definition, cost at most 32 multiplications per
    point and are more precise (see [Periods and replot points](#periods-and-replot-points)).
32. **A grace in segments of history**, the agreed rule before the grace moved to beacon chain blocks:
    `grace = min(max(GRACE_FLOOR, (next_point + shift) / 64), point_after_next - next_point)` (with the genesis shift of
    alternative 25) with a provisional `GRACE_FLOOR` of 64 segments, valid while
    `current_history_size < next_point + grace`, the second term applied once the period after next had started. The
    relative part, 1/64 of the shifted next point, gave an effective unit size of about 1.01x at large history
    (simulated 1.011-1.012x; `log4(1 + 1/64)` is 1.1%) and kept up with history that advances in jumps and with the
    shrinking wall time per segment as shards multiply. The floor had to exceed the largest jump of the current history
    size (several shards archive concurrently, and super segments carry several segments) plus plotting latency,
    including waiting for the newest segments that the recent history share needs: in a toy single-plotter queue, floors
    of 16 and 32 segments missed 15-47% of early replots with jumps of 32-64 segments, a floor of 64 missed none. Brute
    force over random and extreme position fractions found no index with three valid sectors and always at least one
    valid sector (simulated, both review rounds). Rejected: a super segment can conceptually contain arbitrarily many
    segments, so any grace in segments can be jumped over: one super segment can take history past `next_point` and past
    `next_point + grace` at once, and the old sector becomes invalid before the farmer even learns that its point was
    reached. Propagation and plotting take wall time, which beacon chain blocks measure.
33. **Schedule constants in code**: the genesis shift, the entropy lookback and the grace as constants of
    `ab-core-primitives`, checked at compile time there, with nothing added to `SolutionVerifyPieceParams` and
    `FarmerProtocolInfo`. Rejected: they are chain parameters like `min_sector_lifetime`, which they replace, and the
    dev chain may use smaller values; their constraints are still checked at compile time, by the `const` constructor
    of `ReplotSchedule` in the chain spec (see [Schedule constants](#schedule-constants)).
34. **Separate schedule fields** in `ConsensusConstants`, `SolutionVerifyPieceParams` and `FarmerProtocolInfo` (three
    with the genesis shift), with their constraints checked only by the chain spec at compile time (the plan before the
    units step was implemented). Replaced by one `ReplotSchedule` whose constructor, SCALE decoding and deserialization
    all validate, so an invalid schedule can't reach verification or the farmer from any source, including a node's RPC
    response, and every user gets all values in one field.
35. **Other position hash constructions**: the farm commitments root as part of the hashed message instead of the key
    material of a derived key would make the message of every position 67 bytes, two blocks; with `ReplotPositionKey`
    derived once per root the message of every sector index fits a single block. Leaving the period out of the message
    would give each index the same position fraction in all of the first periods, which share the entropy of segment 0.
    The units step first read the fraction from the first 8 bytes of the hash and used only its 32 most significant
    bits; reading 4 bytes gives the same 2^32 possible positions per period directly.
36. **Counting the grace from the block with `replot_point_block_number`**, the block that includes the super segment in
    which history reached the next replot point, as the units step first did: valid while
    `block_number < replot_point_block_number + grace_blocks`. That block still sees the old history size, so the grace
    of `grace_blocks` blocks covered only `grace_blocks - 1` blocks that see the point reached, an off-by-one: a grace
    of 1 block behaved like a grace of 0, the old sector being invalid in every block that sees its next point
    reached, so the minimum had to be 2 blocks (`ShortGrace`). Replaced by counting from the first block that sees the
    point reached, so the old sector is valid in blocks `replot_point_block_number + 1` to
    `replot_point_block_number + grace_blocks` and the minimum is 1 block (see [Grace](#grace)).
37. **A bound of the point after next** next to the grace: a sector also became invalid once history reached the index's
    replot point after next (`PointAfterNextReached`), the agreed rule until the units step was reviewed. It kept "at
    most two valid sectors per index" strict for every farm, however history jumps, because every older sector was past
    its point after next. Rejected: it needed a third period entropy per solution, that of the period after next
    (`[Option<ReplotPeriodEntropy>; 3]` for the periods of `ReplotPeriodIndex::for_sector()`), and a second rule next to
    the grace, and a super segment that took history past both points invalidated the old sector at once, before the
    farmer could react. Replaced by the grace only for simplicity: two entropies and one rule, at the cost that more
    than two sectors per index can be valid for the rest of one grace window when history crosses several points of an
    index within it and the points in between were plotted, which honest farmers don't do (see [Grace](#grace)).
38. **Invalidating at the period after the next point's period** instead of at the point after next: a sector became
    invalid once the period after the one of its next replot point started, which needs no entropy of that period.
    Rejected: it truncates the grace of indices whose next point is late in a period at the global period boundary, all
    at the same moment (see alternative 24 for the same bound with the grace in segments), and it still needed a second
    rule next to the grace, which the grace-only rule removes.
39. **Lookup callbacks instead of explicit entropy parameters**: `check_sector()` asking its caller for the entropy of a
    period through a callback (or taking an array of entropies), so that it requests only those it needs. Rejected: the
    farmer fetches entropies from its node with `.await`, which a synchronous callback can't do, and a callback that can
    fail would need its own error type in the signature of a consensus function. With two explicit parameters,
    `period_entropy` and `next_period_entropy`, callers look up what has started with
    `ReplotPeriodIndex::from_history_size()`, `checked_next()` and `has_started()`, and a missing entropy is
    `MissingPeriodEntropy {period_index}` with the index of its period.
40. **A farmer scheduler that calls `check_sector()`** for every sector at every super segment (the units step before
    review): it fetched the entropies of the period of the sector's history size and of the period after it (cached
    per period and super segment), computed the sector's next replot point, looked up the block from which the grace
    is counted (the latest super segment for every point reached in the latest jump of history, an earlier one by
    segment index otherwise) and checked the sector at the block after the target beacon chain block of the latest
    super segment, getting valid (with the next replot point), due (with the last block of its grace), invalid or
    unknown, and queued invalid sectors first and due ones by the end of their grace. `check_sector()` returned
    `SectorReplotStatus` for it. Replaced for simplicity by the decision with `latest_replot_point()` alone (see
    [Farmer behaviour](#farmer-behaviour)), which makes the same decisions, since a sector is valid with its next point
    not reached exactly when it is at the latest replot point, and needs no lookup of that block and no entropy of the
    next period. The farmer acts the same way on a sector due within its grace and on one that missed it, replotting
    it as soon as capacity allows, so telling them apart bought nothing. Roughly 350 lines fewer.
41. **`grace_blocks` as a `NonZeroU64`** with plain `pub` fields in `ReplotSchedule` and derived SCALE and serde codecs
    instead of the validating constructor and the hand-written codecs (about 110 lines fewer in `ab-core-primitives`,
    plus tests). Rejected: it isn't type safe, since the grace is a number of blocks added to block numbers and a raw
    `NonZeroU64` loses the `BlockNumber` type. A non-zero block number type would give both, but was discussed before
    without enough justification for it, so a `TODO` in the code records the idea (see
    [Schedule constants](#schedule-constants)).

## Implementation plan

Each step is a separate, reviewable change, and the system works after each of them:

1. **Merkle tree hashers with runtime context** (merged as PR 1021): in `ab-merkle-tree`, `MerkleHasher::Context`
   (`()` for existing hashers, which compile to the same code as before), passed by value as the first argument of
   methods of balanced, unbalanced and sparse trees (the MMR keeps requiring hashers without a context),
   `SizeIndependentMerkleHasher` for creating hashers that don't depend on the tree size, `MerkleHasherForTreeSize`
   (renamed from `NewMerkleHasherForTreeSize`) taking the context too, and `root_from_proof()` for balanced and
   unbalanced trees.
2. **Shard membership commitment chains** (merged as PR 1024):
   - `Blake3ContextKeyMerkleHasher` in the private `hashers` module of `ab_core_primitives::trees`, keyed by its
     context, with nodes truncated to `TRUNCATED_OUT_LEN` bytes and no position tweaks, and the
     `ShardMembershipCommitmentsMerkleTree` alias with 16-byte nodes;
   - `ShardMembershipCommitment` and `ShardMembershipCommitmentProof` in `ab_core_primitives::solutions`, and the
     `ab_core_primitives::farm_commitments` module with `ShardMembershipCommitmentsSeed`,
     `ShardMembershipCommitmentChain` (the iterator over the values of a chain, see
     [Shard membership commitment chains](#shard-membership-commitment-chains)) and `FarmCommitmentsHashingKeys` with
     `shard_membership_commitment_chain_key`, `shard_membership_commitments_tree_key` and `farm_commitments_root_key`
     derived from `(public_key_hash, history_size)`, whose contexts are private associated constants (see
     [Identity and key derivation](#identity-and-key-derivation));
   - `ShardRotationIndex` with `shard_membership_commitment_chain_index()` and `shard_membership_commitment_index()`,
     which `shard_membership_entropy_source()` takes instead of a block number;
   - `SolutionShardCommitment` replaced by `Solution::shard_membership_commitment` and
     `Solution::shard_membership_commitment_proof` (`Solution` becomes 1864 bytes and headers 560 bytes smaller), size
     constants, size limits and fixtures updated;
   - the shard derived with `keyed_hash(farm_commitments_root, shard_membership_commitment || shard_membership_entropy)`
     (`NumShards::derive_shard_index()`), without the pseudorandom leaf index and `InvalidShardCommitment`;
   - `farm_commitments_root = keyed_hash(farm_commitments_root_key, shard_membership_commitments_root)`, 32 bytes (still
     `ShardCommitmentHash`), computed with `FarmCommitmentsHashingKeys::farm_commitments_root()`, recomputed by
     verifiers with `Solution::farm_commitments_root()` instead of sent, passed to `verify_full`, `verify_stateless` and
     `verify_piece`, and recomputed in `verify_sequential`;
   - `shard_rotation_index` in `SlotInfo` (replacing the shard membership entropy and the number of shards, which the
     farmer no longer uses) and in the solution parameters of the slot worker;
   - the farmer derives `shard_membership_commitments_seed` with a dedicated `derive_key` context, a private associated
     constant of `Identity` (from the ed25519 secret key until step 4), plots with the `farm_commitments_root` from
     `FarmCommitmentsCache` and proves with the shard membership commitment of the rotation in `SlotInfo`,
     `FarmCommitments` in `ab-farmer-components` replacing the previous farmer shard commitments code
     (`shard_commitment.rs`); a unit test in `ab-farmer-components` checks that verifiers recompute the farmer's farm
     commitments root from the shard membership commitments and proofs it reveals.
3. **WOTS+C seal primitives** (merged as PR 1025): `ab_core_primitives::wots_plus_c_seal` with
   the private BLAKE3 hasher (public seed as the key of public hashes, secret seed for chain secrets and randomizers,
   key index as key address, 9-byte randomizer), `WotsPlusCSealKeyIndex`, `WotsPlusCSealPublicSeed`,
   `WotsPlusCSealSecretSeed`, `WotsPlusCSealPublicKey` and `WotsPlusCSealSignature`, shared by farmer and node, with
   known-answer tests and a criterion benchmark (see [WOTS+C seal hashes](#wotsc-seal-hashes)). Nothing in consensus
   uses them before step 4.

**Units step** (farm commitments per identity and the replot schedule), between step 3 and step 4: implemented on
branch `claude/fixed-units-replot-schedule` as 10 commits on top of upstream `main` at `51df567` (which includes the
replotting bookkeeping fixes of PR 1026), awaiting review. The commits build on each other and land together; within
the branch the cap only holds again once verification checks the schedule (commit 7), and the farmer only follows
the schedule from commit 8. In order:

1. Replot periods and replot points in `ab_core_primitives::replot_schedule`, unused at first: `ReplotSchedule` with its
   validating `const` constructor (a grace of at least one block) and hand-written SCALE and serde codecs,
   `ReplotPeriodIndex`, `ReplotPeriodEntropy`, the entropy segment of a period clamped to segment 0 for the first
   periods, the fixed-point math in a private `position` submodule (`ReplotPosition` with the square-root factors
   computed in a `const` block with compile-time bounds), `ReplotPositionKey` with the position hash and its 4-byte
   position, and the genesis exception documented (see [Periods and replot points](#periods-and-replot-points) and
   [Genesis exception](#genesis-exception)); tests against a big-integer reference add `num-bigint` and `serde_json` as
   dev-dependencies.
2. Sector validity with the grace only: `ReplotPeriodIndex::has_started()`, `ReplotPositionKey::next_replot_point()`
   with the genesis exception, `check_sector()` returning `Result<(), SectorValidityError>` with the two entropies as
   explicit parameters, `SectorValidityError` including `FutureHistorySize`, which both functions return for a history
   size in the future, and `latest_replot_point()`, with the property test that the sector at the latest point is
   valid, an older one exactly within the grace after history reached the point after it, and nothing else, under
   random jumps of history and graces of one and of several blocks, and a test that a sector is valid with its next
   point not reached exactly when it is at the latest replot point (see [Validity](#validity) and [Grace](#grace)).
3. Farm commitments derived from the identity alone: `FarmCommitmentsHashingKeys::derive(public_key_hash)`, chain value
   0 keyed over the public key hash and the chain index, one `FarmCommitments` per farm created at farm start instead
   of `FarmCommitmentsCache`, `schnellru` and `triomphe` no longer dependencies of `ab-farmer-components`. The
   `derive_key` contexts keep their dates. Sector IDs change, so existing plots are invalid.
4. `farm_commitments_cache` renamed to `farm_commitments` under `crates/` as plain text, followed by formatting, with no
   other change (including public fields of `PlotAuditOptions` and parameters of auditing and proving functions).
5. The history sizes removed from `FarmerShardMembershipInfo` (see [Node](#node)).
6. `ReplotSchedule` added to `ConsensusConstants` and `FarmerProtocolInfo` next to `min_sector_lifetime`, unused yet;
   the dev chain uses an entropy lookback of 64 segments and a placeholder grace of 360 blocks (see
   [Schedule constants](#schedule-constants)).
7. Verification against the replot schedule: `SolutionVerifyPieceParams` with the replot schedule, the block number, the
   entropies of the period of the sector and of the period after it, and the block where the grace starts,
   `SolutionVerifyError::InvalidSector` replacing `SectorExpired` and `InvalidHistorySize`, the lookups in
   `beacon_chain.rs` with `PeriodEntropyNotFound` and `ReplotPointSuperSegmentNotFound` replacing `InvalidHistorySize`,
   and the test solution moved to a sector index whose replot point is the history size of the test, with a wiring
   test of `verify_piece()` (the sector accepted, a history size in the future rejected first, and replot points
   derived from the same farm commitments root as the sector, the error mapped to `InvalidSector`); the rule itself is
   tested in `ab-core-primitives` (see [Verification](#verification)).
8. The farmer plotting and replotting at replot points, the scheduler deciding with `latest_replot_point()` alone and
   `AboutToExpire` removed from sector expiration details and metrics (see [Farmer behaviour](#farmer-behaviour)).
9. `min_sector_lifetime`, `SectorId::derive_expiration_history_size()` and `HistorySize::sector_expiration_check()`
   removed.
10. `recent_history_fraction` raised from 1/10 to 1/5 (see [Recent history share](#recent-history-share)), with test and
    benchmark values following the chain spec.

`specs/00-subspace-diff.md` gets a section on the replot schedule replacing sector expiration, including the genesis
exception, and the description of farm commitments there says that a farm commits once. Commits 5, 6 and 9 change
the farmer RPC JSON and SCALE encodings (see [What changes for farmers](#what-changes-for-farmers)), commit 3
invalidates existing plots.

4. **WOTS+C seal and the new identity**, prepared as two stacked branches so that it can land as one PR or two. The
   first version of both branches was built on farm commitments per history size, see
   [Rework of step 4 and the replot schedule](#rework-of-step-4-and-the-replot-schedule). The preparation branch was
   rebuilt on top of the units step and the plotting simplification (PR 1028) and merged as PR 1030; the switch branch
   was rebuilt on top of it and merged as PR 1031.
   - `claude/wots-plus-c-seal-prep`, without consensus changes except that seals of shard headers embedded in beacon
     chain bodies are no longer compared with their solutions at parse time (see [Verification](#verification)):
     1. the parse-time seal check (`check_seal`) removed from header parsing and building;
     2. the node RPC server's seal check removed (see [What changes for farmers](#what-changes-for-farmers));
     3. scripted rename of `public_key_hash` to `identity_hash`, with documentation wording fixed in the same commit
        (`BlockHeaderSeal::public_key_hash()` keeps its name, it is the hash of an ed25519 key);
     4. scripted rename of `ShardCommitmentHash` to `FarmCommitmentsRoot`;
     5. plotters take the identity hash instead of the public key;
     6. the verification entry points take the shard rotation index and compute the root themselves;
     7. `WotsPlusCSealKeyIndex` below 2^20, with `TrivialType` validation and hand-written SCALE and serde decoding
        that reject larger values (the known-answer tests keep their key index, so no pinned hash changes);
     8. `wots_public_seed` and `seal_key_commitments_tree_key` in `FarmCommitmentsHashingKeys`, derived from the
        identity hash alone, and `SealKeyCommitmentsMerkleTree` (2^20 leaves) with its hasher alias
        `SealKeyCommitmentsMerkleHasher`; `farm_commitments_root()` is unchanged;
     9. `BlockHeaderWotsPlusCSeal` (588 bytes) and `SealKeyCommitmentProof`, with recovery of the seal key commitments
        root, not yet a variant of the seal enums;
     10. `IdentitySecret` in `ab-farmer-components` with the shard membership commitments seed and the WOTS+C secret
         seed (from the identity secret alone); the farmer's `Identity` holds only it and builds the ed25519 key from
         it until the switch;
     11. farmer `SealKeyCommitments` in `ab-farmer-components`: the partial tree aliases, generation in parallel on the
         pool the caller installs, the file, preparing a subtree and sealing, with a benchmark;
     12. the farm opens or creates its seal key commitments at start on the farming thread pool and reports their root
         in `FarmerShardMembershipInfo` (`SingleDiskFarm::shard_membership_info()`; nothing sends it yet).

     The per-history-size `RecentFarmCommitments` of the first version is gone: farm commitments per identity, created
     at farm start by the units step, and `Option` sector metadata from PR 1028 made it unnecessary.
   - `claude/wots-plus-c-seal-switch`, on top of it:
     - seal keys: commitments and the counter in one file `seal_keys.bin`, a client and a worker (`SealKeys`,
       `SealKeysWorker`), in-memory storage and partial trees for small farmers;
     - the switch: the WOTS+C seal type replacing ed25519 in headers and verification, the seal key commitments root and
       the seal type in `farm_commitments_root`, the entry points taking the seal and the pre-seal hash,
       `SolutionVerifyError::InvalidSeal`, farmer sealing with the counter and prepared keys, the
       warning below 10% of keys left, the check of the next key's subtree at farm start, genesis (all-zero identity
       hash and a default seal), fixtures, header size constants, size limits and database size golden values;
     - the identity hash and the libp2p key derived from the identity secret;
     - ed25519 wrappers trimmed to what benchmarks use, then moved verbatim into `ab-riscv-benchmarks`, their only
       remaining user; the `ed25519` module, feature and dependency leave `ab-core-primitives`. ed25519 stays only
       where libp2p uses it for networking.
5. **Farmer sealing robustness**, dropped. It was planned before the unit redesign: a rule for missing or invalid
   counter state, cached signatures for repeated pre-seal hashes, removing counters of history sizes without sectors
   and replotting a history size whose seal keys approach exhaustion. With one counter per unit the hard error is the
   rule (see [What changes for farmers](#what-changes-for-farmers)), the node sends each pre-seal hash once, the limit
   of history sizes is gone and exhaustion means a new identity, announced by the warning below 10% of keys left. The
   on-disk storage of seal key commitments moved into step 4, because generating 2^20 keys takes about 47 seconds.

Not tied to these steps: the farmer sending `FarmerShardMembershipInfo` and the node following the farmer's assignment
with it (see [Node](#node)), with `seal_key_commitments_root` added to it once step 4 lands.

Later optimization: batched verification of shard membership commitment chains and seals across blocks with SIMD lanes.
Seals of different blocks almost always come from different units, so their hashes are keyed with
different public seeds; batching them needs a BLAKE3 primitive with a key per lane and a key address of (public seed,
key index) in the private hasher. Neither changes any hash value or public API.

Padded hash inputs are provisional: the WOTS+C seal hashes and the shard membership commitments tree pad their inputs to
a 64-byte block only because `ab-blake3` hashes many inputs at once with SIMD only as full blocks (TODOs in the code).
BLAKE3 hashes the input length into the compression, so hashing the actual bytes instead changes every WOTS+C hash, both
commitment trees, `farm_commitments_root` and `SectorId`: a one-time format break that has to happen before launch, if
at all. It saves no compressions, only the padding rule.

### Rework of step 4 and the replot schedule

The first version of the step 4 branches (`claude/wots-plus-c-seal-prep` and `claude/wots-plus-c-seal-switch`) were
built on farm commitments per history size: `FarmCommitmentsHashingKeys::derive(identity_hash, history_size)`, the
WOTS+C secret seed derived from the identity secret and the history size, `RecentFarmCommitments` with farm commitments
for 32 history sizes, seal key counters per history size, `BlockSealInfo` with the history size of the solution, and
2^18 keys with 557-byte seals. For the agreed design they are reworked on top of the units step and change to (the
preparation branch is rebuilt this way, see [Implementation plan](#implementation-plan)):

- farm commitments per identity: the units step already derives `FarmCommitmentsHashingKeys` from the public key hash
  alone, keys chain value 0 with it instead of the history size and keeps one `FarmCommitments` per farm, so the
  reworked step 4 only adds `wots_public_seed` and `seal_key_commitments_tree_key` derived from the identity hash
  alone, derives the WOTS+C secret seed from the identity secret alone and drops `RecentFarmCommitments`;
- one seal key counter per unit in `seal_keys.bin`, and no history size in `BlockSealInfo`;
- 2^20 keys: `WotsPlusCSealKeyIndex` below 2^20 (the limit of 2^18 is in the merged step 3 code),
  `SealKeyCommitmentsMerkleTree` with 2^20 leaves, 20-node `SealKeyCommitmentProof`, 589-byte seals, and header size
  constants, size limits, fixtures and database size golden values 32 bytes larger;
- seal key commitments generated once per identity and stored on disk (4096 subtree roots and the root, checksummed),
  sealing prepared ahead so that only the signature is on the sealing path, and the warning below 10% of keys left;
- the seal key commitments root added to `FarmerShardMembershipInfo`, which the units step already reduced to one
  identity without history sizes;
- the scripted renames cover the code of the units step too (`public_key_hash` in `FarmCommitmentsHashingKeys` and
  `FarmerShardMembershipInfo`, `ShardCommitmentHash` in `ReplotPositionKey::derive()` and `verify_piece_inner()`), and
  once the verification entry points compute the root themselves, `verify_piece` derives the `ReplotPositionKey` from
  that root.

The replot schedule (replacing `derive_expiration_history_size`, `sector_expiration_check_super_segment_root` and
`select_history_size`, with period entropies and the block at which the grace starts in verification, and
`min_sector_lifetime` replaced by `ReplotSchedule` in `ConsensusConstants`, `SolutionVerifyPieceParams` and
`FarmerProtocolInfo`) and the recent history share of 1/5 are consensus changes independent of seals. Farm commitments
per identity and the replot schedule depend on each other, though: farm commitments per identity without the schedule
break the 65 TiB cap (before the units step any history size up to the current one was valid, so one root could carry
the same index at every history size), and the schedule without farm commitments per identity multiplies units,
because every sector of a farm lands on its own replot point, which is its own history size and so its own unit.

Order:

- The units step after step 3 and before step 4, as described above: farm commitments per identity (in the step 2
  code, without seal keys), the replot schedule in verification and in the farmer's plotting and replotting, and the
  recent history share of 1/5 as a separate commit, all on one branch that lands together. Farm commitments are cheap
  at this point (about 18 ms of chain ends per identity). Two fixes of the farmer's replotting bookkeeping were on a
  separate branch, `claude/fix-replotting-bookkeeping`, merged first as PR 1026, so the units step starts from a
  `main` that includes them: the details of a replaced sector derived from its own sector ID (they used the new
  sector's ID, so the wrong piece indexes were removed), and a sector whose redundant plotting request is skipped
  released from the sectors being modified (it was never audited or plotted again until the farm restarted). The
  units step keeps that release for every skipped plotting request.
- Step 4 reworked on top of it as listed above. It gets simpler than the pushed branches: no `RecentFarmCommitments`,
  no history size in sealing, one counter.

The other order, step 4 first, would mean either building per-history-size seal keys and counters that the units step
then removes again (with 2^20 keys, 47 seconds of key generation for every history size), or folding the units step
into step 4, which makes one large change out of two independent concerns.

### Farmer scheduler follow-up

Reviewing the farmer of the units step brought up problems of the farmer's plotting scheduler that predate the units
step and that the replot schedule, with its grace counted in blocks, makes more visible:

- Initial plotting of new sector indices finishes before any sector is checked for replotting, and the sectors queued
  for one super segment are all handed to plotting before the scheduler looks at the next super segment, so a sector
  can miss its grace while other sectors are plotted.
- A sector is marked as being modified, and so isn't audited, from the moment it is taken for plotting, including the
  wait for a plotting permit and the plotting itself, not only while it is written.
- Sectors that are no longer valid (past their grace, or not at a replot point) are still audited, so the farmer can
  produce solutions that verification rejects.

A possible rewrite: one loop that rescans at every super segment and queues the most urgent sector, whether a new index
or a replot, and marks a sector as modified only while it is actually written. It is a careful rewrite with metrics
interactions, so it belongs on its own branch on top of the units step, not in it.

The maintainer's view:

- Plotting is constrained by plotting capacity, or by the configured farmer-wide plotting concurrency limits. Whether
  some sectors miss their grace while something else is plotted doesn't matter, since there is no capacity for them
  anyway, and as soon as more capacity becomes available they are picked up on the next iteration.
- A sector being replotted not being available for audits is a minor issue: only a few sectors are affected at a time,
  for seconds to minutes, which doesn't matter on the scale of a sector's lifetime, although locking a sector only
  during the actual write would technically be nicer.
- Auditing invalid sectors is not a big deal: checking each sector's validity during auditing or block authoring
  proved to be a lot of boilerplate and generally not worth it.
- So the fixes themselves are of little interest. What matters is whether the rewrite simplifies the code overall,
  without major efficiency losses.
- A possible bonus: the plot's metadata header tracks the number of plotted sectors (`plotted_sector_count`), and the
  header is written again after every newly plotted sector index. If that could be derived from something else,
  removing the repeated write would be nice, but it needs to be done carefully and probably separately from the
  rewrite.

What was implemented on branch `claude/simplify-plotting-loop`, one commit each:

1. Farming takes the lock of sectors being modified before the lock of sectors metadata and holds it through
   proving, the same order as the piece reader, so pending writers of the two locks can't deadlock. Kept as its own
   commit because the bug exists on `main` too (the second lock goes away in commit 7).
2. Sectors that failed proving are actually replaced and replotted: the replacement ran only when farming of the slot
   returned an error, which a failed proving never does, so a corrupted sector kept failing forever. Farming records
   the history size of each failed sector while it still holds the metadata read guard and replaces only an entry
   that still has that history size, so a failure seen in a previous plot can't invalidate a newer plot (a valid
   sector is only replotted at a different history size).
3. Cleanups without a change in behaviour: one closure for the first plotting attempt and its retries, a shared
   constructor of a plotted sector from its metadata, the replot schedule taken from the protocol info, and an unused
   error variant removed.
4. Metrics move a sector from one state to another explicitly, instead of guessing from the number of sectors that
   are not plotted. Counts can be briefly off when farming resets a sector already reported as needing replotting;
   they converge at the next scan or when its plotting ends (documented, not fixed, since deriving the counts from the
   scan instead would lose exactness between scans).
5. Metadata of every sector index up to the target sector count is kept in memory as a boxed slice of
   `Option<SectorMetadataChecksummed>`: `None` for a sector that was never written, fails its checksum or whose stored
   sector index doesn't match its position. The number of plotted sectors in the plot metadata header and its repeated
   writes are gone, since the whole metadata is scanned at startup anyway and write order no longer matters. A sector
   that failed proving keeps its metadata with its s-bucket sizes cleared (`SectorMetadata::invalidate()` and
   `is_invalidated()`), so it is not audited or read but its index and history size remain, which lets plotting
   report it as the old sector and consumers remove its pieces from their map of plotted pieces. History of the
   choice: the first version used placeholder metadata (empty s-buckets, history size 1) for every unplotted sector,
   because the maintainer worried that `Option` would grow every entry and force every user to deal with unplotted
   sectors. A Copilot review then showed that replacing a failed sector with a placeholder loses the information needed
   to remove its pieces, and clearing only the s-bucket sizes of a placeholder made a sector plotted at history size 1
   indistinguishable from one never plotted. A prototype showed `Option` costs nothing in size (`SectorMetadataChecksummed`
   holds a `Box`, so `None` uses its niche), shrinks the code, and its only friction is that `audit_plot_sync` and
   `PlotAuditOptions` take `&[Option<SectorMetadataChecksummed>]`. A three-state enum was rejected as larger and as
   either leaking into `ab-farmer-components` or making auditing generic. `is_invalidated()` compares s-bucket sizes in
   chunks of 256 with an all-zero array, which compiles to wide vector comparisons and is also fast under Miri, unlike
   a comparison of one size at a time.
6. One plotting loop replaces the scheduler task, its channel with acknowledgements and the semaphore. It is a single
   `select!` loop: the start of the next sector is a future that is set when it is idle, capacity allows and a sector
   is waiting, and sectors being plotted are in a `FuturesUnordered` (results carry the sector index, so a sector that
   finishes early doesn't hold its slot behind a slower one). It rescans all sectors whenever the delayed history size
   changes and starts sectors while fewer than the plotting concurrency limit are in flight: placeholders first, lowest
   index first, then replots by target history size and sector index. New sectors go before replots because a sector
   still within its grace stays farmable, so plotting a new one first gives more space to audit. Invalidated sectors
   go before other replots, since they earn nothing either, and are replotted even when plotted with a node that was
   ahead. The target is
   computed at scan time with entropies fetched once per scan, and the plotter gets the protocol info with the target
   history size. The progress events (`Starting { progress, last_queued, .. }`) and the "Initial plotting complete"
   and "Replotting complete" logs are kept, since the farmer is also a library and Subspace renders progress from these
   events. The loop never awaits inside a `select!` branch: async-lock wakes only one waiter, and a notified lock
   future that isn't polled keeps the wake-up for itself, which a review found could deadlock the farmer when results
   were processed inline.
7. The separate set of sectors being modified is gone. Missing metadata already excludes a sector from audits, piece
   reads, the list of plotted sectors and farming's invalidation, so plotting takes a sector's metadata out (`None`)
   under the metadata write lock right before writing, and puts the new metadata in after writing. That leaves one
   lock, so there is no lock order to get wrong, which answered the maintainer's question of how to enforce the order
   of commit 1 by construction rather than by a comment (nesting the marks inside the metadata lock or merging both
   into one lock were the alternatives; both keep the set and its plumbing). The taken metadata, including an
   invalidated one, is reported as the old sector. The swap waits for farming's metadata read guard, which is held
   through proving, and the piece reader holds the metadata read guard for the whole read, so a sector can't be
   overwritten while it is audited, proved or read. The plot cache's bound of plotted sectors became a frontier that
   plotting advances under the same write lock before it writes a sector (it used to assume that sectors finish in
   index order, which doesn't hold with more than one sector plotting at a time), and a cache hit of a farm that
   stopped is rejected. `Finished` is reported after the new metadata is in memory, so it means the sector can be
   read.
8. Sector metadata no longer stores the number of pieces in the sector: all sectors of a farm have the same number,
   which the farm info stores, so auditing, proving and reading take it as an argument.
9. The plot metadata header is gone, together with the 1 MiB reserved for it: it only held a version, the farm info is
   already versioned, and without a version in the file a future use of the reserved space couldn't be detected
   anyway. Metadata entries start at the beginning of the file, with one helper computing their offsets.

## Open and unverified points

Decided in principle but not specified or not verified:

- **Period entropy.** The root of the super segment that includes the segment with index
  `period_start - 1 - entropy_lookback`, the lookback of 64 segments and deciding "period started" by the block's own
  current history size come from the round 2 review (which also proposed up to three period entropies per solution, two
  with the grace-only rule), are implemented in the units step and were not simulated. With that lookback the first four
  periods (history sizes below 256) use the genesis super segment, so their positions are public from genesis
  (computed). Shard-side solution verification doesn't exist in the repository yet; shard blocks would use the history
  size and block number of the beacon chain block they reference (not verified).
- **Production values of the schedule.** The entropy lookback of 64 segments (proposed by the round 2 review) is the
  dev chain value of the units step; no production chain spec exists yet.
- **Value of `grace_blocks`.** It must cover the farmer's random delay of 1 to 10 minutes before acting on a new super
  segment (a burst of super segments costs at most one extra delay) plus the plotting time of the sectors that become
  due in one super segment (see [Grace](#grace)), and be at least 1 block; real super segment sizes and plotting
  speed are not established, so the dev chain's 360 blocks (about an hour) are a placeholder. The effective unit size
  with the grace in blocks is an estimate, not simulated.
- **Early replot load without a genesis shift.** A full unit needs about 10,900 replots per segment below history size
  8, as many as with today's rule, about 1750 between 8 and 64 and about 340 between 64 and 256 (simulated as shift 0),
  which the maintainer accepts. The toy queue (with the earlier grace in segments) was only run with a shift: with a
  shift of 4, a plotter of 200 sectors per segment of history time left replots briefly invalid until shifted history
  size 4096, and one of 50 sectors per segment until 16384; without a shift the early load is higher, so early replots
  would be briefly invalid at least as often (reasoned, not simulated), and real early plotting capacity is unknown.
  Early-history coverage with any shift was measured relative to space, not in absolute copies.
- **Choices within a period.** Index hopping and holding only old history at a period start were analysed in closed
  form only (a 20% adversary can cut coverage of young history by up to 20%, at the cost of replotting its whole plot
  within the grace after each boundary, about 89 times faster than average with the earlier grace of 1/64 of
  history). Grinding the root against a known period entropy and grinding the entropy super segment were reasoned,
  not simulated.
- **Thinner mid-age history.** With a recent share of 1/5 the 50-90% age bands are 16-22% below today. Closing that
  needs a share of 1/4 to 3/10 or the three-way split, which was only computed from the coverage formula.
- **Per-shard variance.** The farm size mixes are guesses (the two round 2 reports used different 70/30 mixes, 5.4e-4
  against 2.1e-4), so only the endpoints are comparable. What an adversary can do with a majority in one leaf shard for
  one rotation is not modelled. The number of shards (at least about 4 PiB of expected space per leaf shard) is not
  decided.
- **Seal key lifetime** depends on the space per leaf shard and on how many chains a solution seals on; the 5.2 years of
  a full unit at 1 PiB per leaf shard assume leaf shard blocks dominate (1.7 years if every solution sealed on three
  chains). No successor migration is specified; a farmer with exhausted keys replots under a new identity.
- **Chain wrap.** After 2^18 rotations (about 30 years) a unit's assignments become predictable; accepted, since keys of
  full units run out sooner and farmers can move to a new identity. Units below about 11 TiB at 1 PiB per leaf shard
  (proportionally larger on larger shards) have keys for longer than the cycle and become predictable after about
  30 years unless the farmer moves to a new identity.
- **Simulation limits.** Instantaneous plotting outside the toy queue, no economics, no offline churn beyond the
  closed-form share due on return, a "today" baseline without the farmer's reuse of the highest used history size
  (which only changes the coverage of the newest 5 segments, 0.071 against 0.051), and a stratified variant of the
  random schedule that would restore even replot shares for small farms was not simulated.
- **Derivation contexts.** The units step keeps the dates of the `derive_key` context strings while their inputs drop
  the history size (nothing is live, and 32 bytes of key material can't collide with the former 40 bytes); the
  maintainer can still change them in review.

## Benchmarks

### Machine

Intel Xeon (Emerald Rapids, family 6 model 207) at 2.1 GHz, cloud VM with 4 vCPUs, AVX-512. Single thread, release
build with `-C target-cpu=native`.

### WOTS+C parameters with BLAKE3

Measured with `ab-wots` and its BLAKE3 example hasher (`crates/shared/ab-wots/examples/blake3/hasher.rs`), randomizers
of `MIN_RANDOMIZER_BYTES`, N16, 128 checked bits in every row, default target sum, 16 lanes per batch. Each row was
measured in two runs, ranges show the spread.

- Signature: `chains * 16 + MIN_RANDOMIZER_BYTES`, without any Merkle path.
- Expected attempts: `2^128 / valid_digests`, computed exactly.
- Per attempt: slope of a least-squares fit of signing time against attempts (rounded up to multiples of 16) over
  150-3000 signings of random messages with different keys. Attempts were recovered by replaying randomizers outside the
  timed region.
- Worst case at 10^-9: `base + ceil(20.72 * expected_attempts / 16) * 16 * per_attempt` (attempts are geometric,
  `ln(10^9) = 20.72`).
- Key generation: `public_key()` of one key. Verification: `verify()` of one signature.

| Parameters | Signature | Randomizer | Expected attempts | Per attempt | Mean signing | Slowest observed | Worst at 10^-9 | Key generation | Verification |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| W4 | 1033 B | 9 B | 22 | 60-78 ns | 3-4 µs | 0.04-0.15 ms | 0.03-0.04 ms | 3-5 µs | 2.5-3 µs |
| W8 | 681 B | 9 B | 149 | 30-37 ns | 7-9 µs | 0.06-0.17 ms | 0.09-0.12 ms | 4-5 µs | 3 µs |
| W8, 1 zero digit | 665 B | 9 B | 1182 | 26 ns | 35 µs | 0.32-0.40 ms | 0.63 ms | 5 µs | 3 µs |
| W8, 2 zero digits | 649 B | 9 B | 9335 | 22-24 ns | 0.22-0.24 ms | 1.7-1.8 ms | 4.3-4.6 ms | 5 µs | 3 µs |
| W16 | 521 B | 9 B | 66 | 52 ns | 7-8 µs | 0.05-0.15 ms | 0.07-0.08 ms | 7 µs | 4-5 µs |
| W16, 1 zero digit | 505 B | 9 B | 1035 | 27-28 ns | 32-33 µs | 0.4-1.1 ms | 0.6 ms | 7 µs | 4 µs |
| W16, 2 zero digits | 489 B | 9 B | 16284 | 24 ns | 0.43-0.45 ms | 2.6 ms | 8.1-8.3 ms | 7 µs | 4-5 µs |
| W16, 3 zero digits | 474 B | 10 B | 256266 | 20-24 ns | 4.4-5.2 ms | 17-20 ms | 106-126 ms | 7 µs | 3-4 µs |
| W32 | 409 B | 9 B | 931 | 27-28 ns | 32-33 µs | 0.19-0.26 ms | 0.52-0.54 ms | 10-12 µs | 6-7 µs |
| W32, 1 zero digit | 393 B | 9 B | 29209 | 23-24 ns | 0.66-0.67 ms | 5.3-5.4 ms | 14.2-14.4 ms | 12 µs | 5-7 µs |
| W64 | 345 B | 9 B | 855 | 26-33 ns | 32-43 µs | 0.26-0.38 ms | 0.46-0.60 ms | 19-24 µs | 10-12 µs |
| W64, 1 zero digit | 329 B | 9 B | 53415 | 23-25 ns | 1.2-1.25 ms | 7.8-9.5 ms | 25-27 ms | 18-24 µs | 12-13 µs |
| W128 | 297 B | 9 B | 1585 | 27-32 ns | 65-77 µs | 0.5-1.1 ms | 0.92-1.08 ms | 45-49 µs | 22-24 µs |
| W128, 1 zero digit | 282 B | 10 B | 197269 | 23 ns | 4.1-4.3 ms | 24 ms | 93-94 ms | 45-49 µs | 22-24 µs |
| **W256** | **265 B** | **9 B** | **748** | **23-25 ns** | **59-66 µs** | **0.2-0.34 ms** | **0.39-0.44 ms** | **44-48 µs** | **45-48 µs** |
| W256, 1 zero digit | 250 B | 10 B | 185528 | 23-24 ns | 4.1-4.3 ms | 19-20 ms | 89-93 ms | 50-53 µs | 42-45 µs |

Expected attempts of larger sets (computed exactly, worst case estimated at 23 ns per attempt): W8 with 3 zero digits
634 B, 73794 attempts, about 35 ms; W8 with 4 zero digits 618 B, about 280 ms; W16 with 4 zero digits 458 B, about
1.9 s; W32 with 2 zero digits 378 B, about 440 ms; W64 with 2 zero digits 314 B, about 1.6 s; W128 with 2 zero digits
266 B, about 12 s.

Rules of thumb:

- The cost per attempt converges to about 23 ns (two single-block BLAKE3 hashes for the randomizer and the digest with
  16 lanes at once, plus the digit check).
- Worst case for another failure probability `p`: `ln(1/p) * expected_attempts * 23 ns`.
- Each zero digit multiplies expected attempts by about `w` and saves 16 bytes.
- Verification cost follows the remaining chain steps, `chains * (w - 1) - target_sum`. A target sum above the average
  makes verification cheaper and signing slower without changing the size. Proportionality breaks down when there are
  fewer chains than SIMD lanes: W256 has 16 chains, and its verification (2040 steps) takes about as long as its key
  generation (4080 steps).
- Key generation: `chains * (w - 1)` chain steps plus `chains` secret derivations.

### Sequential BLAKE3 chains

One step is a keyed single-block hash of a 4-byte position and the 16-byte value, truncated to 16 bytes, fed into the
next step. Median of repeated runs:

| Hashes | `ab_blake3::single_block_keyed_hash` | `blake3::keyed_hash` |
|---|---:|---:|
| 2^10 | 69 µs | 80 µs |
| 2^12 | 280 µs | 330 µs |
| 2^14 | 1.1 ms | 1.3 ms |
| 2^16 | 4.5 ms | 5.2 ms |
| 2^18 | 18 ms | 21 ms |

About 68-69 ns per sequential hash with `ab-blake3`, the same with and without `-C target-cpu=native`.

### Benchmark code

Parameter sweep (temporary example in `crates/shared/ab-wots/examples/param-sweep/main.rs`, not committed):

```rust
#![expect(incomplete_features, reason = "generic_const_*")]
#![feature(
    gca_const_items,
    gca_macroless_args,
    gca_min_const_items,
    generic_const_items,
    min_adt_const_params
)]

#[path = "../blake3/hasher.rs"]
mod hasher;

use crate::hasher::Blake3Hasher;
use ab_wots::wots_plus_c::{
    HASH_LEN, MIN_RANDOMIZER_BYTES, SIGNATURE_BYTES, WotsCHasher, WotsPlusC, WotsPlusCParams,
};
use ab_wots::{HashLen, Winternitz};
use std::hint::black_box;
use std::time::Instant;

const fn p(w: Winternitz, k: u16) -> WotsPlusCParams {
    let params = WotsPlusCParams::new(HashLen::N16, w);
    if k == 0 {
        params
    } else {
        params.with_zero_digits(k).unwrap()
    }
}

fn message(index: u64) -> [u8; 32] {
    *blake3::hash(&index.to_le_bytes()).as_bytes()
}

fn run<const PARAMS: WotsPlusCParams>(name: &str, expected_attempts: f64) {
    let hasher = Blake3Hasher::<{ HASH_LEN::<PARAMS> }, { MIN_RANDOMIZER_BYTES::<PARAMS> }>::new(
        &[1; _],
    );
    let replay = hasher.clone();
    let wots = WotsPlusC::<PARAMS, _>::new(hasher);
    let secret_seed = [2; 32];

    // Key generation and verification
    let iters = 300u64;
    let start = Instant::now();
    let mut public_keys = Vec::new();
    for key in 0..iters {
        public_keys.push(black_box(wots.public_key(&secret_seed, &key)));
    }
    let keygen = start.elapsed().as_secs_f64() / iters as f64;

    // Signing
    let runs = ((4.0e6 / expected_attempts) as u64).clamp(150, 3000);
    let mut samples = Vec::new();
    let mut signatures = Vec::new();
    for key in 0..runs {
        let msg = message(key);
        let start = Instant::now();
        let signature = black_box(wots.sign(&secret_seed, &key, &msg, u32::MAX).unwrap());
        let time = start.elapsed().as_secs_f64();
        let mut attempt = 0u32;
        while replay.randomizer(&secret_seed, &key, &msg, attempt) != signature.randomizer {
            attempt += 1;
        }
        // Attempts are tried in batches of 16
        let attempts = f64::from((attempt / 16 + 1) * 16);
        samples.push((attempts, time));
        if key < iters {
            signatures.push((key, msg, signature));
        }
    }

    let start = Instant::now();
    for (key, msg, signature) in &signatures {
        assert!(black_box(wots.verify(&public_keys[*key as usize], key, msg, signature)));
    }
    let verify = start.elapsed().as_secs_f64() / signatures.len() as f64;

    // Least squares: time = base + attempts * per_attempt
    let n = samples.len() as f64;
    let mx = samples.iter().map(|s| s.0).sum::<f64>() / n;
    let my = samples.iter().map(|s| s.1).sum::<f64>() / n;
    let sxy = samples.iter().map(|s| (s.0 - mx) * (s.1 - my)).sum::<f64>();
    let sxx = samples.iter().map(|s| (s.0 - mx) * (s.0 - mx)).sum::<f64>();
    let per_attempt = sxy / sxx;
    let base = my - per_attempt * mx;
    let max_time = samples.iter().map(|s| s.1).fold(0.0, f64::max);
    let worst_attempts = (expected_attempts * 20.72 / 16.0).ceil() * 16.0;
    let worst = base + worst_attempts * per_attempt;

    println!(
        "{name:10} sig={:4}B  E[att]={:>9.0}  per_att={:5.1}ns  base={:6.1}us  mean_sign={:8.3}ms  max_obs={:8.3}ms  worst(1e-9)={:8.2}ms  keygen={:6.1}us  verify={:6.1}us  runs={runs}",
        SIGNATURE_BYTES::<PARAMS, { MIN_RANDOMIZER_BYTES::<PARAMS> }>,
        expected_attempts,
        per_attempt * 1e9,
        base * 1e6,
        my * 1e3,
        max_time * 1e3,
        worst * 1e3,
        keygen * 1e6,
        verify * 1e6,
    );
}

macro_rules! sweep {
    ($($w:ident $k:literal $a:literal;)*) => {
        $(
            run::<{ p(Winternitz::$w, $k) }>(concat!(stringify!($w), " k=", $k), $a as f64);
        )*
    };
}

fn main() {
    sweep! {
        W4 0 22;
        W8 0 149;
        W8 1 1182;
        W8 2 9335;
        W16 0 66;
        W16 1 1035;
        W16 2 16284;
        W16 3 256266;
        W32 0 931;
        W32 1 29209;
        W64 0 855;
        W64 1 53415;
        W128 0 1585;
        W128 1 197269;
        W256 0 748;
        W256 1 185528;
    }
}
```

Expected attempts were computed with this Python script (exact counts of digit combinations with the target sum):

```python
from math import log2, ceil

def combos(chains, w, s):
    c = [1]
    for _ in range(chains):
        n = [0] * (len(c) + w - 1)
        for i, v in enumerate(c):
            if v:
                for d in range(w):
                    n[i + d] += v
        c = n
    return c[s] if s < len(c) else 0

for lw in range(2, 9):
    w = 2 ** lw
    digits = 128 // lw
    for k in range(0, 8):
        chains = digits - k
        if chains <= 0:
            break
        # Rounded up like the crate does, counts are the same either way by symmetry
        target_sum = (chains * (w - 1) + 1) // 2
        valid = combos(chains, w, target_sum)
        expected_attempts = 2 ** 128 / valid
        randomizer_bits = ceil((2 * 128 - int(log2(valid))) / 2)
        signature = chains * 16 + -(-randomizer_bits // 8)
        print(w, k, chains, signature, expected_attempts)
```

Sequential chains (temporary example `crates/shared/ab-wots/examples/chain-bench/main.rs`, not committed):

```rust
use std::hint::black_box;
use std::time::Instant;

const KEY: [u8; 32] = [7; 32];

#[inline(always)]
fn step_ab(position: u32, value: &[u8; 16]) -> [u8; 16] {
    let mut input = [0u8; 20];
    input[..4].copy_from_slice(&position.to_le_bytes());
    input[4..].copy_from_slice(value);
    let hash = ab_blake3::single_block_keyed_hash(&KEY, &input).unwrap();
    *hash.first_chunk().unwrap()
}

#[inline(always)]
fn step_blake3(position: u32, value: &[u8; 16]) -> [u8; 16] {
    let mut input = [0u8; 20];
    input[..4].copy_from_slice(&position.to_le_bytes());
    input[4..].copy_from_slice(value);
    let hash = blake3::keyed_hash(&KEY, &input);
    *hash.as_bytes().first_chunk().unwrap()
}

fn chain(steps: u32, step: fn(u32, &[u8; 16]) -> [u8; 16]) -> [u8; 16] {
    let mut value = [1u8; 16];
    for position in 0..steps {
        value = step(position, &value);
    }
    value
}

fn measure(name: &str, step: fn(u32, &[u8; 16]) -> [u8; 16]) {
    for log in (10..=18).step_by(2) {
        let steps = 1u32 << log;
        let reps = ((1u32 << 24) / steps).max(5);
        let mut times = Vec::new();
        for _ in 0..reps {
            let start = Instant::now();
            black_box(chain(black_box(steps), step));
            times.push(start.elapsed().as_secs_f64());
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = times[times.len() / 2];
        println!(
            "{name:8} 2^{log:<2} = {steps:6} hashes: median {:9.1} us, {:5.1} ns/hash",
            median * 1e6,
            median * 1e9 / f64::from(steps)
        );
    }
}

fn main() {
    measure("ab-blake3", step_ab);
    measure("blake3", step_blake3);
}
```

## References

- Blog posts in `website/main/content/blog/`:
  - `2025/2025-12-11-steps-towards-multi-shard-farming.md`: shard allocation algorithm and its intent.
  - `2025/2025-12-19-permissionless-assignments-of-farmers-to-shards.md`: first implementation.
  - `2025/2025-07-07-simplifying-plot-expiration.md`: why history size is mixed into shard allocation.
  - `2026/2026-03-17-super-segments-part-2.md`: plan to reduce shard membership proof hashes to 8 bytes.
  - `2026/2026-01-24-making-risc-v-interpreter-faster.md`: BLAKE3 and ed25519 costs inside the interpreter.
- Pull requests of `nazar-pc/abundance`: 476 (shard assignment and rotation), 277 (earlier description of shard
  allocation), 1018 (`ab-wots`).
- Code: `crates/shared/ab-wots`,
  `crates/shared/ab-core-primitives/src/{block/header.rs,solutions.rs,sectors.rs,shard.rs}`,
  `crates/farmer/ab-farmer-components/src/shard_commitment.rs`,
  `crates/farmer/ab-farmer/src/single_disk_farm/{identity.rs,block_sealing.rs,plotting.rs,farming.rs}`,
  `crates/node/ab-client-consensus-common/src/consensus_parameters.rs`,
  `crates/node/ab-client-block-verification/src/beacon_chain.rs`, `crates/node/ab-node/src/cli/run/chain_spec.rs`.
- Step 2 code:
  `crates/shared/ab-core-primitives/src/{farm_commitments.rs,shard.rs,solutions.rs,trees.rs,trees/hashers.rs}`,
  `crates/farmer/ab-farmer-components/src/farm_commitments.rs`,
  `crates/farmer/ab-farmer/src/single_disk_farm/identity.rs`.
- Step 3 code: `crates/shared/ab-core-primitives/src/wots_plus_c_seal.rs`,
  `crates/shared/ab-core-primitives/benches/wots_plus_c_seal.rs`.
- Subspace protocol specification, proof of archival storage, section "Sector Expiration" (today's expiration rule):
  https://subspace.github.io/protocol-specs/docs/consensus/proof_of_archival_storage.
- Replot schedule: today's expiration in `SectorId::derive_expiration_history_size()` and pieces in
  `SectorId::derive_piece_index()` (`crates/shared/ab-core-primitives/src/sectors.rs`), validity checks in
  `verify_piece_inner` (`solutions.rs`), the farmer's `select_history_size()`
  (`crates/farmer/ab-farmer/src/single_disk_farm/plotting.rs`). The simulation and review scripts of the unit redesign
  (Python) were not committed.
- Units step code (branch `claude/fixed-units-replot-schedule`):
  `crates/shared/ab-core-primitives/src/{replot_schedule.rs,replot_schedule/tests.rs,farm_commitments.rs,solutions.rs}`,
  `crates/node/ab-client-block-verification/src/beacon_chain.rs`, `crates/node/ab-node/src/cli/run/chain_spec.rs`,
  `crates/farmer/ab-farmer-components/src/farm_commitments.rs`,
  `crates/farmer/ab-farmer/src/single_disk_farm/{plotting.rs,plotting/tests.rs}`, `specs/00-subspace-diff.md`.
- SPHINCS+C: Kudinov, Hülsing, Ronen, Yogev, "SPHINCS+C: Compressing SPHINCS+ With (Almost) No Cost", IACR ePrint
  2022/778.
- FIPS 205 (SLH-DSA), which specifies WOTS+ as used in SPHINCS+.
