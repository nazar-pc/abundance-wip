# Like reference_distance.py, for producers that reference another depth than the lowest allowed one. RULES are the depth
# that producers reference, the lowest and the highest allowed depth.
# References of shard blocks to the beacon chain, the source of the numbers in "Beacon chain forks and shards" in Security.md
# of the book. 24 honest nodes with equal space, every block takes a random time to reach each other node (uniform between 0
# and twice the mean delay). An attacker, if any, knows all blocks at once, its blocks reach everyone without delay, and it
# does selfish mining. Arguments: attacker share, mean delay in seconds, seed.
import random,sys,math,heapq,bisect
alpha,mean,seed=float(sys.argv[1]),float(sys.argv[2]),int(sys.argv[3]); N=24; SL=300000; A=4; P=1/12
rnd=random.Random(seed); lam=-math.log(1-P)/(1-P*mean)
par=[-1];num=[0];slot=[0];tip=[0]*N;q=[];ref=[]
pub=0; published={0}; priv=0  # highest published block, attacker's tip
def upd(n,b):
    if num[b]>num[tip[n]]: tip[n]=b
def wins(l):
    k=0;p=math.exp(-l);u=rnd.random();c=p
    while u>c: k+=1;p*=l/k;c+=p
    return k
for t in range(A+1,SL):
    s=t-A
    while q and q[0][0]<=t:
        _,n,b=heapq.heappop(q); upd(n,b)
    if alpha:
        h=num[pub]
        if num[priv]<h: priv=pub
        elif priv not in published:
            b=priv;own=[]
            while b not in published: own.append(b);b=par[b]
            if num[b]<h:
                upto=num[priv] if num[priv]-h<=1 else h
                for b in reversed(own):
                    if num[b]<=upto:
                        published.add(b)
                        if num[b]>num[pub]: pub=b
                        for n in range(N): upd(n,b)
    if t%3==0:
        b=tip[rnd.randrange(N)]
        while slot[b]>=s: b=par[b]
        r=[]
        for _ in range(5): r.append(b); b=par[b] if par[b]>=0 else b
        ref.append((s,r))
    new=[]
    for _ in range(wins(lam*(1-alpha))):
        n=rnd.randrange(N)
        if slot[tip[n]]>=s: continue
        par.append(tip[n]);num.append(num[tip[n]]+1);slot.append(s);new.append((n,len(par)-1))
    for n,b in new:
        upd(n,b); published.add(b)
        if num[b]>num[pub]: pub=b
        for m in range(N):
            if m!=n: heapq.heappush(q,(t+rnd.random()*2*mean,m,b))
    if alpha and wins(lam*alpha) and slot[priv]<s:
        par.append(priv);num.append(num[priv]+1);slot.append(s);priv=len(par)-1
b=pub;ch=[]
while b>=0: ch.append(b);b=par[b]
ch.reverse();on=set(ch);cs=[slot[b] for b in ch]
RULES=((2,2,6),(3,2,6),(3,2,7),(3,2,8))
c=[0]*(4*len(RULES));n=0
for s,r in ref:
    if s>SL-3000 or s<200: continue
    n+=1
    for i,(at,lo,hi) in enumerate(RULES):
        if r[at] not in on: c[4*i]+=1; continue
        d=bisect.bisect_left(cs,s)-1-num[r[at]]
        c[4*i+1]+=d<lo; c[4*i+2]+=d>hi
        c[4*i+3]+=s-slot[r[at]]
print(alpha,mean,n,*c)
