# Honest network of nodes with equal space, where every block takes a random time to reach each other node (uniform between
# 0 and twice the mean delay). Counts injection blocks that are replaced after their entropy took effect, and by one at
# another slot, then references of shard blocks at depths 0 to 3 that are replaced. Arguments: mean delay, seed.
import random,sys,math,heapq,collections
mean,seed=float(sys.argv[1]),int(sys.argv[2]); N=24; SL=200000; A=4; D=15; P=1/12
rnd=random.Random(seed); lam=-math.log(1-P)/(1-P*mean)
par=[-1];num=[0];slot=[0]; tip=[0]*N; q=[]
smp=[];ref=[]
def upd(n,b):
    if num[b]>num[tip[n]]: tip[n]=b
for t in range(D+1,SL):
    while q and q[0][0]<=t:
        _,n,b=heapq.heappop(q); upd(n,b)
    # entropy of the block with slot t - D on the best chain of a node takes effect
    n=rnd.randrange(N); b=tip[n]
    while slot[b]>t-D: b=par[b]
    if slot[b]==t-D and b: smp.append(b)
    s=t-A
    if s<1: continue
    if t%3==0:
        b=tip[n]
        while slot[b]>=s: b=par[b]
        r=[]
        for _ in range(4): r.append(b); b=par[b] if par[b]>=0 else b
        ref.append(r)
    k=0;p=math.exp(-lam);u=rnd.random();c=p
    while u>c: k+=1;p*=lam/k;c+=p
    new=[]
    for _ in range(k):
        n=rnd.randrange(N)
        if slot[tip[n]]>=s: continue
        par.append(tip[n]);num.append(num[tip[n]]+1);slot.append(s);new.append((n,len(par)-1))
    for n,b in new:
        upd(n,b)
        for m in range(N):
            if m!=n: heapq.heappush(q,(t+rnd.random()*2*mean,m,b))
b=max(range(len(par)),key=lambda i:num[i]);ch=[]
while b>=0: ch.append(b);b=par[b]
ch.reverse();on=set(ch);smp=[b for b in smp if num[b]<len(ch)-50]
rep=sum(ch[num[b]]!=b for b in smp);oth=sum(slot[ch[num[b]]]!=slot[b] for b in smp)
print(mean,len(smp),rep,oth,len(ref),*[sum(r[i] not in on for r in ref[:-300]) for i in range(4)])
