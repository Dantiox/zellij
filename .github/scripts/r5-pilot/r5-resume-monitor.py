import pathlib
import subprocess
import time

cache = pathlib.Path.home() / ".cache/zellij-power-pilot"
with subprocess.Popen(["stdbuf", "-oL", "gdbus", "monitor", "--system",
                       "--dest", "org.freedesktop.login1",
                       "--object-path", "/org/freedesktop/login1"],
                      stdout=subprocess.PIPE, text=True) as events:
    for line in events.stdout:
        if "PrepareForSleep" not in line:
            continue
        if "(false," in line:
            stamp = time.clock_gettime_ns(time.CLOCK_BOOTTIME)
            (cache / "resume-hook-ns").write_text(str(stamp))
            subprocess.run(["systemctl", "--user", "--no-block", "reload",
                            "r5-cache-pilot.service"], check=True)
            print(f"resume hook invoked {stamp}", flush=True)
        elif "(true," in line:
            print("prepare for sleep true", flush=True)
