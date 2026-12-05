import unicodedata, sys
def ranges(pred):
    out=[]; start=None
    for cp in range(0x110000):
        c=chr(cp)
        if pred(c):
            if start is None: start=cp
        elif start is not None:
            out.append((start,cp-1)); start=None
    if start is not None: out.append((start,0x10FFFF))
    return out
wide=ranges(lambda c: unicodedata.east_asian_width(c) in 'WF')
comb=ranges(lambda c: unicodedata.combining(c)!=0)
def emit(name, rs):
    print(f"pub(crate) const {name}: &[(u32, u32)] = &[")
    for i in range(0,len(rs),4):
        print("    " + " ".join(f"(0x{a:X}, 0x{b:X})," for a,b in rs[i:i+4]))
    print("];")
print(f"// Generated from Python {sys.version.split()[0]} unicodedata (Unicode {unicodedata.unidata_version}).")
emit("WIDE", wide); print(); emit("COMBINING", comb)
print(len(wide), len(comb), file=sys.stderr)
