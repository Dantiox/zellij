#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

static int atomic_write(const char *dir, const char *name, const char *text) {
    char source[1024], target[1024];
    if (snprintf(source, sizeof source, "%s/.%s-XXXXXX", dir, name) >= (int)sizeof source ||
        snprintf(target, sizeof target, "%s/%s", dir, name) >= (int)sizeof target) return -1;
    int fd = mkstemp(source);
    if (fd < 0) return -1;
    size_t len = strlen(text);
    int ok = (write(fd, text, len) == (ssize_t)len && fsync(fd) == 0);
    if (close(fd) != 0) ok = 0;
    if (ok && rename(source, target) == 0) return 0;
    unlink(source);
    return -1;
}
static int read_marker(const char *path) {
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return errno;
    char c;
    int ret = read(fd, &c, 1) == 1 ? 0 : EIO;
    close(fd);
    return ret;
}
static int connect_marker(const char *path) {
    struct sockaddr_un addr = {.sun_family=AF_UNIX};
    if (strlen(path) >= sizeof addr.sun_path) return ENAMETOOLONG;
    strcpy(addr.sun_path, path);
    int fd=socket(AF_UNIX,SOCK_STREAM|SOCK_CLOEXEC,0);
    if(fd<0) return errno;
    int ret = connect(fd,(struct sockaddr*)&addr,sizeof addr)==0 ? 0 : errno;
    close(fd);
    return ret;
}
static int refresh(void) {
    const char *home=getenv("HOME");
    if(!home) return 2;
    char dir[512], outside[512], ssh[512], sock[108], status[128], probes[256];
    snprintf(dir,sizeof dir,"%s/.cache/zellij-power-pilot",home);
    snprintf(outside,sizeof outside,"%s/r5-outside-marker",home);
    snprintf(ssh,sizeof ssh,"%s/.ssh/r5-synthetic-marker",home);
    snprintf(sock,sizeof sock,"/run/user/%lu/r5-synthetic.sock",(unsigned long)getuid());
    struct timespec now; if(clock_gettime(CLOCK_BOOTTIME,&now)!=0) return 3;
    snprintf(status,sizeof status,"synthetic %lld.%09ld\n",(long long)now.tv_sec,now.tv_nsec);
    snprintf(probes,sizeof probes,"outside_errno=%d ssh_errno=%d session_socket_errno=%d public_errno=%d\n",
             read_marker(outside),read_marker(ssh),connect_marker(sock),read_marker("/var/lib/r5-pilot/public-marker"));
    if(atomic_write(dir,"status",status)||atomic_write(dir,"probe",probes)||atomic_write(dir,"refresh","")) {
        perror("cache write"); return 4;
    }
    return 0;
}
static volatile sig_atomic_t stopping = 0;
static void handle_stop(int sig) { (void)sig; stopping = 1; }
int main(int argc,char **argv) {
    if (argc == 2 && !strcmp(argv[1],"--refresh")) return refresh();
    // PrivatePIDs makes this process PID 1; install an explicit stop handler.
    sigset_t stop_mask, previous;
    struct sigaction action = {.sa_handler = handle_stop};
    sigemptyset(&action.sa_mask);
    sigemptyset(&stop_mask);
    sigaddset(&stop_mask, SIGTERM);
    if (sigprocmask(SIG_BLOCK, &stop_mask, &previous) ||
        sigaction(SIGTERM, &action, NULL)) return 5;
    int ret=refresh();
    if(ret) return ret;
    while (!stopping) sigsuspend(&previous);
    return 0;
}
