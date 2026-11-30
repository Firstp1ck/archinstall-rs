import subprocess, sys, time, os
R = sys.argv[2] + "/explore"; os.makedirs(R, exist_ok=True)
S = "inst"
def sh(*a): return subprocess.run(a, capture_output=True, text=True).stdout
os.makedirs("/root/work", exist_ok=True)
sh("tmux","new-session","-d","-s",S,"-x","160","-y","48","-c","/root/work",
   "env TERM=xterm-256color COLORTERM=truecolor /run/vmh/payload/archinstall-rs --debug; sleep 99999")
def snap(n):
    open(f"{R}/{n}.txt","w").write(sh("tmux","capture-pane","-p","-t",S))
def k(*keys): sh("tmux","send-keys","-t",S,*keys); time.sleep(0.8)
time.sleep(6); snap("000-start")
for i in range(21):
    k("Enter"); snap(f"{i:03d}-screen")
    k("Escape"); k("Down")
k("Escape")
# open load popup
