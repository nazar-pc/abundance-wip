# Two branches split L blocks before a retarget, with shares a and 1-a of the space. How far apart are weights after it,
# and how many blocks longer can a lighter branch be within 199 blocks?
import sys
R,D=int(sys.argv[1]),int(sys.argv[2])
for a in (.3,.4,.45,.49):
    best=0
    for L in range(1,D-1):
        # interval duration in units of blocks at full space
        da=(R-L)+L/a; db=(R-L)+L/(1-a)
        wa,wb=R/da,R/db   # weight of a block after the retarget, 1 before it
        after=D-1-L
        # smaller branch has n blocks after the retarget; the other is heavier with fewer blocks
        extra=after*(1-wa/wb); best=max(best,extra)
    print(f'share {a}: a lighter branch can be at most {best:.2f} blocks longer')
