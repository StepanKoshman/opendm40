#!/usr/bin/env python3
"""The fault handler of the built image (src/shim.rs default_handler,
src/fault.rs) in the Unicorn CPU emulator: no Renode, no dumps.

  pip install unicorn pyelftools       (llvm-nm, llvm-objdump in PATH)
  emu/faulttest.py firmware/target/native/thumbv7em-none-eabihf/release/opendm40

Real handler code on made exception frames: with and without the FP
registers, stack pointers outside the stack, the third crash in a row.
Checked: the record's words, the return addresses found, the reset (or the
wait for the watchdog), no second fault, `fault::take` reporting once.
"""
import bisect
import re
import struct
import subprocess
import sys

from elftools.elf.elffile import ELFFile
from unicorn import *
from unicorn.arm_const import *

E = sys.argv[1]
elf=ELFFile(open(E,'rb'))
sym={}
for l in subprocess.run(['llvm-nm','-C','-n',E],capture_output=True,text=True).stdout.splitlines():
    p=l.split(None,2); sym.setdefault(p[2],int(p[0],16))
names=sorted((v&~1,k) for k,v in sym.items() if 0x08004000<=v<0x08100000)
def nm(a):

    i=bisect.bisect_right([n[0] for n in names],a)-1; return names[i][1]
REC=0x40024F80; CR=0x40024FF0
def machine(crash):
    u=Uc(UC_ARCH_ARM,UC_MODE_THUMB|UC_MODE_MCLASS); u.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_M4)
    u.mem_map(0x08000000,0x100000); u.mem_map(0x10000000,0x10000); u.mem_map(0x20000000,0x30000); u.mem_map(0x40000000,0x80000)
    for s in elf.iter_segments():
        if s['p_type']=='PT_LOAD' and s['p_filesz'] and s['p_paddr']>=0x08000000 and s['p_paddr']<0x08100000: u.mem_write(s['p_paddr'],s.data())
    u.mem_write(0x08008000,struct.pack('<III',0x1234ABCD,1,2))
    u.mem_write(CR,struct.pack('<I',crash))
    return u
def rec(u): return struct.unpack('<26I',u.mem_read(REC,104))
def run(u,sp,exc,cnt=400000):
    res={'reset':0,'far':[]}
    def w(uc,t,a,sz,v,d):
        if a==0xE000ED0C: res['reset']=v; uc.emu_stop()
    def bad(uc,t,a,sz,v,d): res['far'].append((hex(uc.reg_read(UC_ARM_REG_PC)),hex(a))); return False
    try: u.mem_map(0xE000E000,0x1000)
    except UcError: pass
    try: u.mem_write(0xE000ED28,struct.pack('<III',0x00010000,0x40000000,0))
    except UcError: pass
    u.hook_add(UC_HOOK_MEM_WRITE,w); u.hook_add(UC_HOOK_MEM_INVALID,bad)
    u.reg_write(UC_ARM_REG_MSP,sp); u.reg_write(UC_ARM_REG_SP,sp); u.reg_write(UC_ARM_REG_LR,exc)
    a=sym['default_handler']&~1
    try: u.emu_start(a|1,0,count=cnt)
    except UcError as e: res['err']=str(e)
    res['pc']=nm(u.reg_read(UC_ARM_REG_PC)); return res
# real return addresses: after BLs inside `run` and `tick`
dis=subprocess.run(['llvm-objdump','-d','--no-show-raw-insn',E],capture_output=True,text=True).stdout
rets=[]
cur=None
for l in dis.splitlines():
    m=re.match(r'([0-9a-f]+) <(.*)>:',l)
    if m: cur=m.group(2); continue
    m=re.match(r'\s*([0-9a-f]+):\s+bl\s',l)
    if m and cur and ('3run' in cur or '4tick' in cur or '3Dmm4poll' in cur) and int(m.group(1),16)<0x08080000: rets.append(int(m.group(1),16)+4)
print('candidates',len(rets))
def frame(u,sp,pc,fp,trace):
    u.mem_write(sp,struct.pack('<8I',0xA0,0xA1,0xA2,0xA3,0xAC,rets[0]|1,pc,0x01000000))
    b=sp+(104 if fp else 32)
    junk=[0x20001235,7,0x08090003,0]
    data=[]
    for t in trace: data+=junk+[t|1]
    u.mem_write(b,struct.pack('<%dI'%len(data),*data))
ok=True
def check(n,c):
    global ok; ok&=bool(c); print(('ok   ' if c else 'FAIL ')+n)
for fp in (0,1):
    u=machine(0x43520000); sp=0x1000A000; pc=sym['<opendm40::dmm::Dmm>::poll']&~1
    frame(u,sp,pc+0x20,fp,rets[1:4])
    r=run(u,sp,0xFFFFFFE9 if fp else 0xFFFFFFF9); x=rec(u)
    check(f'fp={fp} reset at once', r['reset']==0x05FA0004)
    check('tag/new', x[0]==0x31544C46 and x[1]&1)
    check('pc '+nm(x[2]), x[2]==pc+0x20)
    check('cfsr/hfsr', x[5]==0x10000 and x[6]==0x40000000)
    check('sp/image/regs', x[8]==sp and x[10]==0x1234ABCD and x[11:16]==(0xA0,0xA1,0xA2,0xA3,0xAC))
    check('trace '+str([nm(v)[:40] for v in x[16:20]]), list(x[16:19])==rets[1:4])
    check('nothing beyond the record', x[25]==0 and struct.unpack('<I',u.mem_read(CR,4))[0]==0x43520000)
    # next boot: take() once, then not again
    def call(name,r0=0):
        u.reg_write(UC_ARM_REG_SP,0x1000F000); u.reg_write(UC_ARM_REG_LR,0x08000001); u.reg_write(UC_ARM_REG_R0,r0)
        u.emu_start(sym[name]|1,0x08000000,count=200000); return u.reg_read(UC_ARM_REG_R0)
    if 'opendm40::fault::take' in sym:
        check('take() reports it once', (call('opendm40::fault::take')&1,call('opendm40::fault::take')&1)==(1,0))
# bad stack pointers
for sp in (0x0FFFFF00,0x10010000,0x20001000,0x10000010):
    u=machine(0x43520000); r=run(u,sp,0xFFFFFFF9); x=rec(u)
    check(f'sp={sp:#x}: record + reset, no second fault', r['reset']==0x05FA0004 and x[0]==0x31544C46 and not r['far'])
# third in a row: waits for the watchdog, record kept
u=machine(0x43520002); frame(u,0x1000A000,0x08010000,0,rets[1:3]); r=run(u,0x1000A000,0xFFFFFFF9)
check('third crash in a row waits in '+r['pc'], r['reset']==0 and r['pc'].endswith('fault_entry') and rec(u)[0]==0x31544C46)
print('PASS' if ok else 'FAIL'); sys.exit(0 if ok else 1)
