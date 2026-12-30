import json,socket,time
s=socket.socket(socket.AF_UNIX)
s.settimeout(4)
s.connect("qmp.sock")
f=s.makefile("rwb")
assert "QMP" in json.loads(f.readline())
def call(cmd):
    f.write(json.dumps({"execute":cmd}).encode()+b"\n")
    f.flush()
    while True:
        reply=json.loads(f.readline())
        if "event" in reply: continue
        if "error" in reply: raise RuntimeError(reply["error"])
        return reply["return"]
call("qmp_capabilities")
assert call("query-name")["name"]=="dot-r5-disposable"
deadline=time.monotonic()+35
while time.monotonic()<deadline:
    state=call("query-status")["status"]
    if state=="suspended": break
    time.sleep(.2)
else: raise RuntimeError("guest did not enter QMP suspended state: "+state)
print("Guest QMP status:",state,flush=True)
time.sleep(2)
call("system_wakeup")
print("Guest wake requested; status:",call("query-status")["status"],flush=True)
f.close();s.close()
