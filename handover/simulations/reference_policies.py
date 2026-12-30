# What a shard producer gains from references closer to the best beacon chain block, see "References to the beacon
# chain" in ../sharding.md. Arguments: attacker share, network delay in slots, blocks below the best block that the
# attacker references.
# One shard on top of a beacon chain (BC). An attacker with a share of the space of both does selfish mining on the BC and
# extends the best shard block right away on the shard, referencing `depth` blocks below the best BC block.
# Honest farms reference 2 below the newest BC block, or the reference of the parent shard block if that is newer.
import random, math, sys, collections, bisect
P=1/12; A=4
def run(slots, delay, alpha, depth, seed):
    rnd=random.Random(seed); lam=-math.log(1-P)/(1-P*delay)
    par=[-1];num=[0];slot=[0];published={0};ev=collections.defaultdict(list)
    besth=0;tips=[(0,0)];priv=0
    # shard blocks: parent, height, slot, reference, first seen by honest farms, is honest
    sh=[(-1,0,0,0,0,True)]; pending=collections.defaultdict(list); known=[0]
    def see(b,t):
        nonlocal besth,tips
        if num[b]>besth: besth=num[b];tips=[(t,b)]
        elif num[b]==besth and all(x[1]!=b for x in tips): tips.append((t,b))
    def pick():
        t0=min(t for t,_ in tips); return rnd.choice([b for t,b in tips if t==t0])
    def pois(l):
        k=0;p=math.exp(-l);s=p;u=rnd.random()
        while u>s: k+=1;p*=l/k;s+=p
        return k
    def publish(upto,t):
        b=priv;l=[]
        while b not in published:
            if num[b]<=upto:l.append(b)
            b=par[b]
        for b in reversed(l): published.add(b);see(b,t)
    def on_chain(r,tip):
        while num[tip]>num[r]: tip=par[tip]
        return tip==r
    def best_shard(tip,extra=()):
        best=None
        for i in known[-60:]+list(extra):
            b=sh[i]
            if (best is None or (b[1],-b[4])>(sh[best][1],-sh[best][4])) and on_chain(b[3],tip): best=i
        return best
    late=[]
    for S in range(1,slots):
        t=S+A
        for b in ev.pop(t,()): see(b,t)
        for i in pending.pop(t,()): known.append(i)
        if alpha:
            if num[priv]<besth: priv=pick()
            elif priv not in published:
                b=priv
                while b not in published:b=par[b]
                if num[b]<besth: publish(num[priv] if num[priv]-besth<=1 else besth,t)
        new=[]
        for _ in range(pois(lam*(1-alpha))):
            tip=pick()
            if slot[tip]>=S: continue
            par.append(tip);num.append(num[tip]+1);slot.append(S);b=len(par)-1;published.add(b);ev[t+delay].append(b)
        if alpha:
            for _ in range(min(1,pois(lam*alpha))):
                if slot[priv]>=S: continue
                par.append(priv);num.append(num[priv]+1);slot.append(S);priv=len(par)-1
        for honest,rate in ((True,lam*(1-alpha)),(False,lam*alpha)):
            for _ in range(pois(rate) if rate else 0):
                tip=pick()
                while slot[tip]>=S: tip=par[tip]
                p=best_shard(tip)
                if p is None or sh[p][2]>=S: continue
                r=tip
                for _ in range(2 if honest else depth):
                    if par[r]>=0:r=par[r]
                if num[r]<num[sh[p][3]]: r=sh[p][3]
                sh.append((p,sh[p][1]+1,S,r,t+(delay if honest else 0),honest))
                if honest: pending[t+delay].append(len(sh)-1)
                else: known.append(len(sh)-1)
    b=pick();chain=[]
    while b>=0:chain.append(b);b=par[b]
    on=set(chain);chain.reverse();cs=[slot[b] for b in chain]
    i=best_shard(chain[-1]);main=set()
    while i>=0:main.add(i);i=sh[i][0]
    lim=slots-2000
    hon=[i for i,b in enumerate(sh) if b[5] and 0<b[2]<lim]; att=[i for i,b in enumerate(sh) if not b[5] and b[2]<lim]
    bad=sum(sh[i][3] not in on for i in hon)/len(hon)
    lost=sum(i not in main for i in hon)/len(hon)
    share=sum(i in main for i in att)/max(1,sum(i in main for i in hon+att))
    few=0;many=0
    for i in hon:
        if sh[i][3] in on:
            c=num[chain[bisect.bisect_left(cs,sh[i][2])-1]]-num[sh[i][3]]
            few+=c<2;many+=c>6
    return bad,lost,share,few/len(hon),many/len(hon)
if __name__=='__main__':
    alpha,delay,depth=float(sys.argv[1]),int(sys.argv[2]),int(sys.argv[3]); rs=[run(150000,delay,alpha,depth,s) for s in range(4)]
    m=[sum(x)/len(rs) for x in zip(*rs)]
    print(f'attacker={alpha} delay={delay} attacker depth={depth}: honest shard blocks: bad reference {m[0]*100:.2f}% lost in total {m[1]*100:.2f}%  attacker share of shard {m[2]*100:.2f}%  fewer than 2 newer {m[3]*100:.3f}%  more than 6 newer {m[4]*100:.2f}%   per seed share {[round(r[2]*100,2) for r in rs]}')
