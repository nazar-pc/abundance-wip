# How often does a shard ignore a valid fork that is longer than what is left of its best chain?
# One beacon chain and one shard, a block every 12 slots each, 10 honest nodes with a random delay for each block and node
# (exponential, average DELAY seconds). Each node follows the longest chain it saw first and imports shard blocks like
# `IntermediateShardBlockImport`. An attacker with ALPHA of the space does selfish mining on the beacon chain.
import heapq, random, sys
ALPHA, DELAY, SLOTS, SEED = float(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
N = 10; P = 1 / 12; r = random.Random(SEED)
# beacon and shard blocks: parent, height, slot; shard blocks also: reference
bp, bh, bs = [-1], [0], [0]; sp, sh, ss, sr = [-1], [0], [0], [0]
barr = [[0.0] * N]; sarr = [[0.0] * N]
bbest = [0] * N; sbest = [0] * N; db = [{0} for _ in range(N)]; kids = [[0] for _ in range(N)]; pending = [[] for _ in range(N)]
ev = []; n = 0
stat = dict(shard_blocks=0, went_back=0, ignored=0, flipflop=0)
was_invalid = [dict() for _ in range(N)]; since = [None] * N; stat['seconds'] = 0; now = 0

def valid(s, tip):
    """A shard block on its own"""
    ref = sr[s]
    if s == 0: return True
    if sr_h(ref) < sr_h(sr[sp[s]]): return False
    while bs[tip] >= ss[s]: tip = bp[tip]
    d = 0
    while bh[tip] > bh[ref]:
        tip = bp[tip]; d += 1
        if d > 8: return False
    return tip == ref and d >= 2
def sr_h(b): return bh[b]
def chain_valid(s, tip, limit=12):
    for _ in range(limit):
        if s <= 0: return True
        if not valid(s, tip): return False
        s = sp[s]
    return True
def on_chain(a, tip):
    while sh[tip] > sh[a]: tip = sp[tip]
    return tip == a
def imp(i, s):
    """Import a shard block, returns whether it was possible"""
    if sp[s] not in db[i] or not valid(s, bbest[i]): return False
    a = sp[s]
    while not on_chain(a, sbest[i]):
        if not valid(a, bbest[i]): return False
        a = sp[a]
    db[i].add(s); kids[i].append(s)
    if len(kids[i]) > 40: del kids[i][:10]
    if sh[s] > sh[sbest[i]]:
        sbest[i] = s
        if since[i] is not None: stat['seconds'] += now - since[i]; since[i] = None
    return True
def retry(i):
    again = True
    while again:
        again = False
        for s in list(pending[i]):
            if sh[s] < sh[sbest[i]] - 20: pending[i].remove(s)
            elif imp(i, s): pending[i].remove(s); again = True
def new_best_beacon(i, b):
    bbest[i] = b
    # blocks at or below the slot where the change starts are not affected, checking the last 12 is sufficient
    s = sbest[i]; last = None
    for _ in range(12):
        if s <= 0: break
        if not valid(s, b): last = sp[s]; was_invalid[i][s] = True
        s = sp[s]
    if last is not None:
        stat['went_back'] += 1; sbest[i] = last
    # a known fork that is valid and longer?
    cand = [s for s in kids[i] if sh[s] > sh[sbest[i]] and chain_valid(s, b)]
    if not cand and since[i] is not None: stat['seconds'] += now - since[i]; since[i] = None
    if cand and since[i] is None:
        since[i] = now; stat['ignored'] += 1
        s = max(cand, key=lambda s: sh[s]); f = False
        for _ in range(12):
            if s in was_invalid[i]: f = True
            s = sp[s]
            if s <= 0: break
        stat['flipflop'] += f
    retry(i)
def send(kind, b, t, sender):
    global n
    arr, par = (barr, bp) if kind == 0 else (sarr, sp)
    a = [0.0] * N
    for j in range(N):
        d = 0 if j == sender else r.expovariate(1 / DELAY)
        a[j] = max(t + d, arr[par[b]][j]) + 1e-9
        heapq.heappush(ev, (a[j], n, kind, b, j)); n += 1
    arr[b] = a
def run_until(t):
    global now
    while ev and ev[0][0] <= t:
        now, _, kind, b, i = heapq.heappop(ev)
        if kind == 0:
            if bh[b] > bh[bbest[i]]: new_best_beacon(i, b)
        elif not imp(i, b): pending[i].append(b)
def add_beacon(par, t):
    bp.append(par); bh.append(bh[par] + 1); bs.append(t); barr.append(None); return len(bp) - 1
priv = []; base = 0; pub = 0; npub = 0
def honest_found(b, t):
    """The attacker reacts to a public block"""
    global priv, base, pub, npub
    if bh[b] <= bh[pub]: return
    pub = b; top = priv[-1] if priv else base
    lead = bh[top] - bh[b]
    if lead < 0: priv = []; base = b; npub = 0
    else:
        upto = len(priv) if lead <= 1 else bh[b] - bh[base]
        for x in priv[npub:upto]: send(0, x, t, -1)
        npub = max(npub, upto)
        if lead == 1: base = top; pub = top; priv = []; npub = 0
for t in range(1, SLOTS):
    run_until(t)
    if ALPHA and r.random() < P * ALPHA:
        x = add_beacon(priv[-1] if priv else base, t); priv.append(x)
        # won a race after a tie
        if npub == len(priv) - 1 and npub > 0: send(0, x, t, -1); base = pub = x; priv = []; npub = 0
    for i in range(N):
        if r.random() < P * (1 - ALPHA) / N and bs[bbest[i]] < t:
            b = add_beacon(bbest[i], t); send(0, b, t, i); new_best_beacon(i, b); honest_found(b, t)
        if r.random() < P / N and ss[sbest[i]] < t:
            tip = bbest[i]
            while bs[tip] >= t: tip = bp[tip]
            k = 3
            while k and tip: tip = bp[tip]; k -= 1
            p = sbest[i]
            if k == 0:
                if bh[tip] < bh[sr[p]]: tip = sr[p]
                sp.append(p); sh.append(sh[p] + 1); ss.append(t); sr.append(tip); sarr.append(None); s = len(sp) - 1
                if valid(s, bbest[i]): stat['shard_blocks'] += 1; send(1, s, t, i); imp(i, s)
                else: sp.pop(); sh.pop(); ss.pop(); sr.pop(); sarr.pop()
days = SLOTS / 86400 * N
print(f"attacker {ALPHA:.0%} delay {DELAY}s, {days:.0f} node-days: went back {stat['went_back']} ({stat['went_back']/days:.2f}/day), "
      f"ignored a longer valid fork {stat['ignored']} ({stat['ignored']/days:.3f}/day), of these valid again {stat['flipflop']}, {stat['seconds']/max(1,stat['ignored']):.0f} s on average, chain {max(sh)} of {stat['shard_blocks']}", flush=True)
