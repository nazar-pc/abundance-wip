# How often an injection block is replaced after its entropy took effect, for different values of
# `entropy_injection_delay`. Arguments: attacker share, network delay in slots.
import random, math, sys, collections
P=1/12; A=4  # slot probability, authoring delay
def run(slots, delay, alpha, seed, fixed=(0,4,8,11,16,24), lags=(0,1,2,3), dlags=((11,1),(3,1),(3,2))):
    rnd=random.Random(seed)
    # honest win rate compensates for blocks wasted by delay, like the retarget does (book formula)
    lam=-math.log(1-P)
    lam_total=lam/(1-P*delay)
    par=[-1]; num=[0]; slot=[0]
    # visible: events (time -> list of blocks)
    ev=collections.defaultdict(list)
    besth=0; tips=[(0,0)]  # (first seen, block) at best height
    priv=0; pub_priv=0   # attacker tip and highest height of its chain that is published
    forkbase=0
    samples=[]  # (S, {rule: R})
    published={0}
    def see(b,t):
        nonlocal besth,tips
        if num[b]>besth: besth=num[b]; tips=[(t,b)]
        elif num[b]==besth and all(x[1]!=b for x in tips): tips.append((t,b))
    def pick():
        t0=min(t for t,_ in tips)
        return rnd.choice([b for t,b in tips if t==t0])
    def pois(l):
        k=0;p=math.exp(-l);s=p;u=rnd.random()
        while u>s: k+=1;p*=l/k;s+=p
        return k
    def publish(upto,t):
        b=priv; l=[]
        while b not in published and b>0:
            if num[b]<=upto: l.append(b)
            b=par[b]
        for b in reversed(l):
            published.add(b); see(b,t)
    for S in range(1,slots):
        t=S+A
        for b in ev.pop(t,()): see(b,t)
        if alpha:
            if num[priv]<besth:
                priv=pick()
            elif besth and num[priv]-besth<=1 and priv not in published:
                # race or one ahead of the public chain, publish all if honest farms found a block since the fork
                b=priv
                while b not in published: b=par[b]
                if num[b]<besth: publish(num[priv],t)
            elif num[priv]>besth: 
                b=priv
                while b not in published: b=par[b]
                if num[b]<besth: publish(besth,t)
        # shard block at S by an honest farm
        if S%3==0:
            tip=pick(); r={}
            anc=[tip]
            while len(anc)<40 and par[anc[-1]]>=0: anc.append(par[anc[-1]])
            below=[b for b in anc if slot[b]<S]
            for L in lags: r['lag',L]=below[min(L,len(below)-1)]
            for D in fixed: r['slots',D]=next((b for b in anc if slot[b]<=S-max(D,1)),0)
            for D,L in dlags:
                c=[b for b in anc if slot[b]<=S-D]; r['both',D,L]=c[min(L,len(c)-1)] if c else 0
            samples.append((S,r))
        new=[]
        for _ in range(pois(lam_total*(1-alpha))):
            tip=pick()
            if slot[tip]>=S: continue
            par.append(tip);num.append(num[tip]+1);slot.append(S);b=len(par)-1
            published.add(b); ev[t+delay].append(b) if delay else new.append(b)
        for b in new: see(b,t)
        if alpha:
            for _ in range(min(1,pois(lam_total*alpha))):
                if slot[priv]>=S: continue
                par.append(priv);num.append(num[priv]+1);slot.append(S);priv=len(par)-1
    b=pick(); chain=[]
    while b>=0: chain.append(b); b=par[b]
    chain.reverse(); on=set(chain); cs=[slot[b] for b in chain]
    import bisect
    # delay D of an injection: when entropy of block I at slot x takes effect at slot x + D, is I still replaced later,
    # and how long do shards wait until I is 2 deep at slot x + D - 4
    out=collections.Counter(); n=0
    for S,r in samples:
        if S>slots-3000: break
        n+=1
        for D in DS: out['re',D]+=r['slots',D-4] not in on
    m=0
    for i in range(10,len(cs)-300):
        m+=1
        for D in DS:
            w=max(0,cs[i+2]-(cs[i]+D-4)+1); out['w',D]+=w; out['p',D]+=w>0
    return n,m,out
DS=(15,30,45,60,90,120)
alpha,delay=float(sys.argv[1]),int(sys.argv[2]); R=[]
import functools
for seed in range(4): R.append(run(600000,delay,alpha,seed+1,fixed=tuple(D-4 for D in DS),lags=(0,),dlags=()))
print(f'alpha={alpha} delay={delay}')
for D in DS:
    n=sum(r[0] for r in R);m=sum(r[1] for r in R);g=lambda k:sum(r[2][k,D] for r in R)
    print(f'  D={D}: injection block replaced after entropy took effect {g("re")/n*100:.3f}%  shards wait at {g("p")/m*100:.2f}% of injections, {g("w")/m/1200*100:.3f}% of time')
