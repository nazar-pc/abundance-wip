# How the block rate follows plotted space that keeps changing, for retarget rules:
#   today:    next = current range * slots of the last interval / expected
#   proposed: next = range of the interval before the last one * its slots / expected
#   naive:    next = current range * slots of the interval before the last one / expected
# Space is a function of time in slots, 1 on average. Block propagation delay wastes wins: the chain
# grows at rate w / (1 + DELAY * w), where w is the rate of wins. noise=False uses expected times.
import math, random, statistics as st
R,P,DELAY=200,12,2
CHUNK=20
def rule(kind,ranges,slots):
    if kind=='today': b,s=ranges[-1],slots[-1]
    elif len(ranges)<2: return ranges[-1]
    elif kind=='proposed': b,s=ranges[-2],slots[-2]
    else: b,s=ranges[-1],slots[-2]
    return b*min(4,max(.25,s/(R*P)))
def run(kind,space,n,noise=False,seed=0):
    rnd=random.Random(seed); t=0; ranges=[1/(1-DELAY/P)]; slots=[]; out=[]
    for k in range(n):
        start=t
        for _ in range(R//CHUNK):
            w=space(t,k,ranges)/P*ranges[-1]; w=min(w,1)
            t+=(rnd.gammavariate(CHUNK,1/w) if noise else CHUNK/w)+CHUNK*DELAY
        slots.append(t-start); out.append((start,t,ranges[-1])); ranges.append(rule(kind,ranges,slots))
    return out
def times(o): return [(e-s)/R for s,e,_ in o]
K=('today','proposed','naive')
print('1. Constant space, only chance: std of the average block time of an interval')
for k in K: print(f'   {k:9}{st.pstdev(times(run(k,lambda t,i,r:1,4000,True))[100:]):6.2f}')
print('2. Space swings between 0.7 and 1 as a sine, no chance: block time min..max for periods in hours')
IV=R*P
for h in (1,2,3,4,5,6,8,12,24,72):
    row=[]
    for k in K:
        x=times(run(k,lambda t,i,r:.85+.15*math.sin(2*math.pi*t/(h*3600)),600))[200:]; row.append(f'{k} {min(x):5.1f}..{max(x):5.1f}')
    print(f'   {h:3} h  '+'   '.join(row))
print('3. Space follows a random walk (log), std per 40 minutes 5% / 20%, with chance: std of block time, 1% and 99% quantile')
def walk(sd,seed):
    rnd=random.Random(seed); v=[0.0]
    def f(t,i,r):
        j=int(t/300)
        while len(v)<=j: v.append(max(-3,min(3,v[-1]+rnd.gauss(0,sd/math.sqrt(8)))))
        return math.exp(v[j])
    return f
for sd in (.05,.2):
    for k in K:
        x=sorted(times(run(k,walk(sd,1),4000,True,2))[100:]); print(f'   {sd:4}  {k:9} std {st.pstdev(x):6.2f}  {x[len(x)//100]:6.1f} .. {x[-len(x)//100]:6.1f}')
print('4. Attacker with 30% of space switches farms on and off every m intervals: block time min..max, its share of blocks,')
print('   and its blocks per slot compared to farming all the time')
for m in (1,2,3,4):
    for k in K[:2]:
        o=run(k,lambda t,i,r:1.0 if (i//m)%2==0 else .7,400)[100:]
        on=[(j//m)%2==0 for j in range(100,400)]; b=sum(.3 for x in on if x); T=(o[-1][1]-o[0][0])/(R*P)
        x=times(o); print(f'   m={m} {k:9}{min(x):5.1f}..{max(x):5.1f}  share {b/len(on):.2f}  blocks per slot {b/T/.3:.2f}')
print('5. Attacker chooses on or off at each interval, whatever moves the block time further from the target: min..max')
for k in K[:2]:
    def f(t,i,r,s={}):
        if i not in s: s[i]=1.0 if r[-1]>(1/(1-DELAY/P)/.85) else .7
        return s[i]
    x=times(run(k,lambda t,i,r,s={}:f(t,i,r,s),600))[200:]; print(f'   {k:9}{min(x):5.1f}..{max(x):5.1f}')
print('6. Space drops for good, no chance: hours until intervals are within 10% of the target')
for left in (.5,.1,.01):
    row=[]
    for k in K[:2]:
        o=run(k,lambda t,i,r:1 if i<10 else left,60); s=o[10][0]; bad=[e for (b,e,_),x in zip(o,times(o)) if abs(x/P-1)>.1]; row.append(f'{k} {(max(bad)-s)/3600:6.1f}')
    print(f'   {left:4} left  '+'   '.join(row))
