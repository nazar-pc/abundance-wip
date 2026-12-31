# Retarget sources shifted by the confirmation depth: does the block rate stay stable?
# Block intervals are geometric with probability space/ (12 * range), range 1 is right for space 1.
# current: next = range * slots(n-R..n) / expected
# shifted, current range: next = range * slots(n-D-R..n-D) / expected
# shifted, measured range: next = range of the measured interval * its slots / expected, the last
#   whole retarget interval that ends at or below n-D
import random, statistics as st, sys
R,P=180,12
def run(kind,D,seed,intervals=60,step=20,change=2.0):
    rnd=random.Random(seed); slots=[0]; rng=[1.0]; r=1.0; times=[]
    for n in range(1,intervals*R+1):
        space=change if n>step*R else 1.0
        p=min(1,1/P*space*r); 
        import math
        slots.append(slots[-1]+1+int(math.log(1-rnd.random())/math.log(1-p)) if p<1 else slots[-1]+1); rng.append(r)
        if n%R==0:
            times.append((slots[n]-slots[n-R])/R)
            if kind=='current': base,e=r,n
            elif kind=='naive': base,e=r,n-D
            else: e=(n-D)//R*R; base=rng[e] if e>0 else r
            if e-R>=0:
                f=(slots[e]-slots[e-R])/(R*P); r=base*min(4,max(.25,f))
    return times
for D in (20,200):
    print(f'confirmation depth {D}: average slots per block in each retarget interval (target {P}), space doubles after interval 20')
    for kind in ('current','naive','measured'):
        runs=[run(kind,D,s) for s in range(60)]
        avg=[st.mean(x[i] for x in runs) for i in range(60)]
        calm=[x[i] for x in runs for i in range(8,20)]; late=[x[i] for x in runs for i in range(40,60)]
        print(f'  {kind:9}',' '.join(f'{a:5.1f}' for a in avg[18:32]),f'| std before {st.pstdev(calm):5.1f}, long after {st.pstdev(late):7.1f}')
