# How often does a beacon chain reorg invalidate blocks that a shard can't replace anymore, and what would it cost to rule
# that out with a limit on how fast a shard can be compared to the beacon chain?
#
# Reorgs: one private fork per block like in Security.md, 30% attacker, 2 s of delay. The attacker's speed is set such that
# depth 157 is reached once in 1000 years, which is what the full model with many forks gives.
# Shards: both chains find blocks at the same average rate, so the number of beacon chain blocks during S shard blocks has
# a negative binomial distribution with mean S and variance 2 S.
from math import lgamma, log, exp
BLOCKS_PER_YEAR = 86400 * 365 / 12
def nb_cdf(k, s):
    """P(at most k beacon chain blocks during s shard blocks)"""
    return sum(exp(lgamma(s + i) - lgamma(s) - lgamma(i + 1) - (s + i) * log(2)) for i in range(int(k) + 1)) if k >= 0 else 0
def fork(k, q):
    """P(the attacker finds k blocks before the chain does), q is its share of all blocks found"""
    return sum(exp(lgamma(k + i) - lgamma(k) - lgamma(i + 1) + k * log(q) + i * log(1 - q)) for i in range(k))
def per_year(k, q): return fork(k, q) * BLOCKS_PER_YEAR * 2 / 6
lo, hi = 0.3, 0.49
for _ in range(40):
    mid = (lo + hi) / 2
    if per_year(157, mid) > 1e-3: hi = mid
    else: lo = mid
q = lo
print(f"share of the attacker including network delay and many forks {q:.3f}; reorgs a year: " + ", ".join(f"{k}: {per_year(k, q):.1e}" for k in (100, 130, 157, 199)))
MARGIN = 3 # the referenced block is at depth 3
rate = [0] + [per_year(k, q) - per_year(k + 1, q) for k in range(1, 200)]
for S in (200, 250, 300):
    cdf = [nb_cdf(k + MARGIN, S - 2) for k in range(200)]
    print(f"shard depth {S}:", "; ".join(f"{m} shards: some shard stuck once in {1 / max(1e-300, sum(r * (1 - (1 - c) ** m) for r, c in zip(rate, cdf))):.1e} years" for m in (1, 100, 1000)))
print("\nshare of time that a shard has to wait for the beacon chain with the limit (206 beacon chain blocks during S - 1 shard blocks):")
for S in (200, 220, 240, 260, 280, 300, 320): print(f"  S = {S}: {nb_cdf(205, S - 1):.2%}", end="")
print()
