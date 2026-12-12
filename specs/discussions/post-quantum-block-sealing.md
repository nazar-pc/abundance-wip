# Post-quantum block sealing and shard commitments

This is a design record. It collects the motivation, the measurements, the flaws of the current design, the agreed
design and the alternatives that were rejected along the way, so that it can later be turned into documentation in the
book (`website/book`) and into a blog post. Nothing here is implemented yet. Code references point to upstream `main`
at commit `c7c3c53` (which includes the `ab-wots` crate from PR 1018), unless stated otherwise. The record was reviewed
by an independent audit (cryptography, consensus, accuracy and completeness), whose findings are incorporated.

Where numbers come from:

- "measured": measured on the machine described in [Benchmarks](#benchmarks);
- "computed": exact calculation from the parameters (for example expected signing attempts);
- "estimate": calculation from a model or from other measurements, with the assumptions stated next to it;
- everything else about the current code was checked in the code.

## Contents

1. [Motivation](#motivation)
2. [Current design](#current-design)
3. [Flaws of the current design](#flaws-of-the-current-design)
4. [Requirements and constraints](#requirements-and-constraints)
5. [Choice of WOTS+C](#choice-of-wotsc)
6. [New design](#new-design)
7. [What changes for farmers](#what-changes-for-farmers)
8. [Security analysis](#security-analysis)
9. [Alternatives considered](#alternatives-considered)
10. [Implementation plan](#implementation-plan)
11. [Open questions](#open-questions)
12. [Benchmarks](#benchmarks)
13. [References](#references)

## Motivation

Blocks are sealed by the farmer that produced the winning solution: the farmer signs the hash of the header without the
seal (the pre-seal hash) with an ed25519 key, and the public key hash of that key is the farmer's identity in every
consensus data structure (`Solution::public_key_hash`, `SectorId` derivation, shard assignment).

The seal binds the block contents to the owner of the solution. `Solution` only contains the public key hash, the
ed25519 public key itself is revealed in the seal of the farmer's first block. Someone who knows the secret key can seal
other block contents for that farmer's published solutions. `Solution` has no reward address, so what exactly a forger
gains depends on where rewards go, which isn't designed yet (see [Open questions](#open-questions)).

ed25519 is broken by a large enough quantum computer (Shor's algorithm recovers the secret key from the public key),
and the public key is public after the first block. The rest of the consensus is already built from hash functions
only: proof of space, proof of time, Merkle trees, and the permissionless shard assignment, which was deliberately
designed without VRFs or elliptic curve cryptography for this reason (see the blog post from 2025-12-11 in
[References](#references)). The block seal is the last piece that isn't post-quantum. Plots are bound to the identity
through `SectorId` (the public key hash is its key), so changing the signature scheme later means replotting
everything.

Hash-based signatures only rely on the security of the hash function, which fits the rest of the design. Their downside
is size, and header size matters for light clients. The most compact hash-based option is a one-time signature, which
fits block sealing well: a key only needs to sign once per block that it seals.

While working on this, flaws of the shard assignment design were found (see
[Flaws of the current design](#flaws-of-the-current-design)), and the seal keys turned out to have to be committed in
the same structure as shard commitments. The new design fixes both together.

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
  only forwards them), builds a block and asks the farmer to seal it with `BlockSealInfo {pre_seal_hash,
  public_key_hash}` (`crates/farmer/ab-farmer-rpc-primitives/src/lib.rs`). The farmer signs any pre-seal hash addressed
  to its public key hash (`crates/farmer/ab-farmer/src/single_disk_farm/block_sealing.rs`). The node waits up to 500 ms
  for the seal (`BLOCK_SEALING_TIMEOUT` in `crates/node/ab-client-block-authoring/src/slot_worker.rs`).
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
- The unit that is assigned to a shard is "public key hash + history size + root of commitments". It is capped at 65 TiB
  by `SectorIndex` being `u16` (2^16 sectors of `max_pieces_in_sector` pieces; `max_pieces_in_sector` is expected to
  rise over time). This cap is crucial for balancing farming power between shards. Mixing the history size in prevents
  inflating effective plot size by committing the same sector to several history sizes.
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
  beacon chain block `entropy_source_block_number = block_number.saturating_sub(shard_rotation_delay) /
  shard_rotation_interval * shard_rotation_interval` (`shard_membership_entropy_source` in
  `crates/node/ab-client-consensus-common/src/consensus_parameters.rs`). Production values are
  `shard_rotation_interval = 360` and `shard_rotation_delay = 180` blocks (the chain spec uses 36 and 18 for testing).
  With 1-second slots and slot probability 1/10, blocks are about 10 seconds apart, so the rotation interval is about
  one hour and entropy is known about 30 minutes before it applies. Because of the saturating subtraction, blocks
  `0..delay + interval` all use the genesis proof of time (a constant), so the first rotation lasts 540 blocks in
  production. The node syncs onto the shards the farmer will be assigned to ahead of time, within
  `shard_rotation_delay`.
- A sector plotted at `history_size` expires at a pseudorandom history size, uniform in
  `[history_size + min_sector_lifetime, 4 * history_size + min_sector_lifetime)`
  (`derive_expiration_history_size` in `sectors.rs`). Lifetime is measured in history size, not time. Assuming history
  grows at a roughly constant rate, a unit lives up to about three times the age of the chain at the time it was
  plotted, and about half that on average.

## Flaws of the current design

1. **ed25519 is not post-quantum**, see [Motivation](#motivation).
2. **Shard assignment becomes predictable after the first reveal.** The shard comes from
   `keyed_hash(public_key_hash, shard_commitments_root || shard_membership_entropy || history_size)`. The first solution
   of a unit reveals `shard_commitments_root`, after which anyone can compute the shard of that unit for every future
   rotation. The private values don't help, because the shard doesn't depend on them.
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
7. **The shard commitments seed is a plain hash of the identity secret** without domain separation, stored in plaintext
   and meant to be shared with the node.

## Requirements and constraints

These were stated or confirmed by the maintainer during the design discussion:

- Post-quantum security, 128-bit security level (see [Security level](#security-level) for what that means for each
  part), BLAKE3 as the hash function.
- Header size is the main cost to minimize.
- The farmer trusts its node and the node trusts its farmer. Blind signing by the farmer is expected. The node doesn't
  verify solutions before building a block: block import verifies them anyway, and verifying earlier would be wasted
  work and duplicated code.
- The 65 TiB cap of a unit is crucial for balancing farming power between shards. Anything the farmer can choose freely
  inside `SectorId` without affecting shard rotation would let a farmer plot an unbounded amount of space that is all
  assigned to the same shard. This is not allowed.
- Shard assignment can't depend on seals: the node syncs onto the shards the farmer requests ahead of time. (In the new
  design assignment depends on `seal_keys_root`, a commitment fixed when the unit is created and known to the farmer;
  only verification of an assignment needs a seal to recover it.)
- Someone plotting sectors under someone else's public key hash is not a concern: they do the work consensus
  participants are supposed to do and gain nothing, and there is no equivocation punishment that could be used to frame
  the owner of the public key hash.
- Replotting a few sectors is not a consensus concern, a farmer has thousands of sectors. Replotting and rewriting
  sectors is still much more expensive for the farmer than updating a small piece of state when a block is won.
- Plotting the same sector again at the same history size is rare. It is acceptable if avoiding it makes proofs larger
  or has other negative side effects, but if there is a cheap way to avoid it, it should be avoided. (In the agreed
  design seal keys don't depend on sectors, so this no longer matters for key reuse.)
- The public key hash is used everywhere except the seal to keep those data structures fixed in size and ready for a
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
| WOTS+C, N16, W256 (chosen) | 265 B | recovered from the signature | one-time, hash-based, seal with key path is 557 B |

A WOTS+ or WOTS+C public key is recovered from the signature and the message, so only a commitment to it has to exist
somewhere, and with a Merkle tree over many keys only an authentication path has to be sent. That is what makes it
possible to bind seal keys to sectors without sending a public key (see [New design](#new-design)). What a block header
actually carries is the 557-byte seal: the signature plus a key index and an 18-node path.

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

In the new design the consequence is larger than one key: any key of a unit can seal any solution of that unit, and
verifiers keep no record of used keys, so one broken key lets anyone seal every past and future solution of that unit
until the unit is replotted (see [Key reuse](#key-reuse-and-counter-loss) under Security analysis).

### Verification cost

- Native: about 45 µs per W256 signature (measured, single signature, not batched). ed25519 verification takes about
  16.6 µs natively (from the interpreter blog post, measured on a different machine).
- Inside the RISC-V interpreter, if headers are ever verified there (estimate): verifying a W256 seal takes about 2065
  BLAKE3 compressions (2040 chain steps, the message digest, about 4 for the public key compression and 18 path nodes).
  At the per-compression cost of hashing a BLAKE3 chunk from the interpreter blog post (2026-01-24), that is about
  7.8 ms with eager decoding and 16 ms with lazy decoding, compared to 2.1 ms and 4.6 ms for ed25519, about 3.6 times
  slower. Single-block chain steps may have extra per-call overhead in the interpreter that wasn't measured. The shard
  value reveal adds up to 2^10 + 8 compressions. W16 would be about 0.9 ms (eager).

## New design

### Terms

- Unit: everything a farmer plots for one public key hash and one history size under one `shard_commitments_root`. Up
  to 2^16 sectors (65 TiB). All sectors of a unit are assigned to the same shard at any given time.
- Unit nonce: a random value the farmer picks when creating a unit and keeps in its farm metadata. It is an input of
  every secret derivation of the unit, so that two units with the same identity and history size (a replacement unit,
  a unit recreated after losing state) never share keys or shard values. It is never sent.
- Rotation index: `block_number.saturating_sub(shard_rotation_delay) / shard_rotation_interval` of the beacon chain
  block number, which equals `entropy_source_block_number / shard_rotation_interval`. With production values it changes
  about once per hour. Rotation 0 lasts 540 blocks and uses genesis entropy.
- Shard value: a private 16-byte value of a unit for one rotation index, revealed when the unit wins.
- Shard value chain: one of the hash chains that hold the shard values (not to be confused with WOTS+C chains or with
  blockchains).
- Seal key: one WOTS+C key (N16, W256) of a unit.

### Overview

Everything below is per unit and fixed when the unit is created, before its first sector is plotted:

```text
identity secret, history size, unit nonce
 ├─ shard values: 2^8 shard value chains of 2^10 values → tree with 2^8 leaves  → shard_values_root
 └─ seal keys:    2^18 WOTS+C keys                     → tree with 2^18 leaves → seal_keys_root

shard_commitments_root = keyed_hash(shard_values_root || seal_keys_root)
SectorId               = keyed_hash(public_key_hash, sector_index || history_size || shard_commitments_root)
shard                  = keyed_hash(public_key_hash,
                                    shard_commitments_root || shard_value || shard_membership_entropy || history_size)
```

`SectorId` derivation is unchanged. Both subtree roots are recomputed by the verifier: `shard_values_root` from the
shard value and its path in the `Solution`, `seal_keys_root` from the seal. Neither `shard_commitments_root` nor the
subtree roots are sent in the header. The size of `shard_commitments_root` (16 or 32 bytes) is an open question, see
[Unit root and sector ID](#unit-root-and-sector-id).

### Shard values

- The unit has 2^8 shard value chains. Chain `chain_index` starts from a secret seed derived from the identity secret,
  the history size, the unit nonce and the chain index, and has 2^10 steps; every step is a keyed 16-byte hash whose
  input includes the chain index and the step position. Values `value[0..2^10]` are the seed and the results of the
  first `2^10 - 1` steps, the chain end is the result of the last step. The tree over the 2^8 chain ends has root
  `shard_values_root`.
- At rotation index `rotation_index`, the chain is `(rotation_index / 2^10) mod 2^8` and the position within it is
  `position = rotation_index mod 2^10`. The revealed value is the one `position + 1` steps before the chain end (so the
  last position reveals the seed). The verifier hashes the value forward `position + 1` times to get the chain end, then
  checks the 8-node path at leaf index `chain_index` to `shard_values_root`.
- Hashing forward only yields values of earlier positions, which were already revealed or are no longer used. Values of
  later positions are preimages of revealed ones, so they stay private. The chain end itself is never a shard value, so
  sibling leaves in revealed paths leak nothing.
- Positions are a function of the rotation index only. When a farmer plotted and how often it won don't matter: a
  farmer that wins several times in one rotation reveals the same value every time, and every block in a given rotation
  costs every verifier the same. Chain length and tree depth are consensus constants, and the verifier hashes exactly
  `position + 1` times, so a farmer can't make verification more expensive.
- Verification hashes up to 2^10 times sequentially, about 69 µs (measured for 2^10 sequential hashes, 35 µs on average
  over a chain), plus 8 tree hashes. Each step depends on the previous one, so a single chain can't use SIMD, but
  verification of several blocks could hash their chains in parallel lanes.
- The farmer keeps the tree in memory (2^8 leaves, 4 KiB of leaves per unit) and computes the needed chain value on the
  fly from the chain seed (up to 2^10 hashes, about 70 µs).
- Creating the tree takes 2^18 hashes: about 18 ms sequentially (estimate from the measured 69 ns per hash), less when
  the 256 independent chains are hashed in SIMD lanes.
- Positions are absolute: a revealed value exposes all earlier positions of its chain, including positions from before
  the unit existed, and they repeat one cycle (2^18 rotations) later. So no position repeats within any window of
  `2^18 - 2^10` rotations of a unit's life, about 30 years at one hour per rotation. Assuming constant history growth,
  that covers units plotted while the chain is younger than about 10 years. After a wrap, values revealed in the
  previous cycle repeat and the remaining sectors of a very old unit become predictable (see
  [Open questions](#open-questions)).
- Proof in the `Solution`: shard value 16 bytes + path 8 x 16 bytes = **144 bytes**.

### Seal keys

- The unit has 2^18 WOTS+C keys (N16, W256), derived from the identity secret, the history size and the unit nonce, with
  a Merkle tree over their public keys with root `seal_keys_root`.
- The key index is at the same time the leaf index in the tree and the WOTS+C key address, which is an input of every
  WOTS+C hash (chain steps, public key compression, message digest, randomizer). Verifiers reject key indices of 2^18
  and above, so the 3-byte index has one canonical encoding.
- Any sector of the unit uses the next unused key: keys are used in order. A block that a solution seals on the beacon
  chain, an intermediate shard and a leaf shard uses three consecutive keys, and every distinct pre-seal hash gets a
  fresh key.
- The farmer keeps a durable counter of used keys per unit, see [What changes for farmers](#what-changes-for-farmers).
  Nothing is replotted after a win.
- Key generation takes 2^18 x 45 µs, about 12 seconds per unit on one core (estimate from the measured per-key time),
  once when the unit is created, and parallelizes trivially. The farmer keeps the top 10 levels of the tree (about
  32 KiB) and regenerates the 256-key subtree it needs when sealing (about 12 ms, estimate).
- Seal: type byte 1 + key index 3 + path 18 x 16 + signature 265 = **557 bytes**.

How long 2^18 keys last: a unit seals roughly `360 * unit_size / space_per_leaf_shard` blocks per rotation (estimate:
360 blocks per rotation, the leaf shard solution range scaled by the number of leaf shards, assuming far more leaf
shards than intermediate shards so that leaf shard blocks dominate). Lifetimes below assume the unit stays full; sectors
expire over time, so real lifetimes are longer.

| Seal keys | Seal | 16 TiB unit, 1 PiB per leaf shard | 16 TiB unit, 10 PiB per leaf shard | 65 TiB unit, 1 PiB per leaf shard |
|---|---|---|---|---|
| 2^16 | 525 B | about 16 months | about 13 years | about 4 months |
| **2^18** | **557 B** | **about 5.3 years** | **about 53 years** | **about 1.3 years** |
| 2^20 | 589 B | about 21 years | about 210 years | about 5.2 years |

The maintainer expects plotting units to be almost always under 16 TiB and total space to be well above 1 EiB with
around 1000 leaf shards (more than 1 PiB per leaf shard).

The model only holds while a unit is a small fraction of its leaf shard. The hard limit is one block per slot per chain:
a unit that dominates a small network (a dev network, an early testnet) could use 2^18 keys in about 3 days on one chain
or about 1 day on three chains (2^18 one-second slots); with a single farmer and blocks every 10 seconds on three chains
it is about 10 days. Seals per unit also grow with `max_pieces_in_sector`, while 2^18 is a constant (see
[Open questions](#open-questions)).

### Unit root and sector ID

`shard_commitments_root = keyed_hash(shard_values_root || seal_keys_root)` is the root that goes into `SectorId`
exactly as today. The seal key is bound to the solution through `SectorId`: a different `seal_keys_root` gives a
different `SectorId`, so proof of space and everything derived from `SectorId` fail. This is why seal keys have to be
committed under `shard_commitments_root`: anything that enters `SectorId` must also enter shard derivation, or the
65 TiB cap breaks (see [Unit cap](#unit-cap)).

`shard_commitments_root` is never sent, so its size doesn't affect the header. With 16 bytes, the `SectorId` input is
26 bytes and the shard derivation input 56 bytes, one BLAKE3 block each; a collision on the combining hash costs about
2^64-2^66 (see [Hash sizes and grinding](#hash-sizes-and-grinding)). With 32 bytes, the `SectorId` input stays at
42 bytes, shard derivation needs two compressions (72 bytes) and the combining hash is out of reach for collisions.

### Shard derivation

```text
shard = keyed_hash(public_key_hash, shard_commitments_root || shard_value || shard_membership_entropy || history_size)
```

The result is mapped to a leaf shard the same way as today. `shard_commitments_root` must stay in it, see
[Unit cap](#unit-cap). There is no pseudorandom leaf index anymore, the position comes from the rotation index.

After a reveal, outsiders know `shard_commitments_root` and which position comes next, but not the next value, so the
next assignment stays private until the unit reveals it.

### Hashing and domain separation

- 16-byte outputs for all nodes, chain steps and values (see [Hash sizes and grinding](#hash-sizes-and-grinding)).
- Distinct BLAKE3 keys (or domain bytes) for shard value chain steps, the shard values tree, the seal keys tree and the
  combining hash, all derived from `(public_key_hash, history_size)` and none equal to `public_key_hash` itself. The
  combining hash has exactly the shape of an inner node, so it must not share a key with the trees.
- Shard value chain steps take the chain index and the position as input, so the 256 chains don't share step
  functions.
- The WOTS+C public seed is a function of `(public_key_hash, history_size)` only, because the verifier needs it before
  `shard_commitments_root` exists. The WOTS+C secret seed and the shard value chain seeds are separate secrets derived
  from the identity secret with distinct contexts, the history size and the unit nonce.
- Whether tree nodes are also tweaked by position is an open question, see [Open questions](#open-questions).

### Header layout

`SolutionShardCommitment` (704 bytes) is replaced by the shard value and its path (144 bytes). The ed25519 seal
(97 bytes) is replaced by the WOTS+C seal (557 bytes). The `Ed25519` seal type is removed (the chain isn't live).

| | Seal | Shard commitment data | Total |
|---|---|---|---|
| Today | 97 B | 704 B | 801 B |
| New | 557 B | 144 B | 701 B (-100 B) |

| | Today | New |
|---|---|---|
| `Solution` | 2424 B | 1864 B |
| Beacon chain header | 2762-2846 B | 2662-2746 B |
| Intermediate shard header | 2785 B | 2685 B |
| Leaf shard header | 2753 B | 2653 B |

`Solution::public_key_hash` stays.

### Verification

1. Compute the rotation index from the beacon chain block number and consensus constants, hash the shard value forward
   to the chain end and compute `shard_values_root` from the 8-node path at leaf index `chain_index`.
2. Check that the key index is below 2^18, recover the WOTS+C public key from the signature and the pre-seal hash, and
   compute `seal_keys_root` from the key index and the 18-node path.
3. `shard_commitments_root = keyed_hash(shard_values_root || seal_keys_root)`.
4. Check the shard, derive `SectorId` and verify the rest of the solution (proof of space, chunks, pieces) as today.

Consequences:

- There is no standalone seal validity anymore. WOTS+C recovery returns some public key for any chain values; the only
  standalone failures are an invalid randomizer, a digest that doesn't satisfy the target sum and a key index out of
  range. A wrong seal (or a wrong shard value path) shows up as a wrong shard or as an invalid proof of space under the
  wrong `SectorId`. `is_sealed_correctly` as a header-only check, `check_seal` comparing public key hashes at parse
  time and the distinction between `InvalidSeal` and `InvalidProofOfSpace` go away.
- `shard_commitments_root` becomes an explicit input of all `Solution` verification entry points. `verify_sequential`
  and piece verification build `SectorId` too, so the recovered root has to be carried between verification stages
  (recomputing it costs about 45 µs plus up to 69 µs).
- The seal is verified before the solution today (`is_sealed_correctly` before `verify_stateless`), so the order fits.

### Seal type and interchangeability

The public key hash stays the identity in every data structure. What a seal type contributes to `SectorId` is "the seal
key commitment": whatever the verification of that seal type recovers. A future signature scheme is a new seal type
plus a replot, which a new `SectorId` already implies. A scheme that can't recover its key from the signature (such as
ed25519) would need its key commitment sent explicitly.

### Node

- Shards are synced ahead of time based on what the farmer requests, as today.
- Block production doesn't verify solutions or seals, block import does.

## What changes for farmers

State per unit:

- the unit nonce, the history size and `shard_commitments_root`;
- the shard values tree (4 KiB of leaves) and the top 10 levels of the seal keys tree (about 32 KiB), in memory and
  optionally cached on disk to avoid 12 seconds of key generation per unit at start;
- the seal key counter.

The number of units stays small, because `select_history_size` reuses the most recent history size when plotting.

Shard prediction: the farmer knows all shard values, so as soon as the entropy for a rotation is known (about 30 minutes
ahead), it computes each unit's shard and tells the node which shards to sync onto. For proving and prediction the
farmer also needs the rotation index, so slot notifications must carry it (or the beacon chain block number it comes
from) next to the entropy. `FarmerShardMembershipInfo` will change accordingly.

Sealing:

- `BlockSealInfo` must identify the unit whose keys to use (for example the history size and sector index of the
  solution). The farmer still signs blindly, it doesn't need to know the solution or the chain.
- Every distinct pre-seal hash gets a fresh key; a repeated request with the same pre-seal hash gets the cached
  signature back. There is no rule of one seal per solution and chain: it can't be enforced from what the farmer sees,
  isn't needed for key safety, and would refuse a legitimate request for the same solution on a different parent.
- The counter is reserved in batches: the next batch is persisted in the background before the current one runs out,
  never on the sealing path (the node waits at most 500 ms for a seal). A crash wastes at most one batch of keys.
- The counter lives in the farm directory under the existing farm lock.

Failure handling:

- If the counter is missing or unreadable while plots exist (corruption, partial restore), the unit is treated as
  exhausted. The highest key index seen on chain is only a lower bound, because seals of blocks that weren't included
  are not visible.
- Copying an identity with its counter to another farm, or restoring an old backup, can't be guarded against and
  compromises the unit (see [Key reuse and counter loss](#key-reuse-and-counter-loss)). This must be documented for
  farmers: farm directories must never be copied or restored.
- An exhausted unit can still find solutions but can't seal them. The farmer starts moving its sectors to a new unit
  (with a new unit nonce) before the counter runs out and warns the operator.

## Security analysis

### Security level

N16 gives 128-bit security against classical attackers for forging a seal: preimage-type attacks on WOTS+C chain values,
on a message digest with the same digits, and on shard values. Against a quantum attacker, Grover's algorithm reduces
those to about 2^64, which matches NIST category 1, the same as SLH-DSA-128. Collisions found by the farmer on 16-byte
tree nodes cost about 2^64-2^70 classically (see [Hash sizes and grinding](#hash-sizes-and-grinding)); quantum
collision search on 128 bits stays around 2^64 in realistic cost models.

### Unit cap

`SectorId` is deterministic in `(public_key_hash, sector_index, history_size, shard_commitments_root)`, so a unit has at
most 2^16 sectors. A farmer can choose `shard_commitments_root` freely (verifiers can't check how it was derived), but
any different root is a different unit with its own independent rotation, because the root is part of shard derivation.
The cost of more units is the farmer's own: following more shards.

This only holds if every input of `SectorId` except `sector_index` is also an input of shard derivation. Two early
proposals violated that, see [Alternatives considered](#alternatives-considered):

- Putting a per-sector key root (and a nonce) into `SectorId` lets the farmer create unlimited sector IDs per unit.
- Dropping `shard_commitments_root` from shard derivation (deriving the shard from the shard value only) lets the farmer
  change `seal_keys_root` or unused leaves to get new units with identical rotations, or set all values equal to put all
  units of all its identities onto one shard forever.

### Privacy of assignment

- Shard values are private until revealed, and later positions are preimages of revealed ones.
- Leaves of the shard values tree are chain ends, which are never shard values, so revealed paths don't expose private
  values.
- The seal keys path exposes hashes of WOTS+C public keys, which say nothing about shards.
- See [Shard values](#shard-values) for what happens after positions wrap around.

### Hash sizes and grinding

Once the shard depends on the revealed value, the tree must resist collisions found by the farmer who builds it: two
openings of the same root mean two valid values and two shards to choose from. Generic cost of any extra choice is at
least `2^(node_bits / 2)`. For the original 2^20-leaf tree, a practical strategy (two colliding subtrees under one node
near the top, found with a claw search) gives a choice between two values at every position for one collision.
Estimated costs at about 2^34 BLAKE3 compressions per second per GPU (assumed throughput):

| Node size | 2 choices at every position | Larger choices (rough, method not verified) |
|---|---|---|
| 8 bytes | about 2^37.8 compressions, seconds | 32 choices (about 30x concentration on one shard): about 2^52, about 3 GPU-days; 1024 choices: about 2^61.5, about 6 GPU-years |
| 12 bytes | about 2^53.8, about 10 GPU-days | |
| 14 bytes | about 2^61.8, about 7 GPU-years | |
| 16 bytes | about 2^69.8, about 1900 GPU-years | |

In the new structure the cheapest route to two choices at every position goes through the combining hash: a claw on
`keyed_hash(shard_values_root || seal_keys_root)` with two different shard value sets costs about 2^66 compressions with
16-byte outputs (giving up the upper half of the seal keys; about 136 GPU-years), or about 2^69 when varying a single
dummy key leaf. A collision inside a shard value chain only gives a choice at later positions of that one chain and
costs up to about 2^75. These were estimated during the review and not verified independently.

With `k` choices among `N` leaf shards, the chance of landing in a target shard is about `k / N`, so `k` is the
concentration factor. 8 and 12 bytes are insufficient. The decision is 16-byte nodes and values everywhere (shard
values, chain steps and both trees). With a 32-byte `shard_commitments_root` the combining hash route disappears.

Hash keys are derived per `(public_key_hash, history_size)`, so a collision set can't be reused across identities or
history sizes. It can be reused across units that share both, which a farmer can create in any number by varying the
other subtree; a collision at 2^66 or more stays impractical either way.

Grinding `shard_commitments_root` at plot time against unknown future entropy is useless. Against known entropy (known
about 30 minutes before it applies, used for about an hour), a farmer that can plot fast enough can target a shard for
one or two rotations by trying roots before plotting. Trying a root is cheap (changing one unused leaf costs a handful
of hashes), so the bound is plotting throughput relative to `shard_rotation_delay + shard_rotation_interval`. This
already exists today (grinding the root against the current derivation). Rotation 0 uses the constant genesis entropy,
so grinding for it is free for everyone, as today.

### Solution theft

Sealing someone else's published solution with a different key requires a `seal_keys_root` that gives the same
`shard_commitments_root`, or a `SectorId` for which the published proof of space, chunks and pieces still verify, which
amounts to finding a new solution. The first is a second preimage in the seal keys tree: because the key index is both
the leaf index and the WOTS+C key address, every forgery attempt is tied to one leaf position and has one target per
level, about 2^128 (without that binding, every revealed node of the unit's tree would be a target, about 2^109).

An outsider can't create a second valid seal for the same message and key either: a second randomizer with the same
digest exists only with probability about 2^-56 (2^72 randomizers against a 128-bit digest), and another message needs
about 2^128 work. So block roots aren't malleable by outsiders. The producing farmer can seal the same header with any
of its keys, which adds nothing over changing block contents.

### Key reuse and counter loss

Keys are per unit and used in order, so reuse only happens if the counter is lost or rolled back (restoring a backup,
copying the farm). Any key of a unit can seal any solution of the unit, and verifiers keep no record of used keys, so
one reused key lets anyone seal every past and future solution of that unit with other block contents until the unit
is replotted. A consensus rule that key indices of a unit must increase along the chain ancestry would confine a
broken key to forks where it is still fresh, but needs per-unit chain state (see [Open questions](#open-questions)).
Replotting a sector at the same history size no longer matters, because keys don't depend on sectors.

## Alternatives considered

1. **Identity-wide key tree** (`public_key_hash` = hash of a public seed and the root of 2^20-2^24 WOTS+C keys, keys
   used in order with a global counter, no `SectorId` change). It authenticates the public key hash and needs no
   replotting. Rejected: larger seal (605-669 bytes including the 16-byte public seed), a single global counter for the
   whole identity, about 13 minutes of key generation for 2^24 keys, and authenticating the public key hash turned out
   not to be needed.
2. **Per-sector key root in `SectorId`**, optionally with a random nonce per plot (seal 298 bytes with 4 leaves per
   sector, 0 extra header bytes for the root). Rejected: the verifier can't check the derivation of the key root, so it
   is a free choice that lets a farmer create unlimited sector IDs per unit, breaking the 65 TiB cap.
3. **Key slots per sector under the unit root** (position `sector_index * 4 + chain kind`, replot the sector at a new
   history size after a win). Keeps the cap, stateless farmer. Rejected: seal 554 bytes, a whole sector replot for every
   win, replotted sectors keep landing at new history sizes and create new units (more shards to follow, against what
   `select_history_size` tries to do), and a key reuse path through the proving-error replot (`farming.rs` resets
   sector metadata to history size 0, and `select_history_size` can then return the original history size).
4. **Seal keys inside the shard value leaves**, so the signature also reveals the shard value. Rejected: all wins of a
   unit within one rotation share one leaf. A full 65 TiB unit wins about 23 blocks per hour at 1 PiB per leaf shard
   (estimate), which would need about 64 keys per leaf (96 more bytes of path and 2^24 key generations per unit with
   2^18 shard values).
5. **Shard derivation without `shard_commitments_root`**. Rejected: breaks the cap, see [Unit cap](#unit-cap).
6. **8-byte or 12-byte nodes**. Rejected: collision grinding, see [Hash sizes and grinding](#hash-sizes-and-grinding).
7. **2^20 random-index leaves with 16-byte nodes** (fix of the current structure, 336-byte proof). Rejected in favor of
   chains revealed in rotation order: smaller proof, positions never repeat within 2^18 rotations.
8. **Different tree/chain splits** for the shard values. For 2^16 values: 8 levels and chains of 2^8 (144 bytes, up to
   18 µs), 6 levels and 2^10 (112 bytes, up to 69 µs), 4 levels and 2^12 (80 bytes, up to 280 µs), a single chain
   (16 bytes, up to 4.5 ms). Every 4x longer chain saves 32 bytes for 4x more hashing. Chosen: 8 levels and chains of
   2^10 for 2^18 values (144 bytes, up to 69 µs), close to the cost of verifying the seal itself.
9. **Per-unit offset in the chain position**. Rejected: costs would differ between farmers for no privacy benefit.
10. **Farmer-chosen depth of the seal keys tree** (depth byte in the seal). Rejected: a fixed-size seal fits the
    fixed-size data structures, and 2^18 keys are enough for expected unit sizes.
11. **2^16 seal keys** (525 bytes). Rejected for 2^18: 32 more bytes make typical units outlive their keys, avoiding a
    whole-unit replot.
12. **Smaller signatures**: W256 with one zero digit (250 bytes) or W128 with one zero digit (282 bytes) take about
    90 ms of worst-case signing single-threaded, above the 50 ms budget.
13. **Explicit key commitment in `Solution`** (16 more bytes, `Solution` verifiable without the seal). Rejected: it can
    be derived from the seal, and fields that can be derived are removed rather than validated.
14. **One seal per solution and chain** enforced by the farmer. Rejected: the farmer doesn't see the solution or the
    chain, and a fresh key per distinct pre-seal hash is always safe.

## Implementation plan

Each step is a separate, reviewable change:

1. 16-byte Merkle tree hashers (`ab-merkle-tree` hashers with 16-byte nodes, protocol keys in
   `ab_core_primitives::trees` derived per `(public_key_hash, history_size)`).
2. Shard values as chains: replace `SolutionShardCommitment` with the shard value and its path, derive positions from
   the rotation index, add the shard value and keep the root in shard derivation, recompute the root instead of sending
   it, add the rotation index to slot notifications, derive the farmer's seeds with domain separation and a unit nonce.
   In this step `shard_commitments_root` is just `shard_values_root`.
3. Consensus WOTS+C hasher (BLAKE3, domain separation per use, randomizers derived from the secret seed, public seed a
   function of `(public_key_hash, history_size)`, key index as key address, 9-byte randomizer), shared by farmer and
   node.
4. Seal keys tree per unit, `shard_commitments_root = keyed_hash(shard_values_root || seal_keys_root)`, the WOTS+C seal
   type replacing ed25519, verification recovering `seal_keys_root` before `SectorId` and passing the root to all
   `Solution` verification entry points, removal of `check_seal`'s public key hash comparison and of the header-only
   seal check, updated size constants, size limits, genesis and test fixtures.
5. Farmer sealing: key generation per unit, counter reserved in batches under the farm lock, `BlockSealInfo`
   identifying the unit, cached signatures for repeated pre-seal hashes, moving sectors of units close to exhaustion.
6. Remove ed25519 from consensus: the identity becomes a secret seed, the public key hash is derived from it. ed25519
   stays where libp2p uses it for networking.

## Open questions

Decisions to make, with the current recommendation:

- **Size of `shard_commitments_root`.** 32 bytes (recommended: never sent, removes collisions on the combining hash,
  one extra compression in shard derivation) or 16 bytes (single-block shard derivation).
- **Position tweaks vs composability.** Outsiders do gain from a second preimage in the seal keys tree (solution theft),
  but binding the key index to the WOTS+C key address already keeps that at about 2^128 without position tweaks.
  Position tweaks would only stop a farmer from replanting one collision at other positions of the same tree, and would
  break the composability that `ab-merkle-tree` relies on (a tree of trees is the same as a larger tree). Recommended:
  no position tweaks, per-unit and per-structure keys only.
- **Increasing key indices as a consensus rule** to limit the damage of a reused key (needs per-unit chain state, which
  doesn't exist yet). Recommended: farmer-side protection only for now, revisit with chain state.
- **Key exhaustion on small networks** (2^18 keys can run out in days when one unit dominates). Recommended: accept for
  dev networks and early testnets.
- **Units older than one cycle of shard values** (2^18 rotations, about 30 years): accept that their assignment becomes
  predictable, or have farmers replot them. Recommended: accept.
- **What a forger gains** given where rewards go, and **why switch now** rather than later, for the blog post.
- **What the public key hash is derived from** once ed25519 is gone (for example a domain-separated hash of a value
  derived from the identity secret).
- **Exact key derivation contexts** for shard value chain seeds, seal keys, the WOTS+C public seed and tree keys.
- **Rotation index of intermediate and leaf shard blocks.** Their headers reference a beacon chain block
  (`BlockHeaderBeaconChainInfo {number, root}`). The rotation index has to be consensus-determined from a single beacon
  chain block number, not a reference the producer can choose near a boundary, and identical for all chains that one
  solution seals (the `Solution` holds one shard value). A solution computed for one rotation becomes invalid if its
  block lands on the other side of a boundary, as today.
- **RPC between farmer and node**: the replacement of `FarmerShardMembershipInfo`, the rotation index in slot
  notifications, `BlockSealInfo` identifying the unit.
- **Batched verification** of shard value chains and seals across blocks with SIMD.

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
- Code: `crates/shared/ab-wots`, `crates/shared/ab-core-primitives/src/{block/header.rs, solutions.rs, sectors.rs,
  shard.rs}`, `crates/farmer/ab-farmer-components/src/shard_commitment.rs`,
  `crates/farmer/ab-farmer/src/single_disk_farm/{identity.rs, block_sealing.rs, plotting.rs, farming.rs}`,
  `crates/node/ab-client-consensus-common/src/consensus_parameters.rs`,
  `crates/node/ab-client-block-verification/src/beacon_chain.rs`, `crates/node/ab-node/src/cli/run/chain_spec.rs`.
- SPHINCS+C: Kudinov, Hülsing, Ronen, Yogev, "SPHINCS+C: Compressing SPHINCS+ With (Almost) No Cost", IACR ePrint
  2022/778.
- FIPS 205 (SLH-DSA), which specifies WOTS+ as used in SPHINCS+.
